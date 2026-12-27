//! The mirroring stream: a TCP connection that carries only video.
//!
//! It is a series of packets, each a 128-byte header and a payload. All header
//! numbers are little-endian:
//!
//! ```text
//! offset  size  meaning
//!      0     4  payload length
//!      4     1  kind: 0 video, 1 codec setup, 2 heartbeat, 5 statistics
//!      5     1  0x10 if the video is a keyframe
//!      6     1  codec setup only: bit 0x40 = the picture stops (iPad locked)
//!      8     8  time as 32.32 fixed point seconds on the iPad's clock
//!     56     4  codec setup only: picture width, as a float
//!     60     4  codec setup only: picture height, as a float
//! ```
//!
//! Only video payloads are encrypted. Inside them each NAL unit follows its
//! length (4 bytes, big-endian). Decoders want "Annex B" instead, where each NAL
//! unit follows the start code `00 00 00 01`. Both are 4 bytes, so the conversion
//! happens in place, without copying the picture.

use std::io;
use std::net::IpAddr;
use std::time::Duration;

use dimenshare_crypto::VideoCipher;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// Length of every packet header.
pub const HEADER_LENGTH: usize = 128;

/// Far above any real picture; guards against a nonsense length.
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Why the stream cannot continue.
#[derive(Debug, thiserror::Error)]
pub enum MirrorError {
    /// The connection broke.
    #[error("mirroring connection: {0}")]
    Io(#[from] io::Error),
    /// A packet claims an absurd length.
    #[error("invalid packet length {0}")]
    BadLength(usize),
    /// The decrypted video makes no sense, which means the key is wrong.
    #[error("the video does not decrypt to valid H.264; the stream key is probably wrong")]
    BadVideo,
    /// The codec setup packet is damaged.
    #[error("malformed codec setup")]
    BadSetup,
    /// The iPad sends something other than H.264.
    #[error("the sender uses a codec other than H.264")]
    UnsupportedCodec,
}

/// What a packet contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    /// Encrypted video: one picture.
    Video {
        /// Decoding can start here.
        keyframe: bool,
    },
    /// Codec setup (SPS and PPS), not encrypted. Sent first, and again whenever
    /// the picture size changes, such as when the iPad is rotated.
    Setup {
        /// Picture width in pixels.
        width: u32,
        /// Picture height in pixels.
        height: u32,
        /// The iPad stops sending pictures for now.
        suspended: bool,
    },
    /// Heartbeats, statistics and kinds nobody has explained. Safe to skip.
    Other(u8),
}

/// The parsed header of one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    /// Number of payload bytes after the header.
    pub payload_length: usize,
    /// What the payload is.
    pub kind: PacketKind,
    /// When to show the picture, counted from an arbitrary start on the iPad.
    pub time: Duration,
}

impl PacketHeader {
    /// Parses the 128 bytes in front of a payload.
    pub fn parse(bytes: &[u8; HEADER_LENGTH]) -> Result<Self, MirrorError> {
        let four = |at: usize| [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
        let payload_length = u32::from_le_bytes(four(0)) as usize;
        if payload_length > MAX_PAYLOAD {
            return Err(MirrorError::BadLength(payload_length));
        }
        let kind = match bytes[4] {
            0 => PacketKind::Video {
                keyframe: bytes[5] & 0x10 != 0,
            },
            1 => PacketKind::Setup {
                // The iPad sends whole numbers as floats. This conversion turns
                // NaN and negative values into 0.
                width: f32::from_le_bytes(four(56)) as u32,
                height: f32::from_le_bytes(four(60)) as u32,
                suspended: bytes[6] & 0x40 != 0,
            },
            other => PacketKind::Other(other),
        };
        let fraction = u64::from(u32::from_le_bytes(four(8)));
        let seconds = u64::from(u32::from_le_bytes(four(12)));
        let time =
            Duration::from_secs(seconds) + Duration::from_nanos((fraction * 1_000_000_000) >> 32);
        Ok(Self {
            payload_length,
            kind,
            time,
        })
    }
}

/// What the receiver hands to the decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoEvent {
    /// A device has connected and will send pictures soon.
    Connected {
        /// Its name, such as "Somchai's iPad".
        device: String,
    },
    /// Pictures of this size follow. The next picture is a keyframe that
    /// contains the matching SPS and PPS.
    Format {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// One picture as H.264 in Annex B form.
    Picture {
        /// The NAL units.
        data: Vec<u8>,
        /// Decoding can start here.
        keyframe: bool,
        /// When to show it, on the iPad's clock.
        time: Duration,
    },
    /// The iPad paused, for example because it was locked.
    Paused,
    /// Mirroring is over. May come more than once.
    Ended,
}

/// Turns packets into [`VideoEvent`]s. Does no networking.
pub struct Demuxer {
    cipher: VideoCipher,
    /// SPS and PPS waiting for the next picture.
    parameter_sets: Vec<u8>,
}

impl Demuxer {
    /// Starts a new stream.
    pub fn new(cipher: VideoCipher) -> Self {
        Self {
            cipher,
            parameter_sets: Vec::new(),
        }
    }

