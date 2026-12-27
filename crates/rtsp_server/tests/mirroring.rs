//! Plays the iPad's part over real sockets, from the first `/info` to the last
//! picture. Only FairPlay is replaced by a stand-in, because Dimenshare has none.
//!
//! The video is a real H.264 file. What comes out has to equal it byte for byte.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aes::Aes128;
use ctr::cipher::{KeyIvInit, StreamCipher};
use dimenshare_crypto::{FairPlay, FairPlayError, Identity, NoFairPlay};
use dimenshare_rtsp_server::mirror::VideoEvent;
use dimenshare_rtsp_server::{ControlServer, FairPlayFactory, Profile};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use plist::{Dictionary, Value};
use sha2::{Digest, Sha512};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::timeout;
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

const CLIP: &[u8] = include_bytes!("fixtures/clip.h264");
const FAIRPLAY_KEY: [u8; 16] = [0x42; 16];
/// Large enough that a property list stores it as a negative number.
const STREAM_ID: u64 = 0xF234_5678_9ABC_DEF0;
const PATIENCE: Duration = Duration::from_secs(5);

/// Has the message sizes of the real thing, but none of its secrets.
struct StandIn;

impl FairPlay for StandIn {
    fn respond(&mut self, message: &[u8]) -> Result<Vec<u8>, FairPlayError> {
        Ok(vec![0; if message.len() == 16 { 142 } else { 32 }])
    }

    fn unwrap_key(&mut self, wrapped: &[u8; 72]) -> Result<[u8; 16], FairPlayError> {
        assert_eq!(wrapped, &[0xEE; 72]);
        Ok(FAIRPLAY_KEY)
    }
}

async fn start(fairplay: FairPlayFactory) -> (u16, mpsc::Receiver<VideoEvent>) {
    let folder = tempfile::tempdir().unwrap();
    let identity = Identity::load_or_create(&folder.path().join("identity.toml")).unwrap();
    let profile = Profile {
        name: "Test".into(),
        device_id: "02:00:5E:0A:BC:FF".into(),
        pairing_id: "2e388006-13ba-4041-9a67-25dd4a43d536".into(),
        public_key: identity.public_key(),
        features: 0x5A7F_FEE6,
        model: "AppleTV3,2".into(),
        source_version: "220.68".into(),
        airplay_txt: b"\x04vv=2".to_vec(),
        raop_txt: b"\x04ch=2".to_vec(),
        screen_size: (1920, 1080),
        max_fps: 60,
    };
    let server = ControlServer::bind(0).await.unwrap();
    let port = server.local_addr().unwrap().port();
    let (video, events) = mpsc::channel(4);
    tokio::spawn(server.run(profile, identity, fairplay, video));
    (port, events)
}

/// A minimal AirPlay sender.
struct Ipad {
    stream: TcpStream,
    sequence: u32,
}

impl Ipad {
    async fn connect(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        Self {
            stream,
            sequence: 0,
        }
    }

