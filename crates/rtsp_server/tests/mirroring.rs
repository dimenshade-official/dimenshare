//! Plays the iPad's part over real sockets, from the first `/info` to the last
//! picture. It cannot wrap a key for FairPlay, so it sends a random one and unwraps
//! that itself. Whether playfair does the same as an iPad, only an iPad can tell.
//!
//! The video is a real H.264 file. What comes out has to equal it byte for byte, and so
//! does the sound, which is made up.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use aes::Aes128;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit};
use ctr::cipher::StreamCipher;
use dimenshare_crypto::{FairPlay, Identity};
use dimenshare_rtsp_server::mirror::VideoEvent;
use dimenshare_rtsp_server::sound::SoundEvent;
use dimenshare_rtsp_server::{ControlServer, Outputs, Profile};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use plist::{Dictionary, Value};
use sha2::{Digest, Sha512};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

const CLIP: &[u8] = include_bytes!("fixtures/clip.h264");
const WRAPPED_KEY: [u8; 72] = [0xEE; 72];
/// Large enough that a property list stores it as a negative number.
const STREAM_ID: u64 = 0xF234_5678_9ABC_DEF0;
const SOUND_IV: [u8; 16] = *b"where it starts!";
const PATIENCE: Duration = Duration::from_secs(5);

/// The iPad's two `/fp-setup` messages.
fn fairplay_messages() -> [Vec<u8>; 2] {
    let mut key_message = b"FPLY\x03\x01\x03\x00\x00\x00\x00\x98\x02".to_vec();
    key_message.extend(13..164);
    [
        b"FPLY\x03\x01\x01\x00\x00\x00\x00\x04\x02\x00\x02\xBB".to_vec(),
        key_message,
    ]
}

struct Server {
    port: u16,
    video: mpsc::Receiver<VideoEvent>,
    sound: mpsc::Receiver<SoundEvent>,
    hang_up: Arc<Notify>,
}