    /// Processes one packet. Every packet of the stream has to come through here
    /// in order, because the decryption depends on all previous ones.
    pub fn push(
        &mut self,
        header: &PacketHeader,
        mut payload: Vec<u8>,
    ) -> Result<Option<VideoEvent>, MirrorError> {
        match header.kind {
            PacketKind::Video { keyframe } => {
                self.cipher.decrypt(&mut payload);
                lengths_to_start_codes(&mut payload)?;
                let data = if self.parameter_sets.is_empty() {
                    payload
                } else {
                    let mut data = std::mem::take(&mut self.parameter_sets);
                    data.append(&mut payload);
                    data
                };
                Ok(Some(VideoEvent::Picture {
                    data,
                    keyframe,
                    time: header.time,
                }))
            }
            PacketKind::Setup {
                width,
                height,
                suspended,
            } => {
                self.parameter_sets = parameter_sets(&payload)?;
                Ok(Some(if suspended {
                    VideoEvent::Paused
                } else {
                    VideoEvent::Format { width, height }
                }))
            }
            PacketKind::Other(_) => Ok(None),
        }
    }
}

/// Replaces each NAL unit's length with a start code, in place.
fn lengths_to_start_codes(data: &mut [u8]) -> Result<(), MirrorError> {
    let mut rest = data;
    while !rest.is_empty() {
        let (length, tail) = rest
            .split_first_chunk_mut::<4>()
            .ok_or(MirrorError::BadVideo)?;
        let size = u32::from_be_bytes(*length) as usize;
        // The top bit of a NAL unit is always 0. Together with the length this
        // reliably notices a wrong key.
        if size == 0 || size > tail.len() || tail[0] & 0x80 != 0 {
            return Err(MirrorError::BadVideo);
        }
        *length = START_CODE;
        rest = &mut tail[size..];
    }
    Ok(())
}

/// Extracts SPS and PPS, as Annex B, from an `avcC` record:
/// 5 bytes of profile data, then a counted list of SPS and one of PPS.
fn parameter_sets(payload: &[u8]) -> Result<Vec<u8>, MirrorError> {
    // An empty setup, or an `hvc1` one, announces H.265. iOS only does that if
    // the receiver advertises Features::SCREEN_MULTI_CODEC.
    if payload.is_empty() || payload.get(4..8) == Some(b"hvc1") {
        return Err(MirrorError::UnsupportedCodec);
    }
    let mut rest = payload.get(5..).ok_or(MirrorError::BadSetup)?;
    let mut output = Vec::with_capacity(payload.len());
    for count_mask in [0x1F, 0xFF] {
        let (&count, tail) = rest.split_first().ok_or(MirrorError::BadSetup)?;
        rest = tail;
        for _ in 0..count & count_mask {
            let (size, tail) = rest.split_first_chunk().ok_or(MirrorError::BadSetup)?;
            let (unit, tail) = tail
                .split_at_checked(u16::from_be_bytes(*size).into())
                .ok_or(MirrorError::BadSetup)?;
            output.extend(START_CODE);
            output.extend(unit);
            rest = tail;
        }
    }
    Ok(output)
}

/// Waits for `client` on `listener`, then receives until the stream ends.
pub(crate) async fn receive(
    listener: TcpListener,
    client: IpAddr,
    demuxer: Demuxer,
    events: mpsc::Sender<VideoEvent>,
) {
    let result = async {
        let mut stream = loop {
            let (stream, peer) = listener.accept().await?;
            if peer.ip() == client {
                break stream;
            }
            tracing::warn!(%peer, "ignored a stranger on the mirroring port");
        };
        tracing::info!(%client, "mirroring stream connected");
        read_packets(&mut stream, demuxer, &events).await
    }
    .await;
    match result {
        Ok(()) => tracing::info!("mirroring stream ended"),
        Err(error) => tracing::warn!(%error, "mirroring stream failed"),
    }
    let _ = events.send(VideoEvent::Ended).await;
}

async fn read_packets(
    stream: &mut (impl AsyncRead + Unpin),
    mut demuxer: Demuxer,
    events: &mpsc::Sender<VideoEvent>,
) -> Result<(), MirrorError> {
    let mut header = [0; HEADER_LENGTH];
    loop {
        match stream.read_exact(&mut header).await {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let header = PacketHeader::parse(&header)?;
        let mut payload = vec![0; header.payload_length];
        stream.read_exact(&mut payload).await?;
        // H.264 pictures build on each other, so none may be skipped here. If the
        // decoder falls behind, waiting makes TCP slow the iPad down.
        if let Some(event) = demuxer.push(&header, payload)?
            && events.send(event).await.is_err()
        {
            return Ok(()); // Nobody is watching any more.
        }
    }
}

#[cfg(test)]
mod tests {
    use dimenshare_crypto::SessionKey;

    use super::*;

    fn header(kind: u8, flags: [u8; 2], length: u32) -> [u8; HEADER_LENGTH] {
        let mut bytes = [0; HEADER_LENGTH];
        bytes[..4].copy_from_slice(&length.to_le_bytes());
        bytes[4] = kind;
        bytes[5..7].copy_from_slice(&flags);
        // 2.5 seconds.
        bytes[8..16].copy_from_slice(&(0x2_8000_0000_u64).to_le_bytes());
        bytes[56..60].copy_from_slice(&1180.0_f32.to_le_bytes());
        bytes[60..64].copy_from_slice(&820.0_f32.to_le_bytes());
        bytes
    }

    fn demuxer() -> Demuxer {
        Demuxer::new(SessionKey::derive(&[1; 16], &[2; 32]).video_cipher(3))
    }

    #[test]
    fn parses_each_kind_of_header() {
        let parse = |bytes| PacketHeader::parse(&bytes).unwrap();

        let video = parse(header(0, [0x10, 0], 70_000));
        assert_eq!(video.payload_length, 70_000);
        assert_eq!(video.kind, PacketKind::Video { keyframe: true });
        assert_eq!(video.time, Duration::from_millis(2500));
        assert_eq!(
            parse(header(0, [0, 0], 1)).kind,
            PacketKind::Video { keyframe: false }
        );

        // 0x16 is the normal option byte, 0x56 the one sent when the iPad locks.
        for (option, suspended) in [(0x16, false), (0x56, true)] {
            assert_eq!(
                parse(header(1, [0, option], 40)).kind,
                PacketKind::Setup {
                    width: 1180,
                    height: 820,
                    suspended
                }
            );
        }
        assert_eq!(parse(header(5, [0, 0], 9)).kind, PacketKind::Other(5));
    }

    #[test]
    fn rejects_an_absurd_length() {
        let result = PacketHeader::parse(&header(0, [0, 0], u32::MAX));
        assert!(matches!(result, Err(MirrorError::BadLength(_))));
    }

    #[test]
    fn converts_lengths_to_start_codes() {
        let mut data = vec![0, 0, 0, 2, 0x65, 1, 0, 0, 0, 1, 0x41];
        lengths_to_start_codes(&mut data).unwrap();
        assert_eq!(data, [0, 0, 0, 1, 0x65, 1, 0, 0, 0, 1, 0x41]);
    }

    #[test]
    fn rejects_broken_nal_units() {
        for data in [
            &[0, 0, 0][..],
            &[0, 0, 0, 0],
            &[0, 0, 0, 2, 0x65],
            &[0, 0, 0, 1, 0xE5],
            &[0xFF, 0xFF, 0xFF, 0xFF, 0x65],
        ] {
            let result = lengths_to_start_codes(&mut data.to_vec());
            assert!(matches!(result, Err(MirrorError::BadVideo)), "{data:?}");
        }
    }

    #[test]
    fn a_wrong_key_is_noticed() {
        let header = PacketHeader::parse(&header(0, [0, 0], 5)).unwrap();
        // Not encrypted, so "decrypting" it yields noise.
        let result = demuxer().push(&header, vec![0, 0, 0, 1, 0x65]);
        assert!(matches!(result, Err(MirrorError::BadVideo)));
    }

    #[test]
    fn reads_parameter_sets_and_survives_truncated_ones() {
        let setup = [1, 100, 0, 31, 0xFF, 0xE1, 0, 2, 0x67, 9, 1, 0, 1, 0x68];
        assert_eq!(
            parameter_sets(&setup).unwrap(),
            [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68]
        );
        for length in 1..setup.len() {
            let result = parameter_sets(&setup[..length]);
            assert!(matches!(result, Err(MirrorError::BadSetup)), "{length}");
        }
        for h265 in [&[][..], b"\0\0\0\x20hvc1"] {
            let result = parameter_sets(h265);
            assert!(matches!(result, Err(MirrorError::UnsupportedCodec)));
        }
    }
}