    async fn send(&mut self, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
        self.sequence += 1;
        let head = format!(
            "{method} {path} RTSP/1.0\r\nCSeq: {}\r\nContent-Length: {}\r\n\r\n",
            self.sequence,
            body.len()
        );
        self.stream.write_all(head.as_bytes()).await.unwrap();
        self.stream.write_all(body).await.unwrap();

        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let byte = timeout(PATIENCE, self.stream.read_u8()).await;
            head.push(byte.expect("no answer").unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        assert!(head.contains(&format!("\r\nCSeq: {}\r\n", self.sequence)));
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let (_, length) = head.split_once("Content-Length: ").unwrap();
        let mut body = vec![0; length.trim().parse().unwrap()];
        self.stream.read_exact(&mut body).await.unwrap();
        (status, body)
    }

    async fn send_plist(&mut self, method: &str, path: &str, content: Value) -> (u16, Dictionary) {
        let mut body = Vec::new();
        content.to_writer_binary(&mut body).unwrap();
        let (status, answer) = self.send(method, path, &body).await;
        (status, read_plist(&answer))
    }

    /// Returns the shared secret.
    async fn pair(&mut self) -> [u8; 32] {
        let identity = SigningKey::from_bytes(&[7; 32]);
        let secret = [9; 32];
        let our_key = x25519(secret, X25519_BASEPOINT_BYTES);
        let our_identity = identity.verifying_key().to_bytes();

        let (status, receiver_identity) = self.send("POST", "/pair-setup", &our_identity).await;
        assert_eq!((status, receiver_identity.len()), (200, 32));

        let hello = [&[1, 0, 0, 0], &our_key[..], &our_identity].concat();
        let (status, reply) = self.send("POST", "/pair-verify", &hello).await;
        assert_eq!((status, reply.len()), (200, 96));
        let their_key: [u8; 32] = reply[..32].try_into().unwrap();
        let shared = x25519(secret, their_key);

        let mut cipher = cipher("Pair-Verify-AES-Key", "Pair-Verify-AES-IV", &shared);
        let mut proof: [u8; 64] = reply[32..].try_into().unwrap();
        cipher.apply_keystream(&mut proof);
        VerifyingKey::from_bytes(&receiver_identity.try_into().unwrap())
            .unwrap()
            .verify_strict(
                &[their_key, our_key].concat(),
                &Signature::from_bytes(&proof),
            )
            .unwrap();

        let mut answer = identity.sign(&[our_key, their_key].concat()).to_bytes();
        cipher.apply_keystream(&mut answer);
        let finish = [&[0, 0, 0, 0], &answer[..]].concat();
        assert_eq!(self.send("POST", "/pair-verify", &finish).await.0, 200);
        shared
    }

    async fn fairplay(&mut self) -> [u16; 2] {
        let mut statuses = [0; 2];
        for (status, length) in statuses.iter_mut().zip([16, 164]) {
            let mut message = vec![0; length];
            message[..4].copy_from_slice(b"FPLY");
            *status = self.send("POST", "/fp-setup", &message).await.0;
        }
        statuses
    }

    async fn set_up(&mut self, timing_port: u16) -> (u16, Dictionary) {
        let request = dictionary([
            ("ekey", Value::Data(vec![0xEE; 72])),
            ("eiv", Value::Data(vec![0; 16])),
            ("timingPort", timing_port.into()),
            ("name", "Test iPad".into()),
        ]);
        self.send_plist("SETUP", "rtsp://x/1", request).await
    }
}

fn dictionary<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Dictionary(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}

fn read_plist(bytes: &[u8]) -> Dictionary {
    Value::from_reader(std::io::Cursor::new(bytes))
        .ok()
        .and_then(Value::into_dictionary)
        .unwrap_or_default()
}

fn hash(parts: &[&[u8]]) -> [u8; 16] {
    Sha512::digest(parts.concat())[..16].try_into().unwrap()
}

fn cipher(key: &str, iv: &str, secret: &[u8]) -> ctr::Ctr128BE<Aes128> {
    let derive = |label: &str| hash(&[label.as_bytes(), secret]);
    ctr::Ctr128BE::new(&derive(key).into(), &derive(iv).into())
}

/// Splits Annex B into NAL units, without their start codes.
fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<_> = (0..data.len() - 2)
        .filter(|&at| data[at..at + 3] == [0, 0, 1])
        .collect();
    let ends = starts.iter().skip(1).copied().chain([data.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| {
            let unit = &data[start + 3..end];
            // A fourth zero belongs to the next start code.
            let length = unit.iter().rposition(|&byte| byte != 0).unwrap() + 1;
            &unit[..length]
        })
        .collect()
}

fn packet(kind: [u8; 3], time: u64, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 128];
    bytes[..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    bytes[4..7].copy_from_slice(&kind);
    bytes[8..16].copy_from_slice(&time.to_le_bytes());
    bytes[56..60].copy_from_slice(&320.0_f32.to_le_bytes());
    bytes[60..64].copy_from_slice(&240.0_f32.to_le_bytes());
    bytes.extend(payload);
    bytes
}

/// Wraps the clip the way iOS does. Returns the stream and the pictures in it.
fn encode_clip(mut cipher: ctr::Ctr128BE<Aes128>) -> (Vec<u8>, Vec<Vec<u8>>) {
    let (mut stream, mut pictures) = (Vec::new(), Vec::new());
    let (mut sps, mut pending, mut expected) = (&[][..], Vec::new(), Vec::new());
    for unit in nal_units(CLIP) {
        expected.extend([0, 0, 0, 1]);
        expected.extend(unit);
        match unit[0] & 0x1F {
            7 => sps = unit,
            8 => {
                let mut setup = vec![1, sps[1], sps[2], sps[3], 0xFF, 0xE1];
                setup.extend((sps.len() as u16).to_be_bytes());
                setup.extend(sps);
                setup.push(1);
                setup.extend((unit.len() as u16).to_be_bytes());
                setup.extend(unit);
                stream.extend(packet([1, 0, 0x16], 0, &setup));
            }
            kind => {
                pending.extend((unit.len() as u32).to_be_bytes());
                pending.extend(unit);
                // The clip has exactly one slice per picture.
                if matches!(kind, 1 | 5) {
                    cipher.apply_keystream(&mut pending);
                    let flag = if kind == 5 { 0x10 } else { 0 };
                    let time = (pictures.len() as u64) << 32;
                    stream.extend(packet([0, flag, 0], time, &pending));
                    stream.extend(packet([5, 0, 0], 0, b"statistics"));
                    pending.clear();
                    pictures.push(std::mem::take(&mut expected));
                }
            }
        }
    }
    (stream, pictures)
}

async fn next(events: &mut mpsc::Receiver<VideoEvent>) -> VideoEvent {
    timeout(PATIENCE, events.recv())
        .await
        .expect("no event")
        .unwrap()
}

#[tokio::test]
async fn a_whole_mirroring_session() {
    let (port, mut events) = start(Box::new(|| Box::new(StandIn))).await;
    let mut ipad = Ipad::connect(port).await;

    let question = dictionary([("qualifier", Value::Array(vec!["txtAirPlay".into()]))]);
    let (_, answer) = ipad.send_plist("GET", "/info", question).await;
    assert_eq!(answer["txtAirPlay"], Value::Data(b"\x04vv=2".to_vec()));
    assert_eq!(answer.len(), 1);
    let info = read_plist(&ipad.send("GET", "/info", b"").await.1);
    assert_eq!(info["features"].as_unsigned_integer(), Some(0x5A7F_FEE6));

    let shared = ipad.pair().await;
    assert_eq!(ipad.fairplay().await, [200, 200]);

    let clock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let (status, answer) = ipad.set_up(clock.local_addr().unwrap().port()).await;
    assert_eq!(status, 200);
    assert!(answer["timingPort"].as_unsigned_integer().unwrap() > 0);
    let mut question = [0; 64];
    let (length, _) = timeout(PATIENCE, clock.recv_from(&mut question))
        .await
        .expect("the receiver must ask for the time")
        .unwrap();
    assert_eq!((length, &question[..2]), (32, &[0x80, 0xD2][..]));

    let streams = dictionary([(
        "streams",
        Value::Array(vec![
            dictionary([
                ("type", 110.into()),
                ("streamConnectionID", STREAM_ID.cast_signed().into()),
            ]),
            dictionary([("type", 96.into())]),
        ]),
    )]);
    let (_, answer) = ipad.send_plist("SETUP", "rtsp://x/1", streams).await;
    let opened = answer["streams"].as_array().unwrap();
    let port_of = |index: usize, key: &str| {
        let stream = opened[index].as_dictionary().unwrap();
        stream[key].as_unsigned_integer().unwrap() as u16
    };
    assert!(port_of(1, "dataPort") > 0 && port_of(1, "controlPort") > 0);
    assert_eq!(ipad.send("RECORD", "rtsp://x/1", b"").await.0, 200);

    let session_key = hash(&[&FAIRPLAY_KEY, &shared]);
    let (bytes, pictures) = encode_clip(cipher(
        &format!("AirPlayStreamKey{STREAM_ID}"),
        &format!("AirPlayStreamIV{STREAM_ID}"),
        &session_key,
    ));
    assert_eq!(pictures.len(), 12);
    let mut video = TcpStream::connect((Ipv4Addr::LOCALHOST, port_of(0, "dataPort")))
        .await
        .unwrap();
    tokio::spawn(async move {
        // Odd pieces, so that headers and payloads arrive in fragments.
        for piece in bytes.chunks(777) {
            video.write_all(piece).await.unwrap();
        }
        std::future::pending::<()>().await; // Keeps the connection open.
    });

    let mut received = Vec::new();
    let mut formats = 0;
    while received.len() < pictures.len() {
        match next(&mut events).await {
            VideoEvent::Format { width, height } => {
                assert_eq!((width, height), (320, 240));
                formats += 1;
            }
            VideoEvent::Picture {
                data,
                keyframe,
                time,
            } => {
                assert_eq!(keyframe, received.len() % 6 == 0);
                assert_eq!(time, Duration::from_secs(received.len() as u64));
                received.push(data);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(formats, 2, "one per keyframe");
    assert!(received == pictures, "the video must come out unchanged");

    assert_eq!(ipad.send("FLUSH", "rtsp://x/1", b"").await.0, 200);
    assert_eq!(ipad.send("TEARDOWN", "rtsp://x/1", b"").await.0, 200);
    assert_eq!(next(&mut events).await, VideoEvent::Ended);
}

#[tokio::test]
async fn requests_out_of_order_are_refused() {
    let (port, _events) = start(Box::new(|| Box::new(StandIn))).await;
    let mut ipad = Ipad::connect(port).await;

    assert_eq!(ipad.fairplay().await, [455, 455]);
    assert_eq!(ipad.set_up(9).await.0, 455);
    assert_eq!(ipad.send("RECORD", "rtsp://x/1", b"").await.0, 455);
    assert_eq!(ipad.send("TEARDOWN", "rtsp://x/1", b"").await.0, 455);
    let finish = [0; 68];
    assert_eq!(ipad.send("POST", "/pair-verify", &finish).await.0, 455);
    assert_eq!(ipad.send("POST", "/unknown", b"").await.0, 501);

    // The connection survives all of that.
    ipad.pair().await;
    assert_eq!(ipad.set_up(9).await.0, 200);
}

#[tokio::test]
async fn one_device_at_a_time() {
    let (port, _events) = start(Box::new(|| Box::new(StandIn))).await;
    let (mut first, mut second) = (Ipad::connect(port).await, Ipad::connect(port).await);
    first.pair().await;
    second.pair().await;
    assert_eq!(first.set_up(9).await.0, 200);
    assert_eq!(second.set_up(9).await.0, 409);

    // Vanishing without TEARDOWN has to free the place as well.
    drop(first);
    let mut status = 409;
    for _ in 0..50 {
        status = second.set_up(9).await.0;
        if status == 200 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, 200);
}

/// What today's build does: everything up to FairPlay works, then it says no.
#[tokio::test]
async fn without_fairplay_the_handshake_stops_there() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let (port, _events) = start(Box::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
        Box::new(NoFairPlay)
    }))
    .await;
    let mut ipad = Ipad::connect(port).await;
    ipad.pair().await;
    assert_eq!(ipad.fairplay().await, [501, 501]);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