async fn start() -> Server {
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
    let (video_out, video) = mpsc::channel(4);
    let (sound_out, sound) = mpsc::channel(64);
    let outputs = Outputs {
        video: video_out,
        sound: sound_out,
    };
    let hang_up = Arc::new(Notify::new());
    tokio::spawn(server.run(profile, identity, outputs, Arc::clone(&hang_up)));
    Server {
        port,
        video,
        sound,
        hang_up,
    }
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
        for (status, message) in statuses.iter_mut().zip(fairplay_messages()) {
            *status = self.send("POST", "/fp-setup", &message).await.0;
        }
        statuses
    }

    async fn set_up(&mut self, timing_port: u16) -> (u16, Dictionary) {
        let request = dictionary([
            ("ekey", Value::Data(WRAPPED_KEY.to_vec())),
            ("eiv", Value::Data(SOUND_IV.to_vec())),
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

/// One packet as on the sound port.
fn sound_packet(key: &[u8; 16], sequence: u16, payload: &[u8]) -> Vec<u8> {
    let mut packet = vec![0x80, 0x60];
    packet.extend(sequence.to_be_bytes());
    packet.extend((u32::from(sequence) * 480).to_be_bytes());
    packet.extend([0; 4]);
    // Whole blocks are encrypted, and the rest is not.
    let mut payload = payload.to_vec();
    let (blocks, _) = aes::Block::slice_as_chunks_mut(&mut payload);
    cbc::Encryptor::<Aes128>::new(&(*key).into(), &SOUND_IV.into()).encrypt_blocks(blocks);
    packet.extend(payload);
    packet
}

async fn next<T>(events: &mut mpsc::Receiver<T>) -> T {
    timeout(PATIENCE, events.recv())
        .await
        .expect("no event")
        .unwrap()
}

#[tokio::test]
async fn a_whole_mirroring_session() {
    let Server {
        port,
        video: mut events,
        mut sound,
        hang_up: _hang_up,
    } = start().await;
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

    let sound_control = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let sound_control_port = sound_control.local_addr().unwrap().port();
    let streams = dictionary([(
        "streams",
        Value::Array(vec![
            dictionary([
                ("type", 110.into()),
                ("streamConnectionID", STREAM_ID.cast_signed().into()),
            ]),
            dictionary([
                ("type", 96.into()),
                ("ct", 8.into()),
                ("controlPort", sound_control_port.into()),
            ]),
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

    assert_eq!(
        next(&mut events).await,
        VideoEvent::Connected {
            device: "Test iPad".into()
        }
    );

    let mut fairplay = FairPlay::default();
    fairplay.respond(&fairplay_messages()[1]).unwrap();
    let fairplay_key = fairplay.unwrap_key(&WRAPPED_KEY).unwrap();
    let session_key = hash(&[&fairplay_key, &shared]);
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

    // Sound, with one packet lost on the way.
    let payloads: Vec<Vec<u8>> = (0..6).map(|i| (i..i + 40 + i).collect()).collect();
    assert_eq!(next(&mut sound).await, SoundEvent::Started);
    let mut clock = [&[0x90, 0xD4, 0, 4, 0, 0, 1, 0xE0][..], &[0; 12]].concat();
    clock[8..12].copy_from_slice(&2_208_988_807_u32.to_be_bytes());
    let to = |index, key| (Ipv4Addr::LOCALHOST, port_of(index, key));
    sound_control
        .send_to(&clock, to(1, "controlPort"))
        .await
        .unwrap();
    let time = Duration::from_secs(7);
    assert_eq!(
        next(&mut sound).await,
        SoundEvent::Clock { sample: 480, time }
    );
    for sequence in [0, 0, 2, 3, 4, 5] {
        let packet = sound_packet(&session_key, sequence, &payloads[usize::from(sequence)]);
        sound_control
            .send_to(&packet, to(1, "dataPort"))
            .await
            .unwrap();
    }
    let mut request = [0; 64];
    let (length, _) = timeout(PATIENCE, sound_control.recv_from(&mut request))
        .await
        .expect("the receiver must ask for the lost packet")
        .unwrap();
    assert_eq!(request[..length], [0x80, 0xD5, 0, 0, 0, 1, 0, 1]);
    let again = sound_packet(&session_key, 1, &payloads[1]);
    sound_control
        .send_to(
            &[&[0x80, 0xD6, 0, 1], &again[..]].concat(),
            to(1, "controlPort"),
        )
        .await
        .unwrap();
    for (index, payload) in payloads.into_iter().enumerate() {
        let expected = SoundEvent::Packet {
            sample: index as u32 * 480,
            data: payload,
        };
        assert_eq!(next(&mut sound).await, expected);
    }

    let volume = b"volume: -20.000000\r\n";
    let (status, _) = ipad.send("SET_PARAMETER", "rtsp://x/1", volume).await;
    assert_eq!(status, 200);
    let SoundEvent::Volume { gain } = next(&mut sound).await else {
        panic!("the volume must arrive");
    };
    assert!((gain - 0.1).abs() < 1e-6);
    let (_, answer) = ipad
        .send("GET_PARAMETER", "rtsp://x/1", b"volume\r\n")
        .await;
    assert_eq!(answer, volume);

    assert_eq!(ipad.send("FLUSH", "rtsp://x/1", b"").await.0, 200);
    assert_eq!(next(&mut sound).await, SoundEvent::Flush);
    assert_eq!(ipad.send("TEARDOWN", "rtsp://x/1", b"").await.0, 200);
    assert_eq!(next(&mut events).await, VideoEvent::Ended);
    assert_eq!(next(&mut sound).await, SoundEvent::Ended);
}

#[tokio::test]
async fn unknown_kinds_of_sound_are_refused_and_streams_can_be_ended_alone() {
    let Server {
        port, mut sound, ..
    } = start().await;
    let mut ipad = Ipad::connect(port).await;
    ipad.pair().await;
    ipad.fairplay().await;
    ipad.set_up(9).await;

    let streams = |kind: u64| {
        let stream = dictionary([
            ("type", 96.into()),
            ("ct", kind.into()),
            ("controlPort", 9.into()),
        ]);
        dictionary([("streams", Value::Array(vec![stream]))])
    };
    // 2 is ALAC, which is used for music without mirroring.
    let (status, _) = ipad.send_plist("SETUP", "rtsp://x/1", streams(2)).await;
    assert_eq!(status, 400);
    let (status, _) = ipad.send_plist("SETUP", "rtsp://x/1", streams(8)).await;
    assert_eq!(status, 200);
    assert_eq!(next(&mut sound).await, SoundEvent::Started);
    let (status, _) = ipad.send_plist("TEARDOWN", "rtsp://x/1", streams(8)).await;
    assert_eq!(status, 200);
    assert_eq!(next(&mut sound).await, SoundEvent::Ended);
}

#[tokio::test]
async fn requests_out_of_order_are_refused() {
    let server = start().await;
    let mut ipad = Ipad::connect(server.port).await;

    assert_eq!(ipad.fairplay().await, [455, 455]);
    assert_eq!(ipad.set_up(9).await.0, 455);
    assert_eq!(ipad.send("RECORD", "rtsp://x/1", b"").await.0, 455);
    assert_eq!(ipad.send("TEARDOWN", "rtsp://x/1", b"").await.0, 455);
    let finish = [0; 68];
    assert_eq!(ipad.send("POST", "/pair-verify", &finish).await.0, 455);
    assert_eq!(ipad.send("POST", "/unknown", b"").await.0, 501);

    // The connection survives all of that.
    ipad.pair().await;
    assert_eq!(ipad.set_up(9).await.0, 455, "the key needs FairPlay first");
    assert_eq!(ipad.fairplay().await, [200, 200]);
    assert_eq!(ipad.set_up(9).await.0, 200);
}

#[tokio::test]
async fn one_device_at_a_time() {
    let server = start().await;
    let mut first = Ipad::connect(server.port).await;
    let mut second = Ipad::connect(server.port).await;
    for ipad in [&mut first, &mut second] {
        ipad.pair().await;
        ipad.fairplay().await;
    }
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

#[tokio::test]
async fn hanging_up_ends_the_session_and_lets_the_device_come_back() {
    let Server {
        port,
        video: mut events,
        sound: _sound,
        hang_up,
    } = start().await;
    for _ in 0..2 {
        let mut ipad = Ipad::connect(port).await;
        ipad.pair().await;
        ipad.fairplay().await;
        assert_eq!(ipad.set_up(9).await.0, 200);
        assert!(matches!(
            next(&mut events).await,
            VideoEvent::Connected { .. }
        ));

        hang_up.notify_one();
        let read = timeout(PATIENCE, ipad.stream.read_u8()).await;
        assert!(read.expect("still connected").is_err());
        assert!(matches!(next(&mut events).await, VideoEvent::Ended));
    }
}

#[tokio::test]
async fn too_many_connections_are_closed_and_make_room_again() {
    let server = start().await;
    let mut open = Vec::new();
    for _ in 0..32 {
        open.push(Ipad::connect(server.port).await);
    }
    for ipad in &mut open {
        assert_eq!(ipad.send("OPTIONS", "*", b"").await.0, 200);
    }
    let address = (Ipv4Addr::LOCALHOST, server.port);
    let mut refused = TcpStream::connect(address).await.unwrap();
    let mut buffer = [0; 1];
    let end = timeout(PATIENCE, refused.read(&mut buffer)).await.unwrap();
    assert!(matches!(end, Ok(0) | Err(_)), "one too many must be closed");

    drop(open);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut ipad = Ipad::connect(server.port).await;
    assert_eq!(ipad.send("OPTIONS", "*", b"").await.0, 200);
}
