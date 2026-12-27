//! The sound of the mirrored screen, which comes over UDP.
//!
//! Packets arrive on two ports. All numbers in them are big-endian:
//!
//! ```text
//! data port                          control port
//! offset  size  meaning              offset  size  meaning
//!      1     1  0x60, sound               1     1  0xD4, clock
//!      2     2  sequence number           4     4  a time in samples ...
//!      4     4  time, in samples          8     8  ... and the same on the iPad's clock
//!     12        encrypted AAC-ELD         1     1  0xD6, a repeated packet
//!                                         4        the packet as on the data port
//! ```
//!
//! UDP loses, repeats and reorders packets. The iPad sends each packet three times, spread
//! over the next two packets, so little is really lost. [`Order`] sorts that out and asks
//! for the rest again.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use dimenshare_crypto::SoundCipher;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

/// What the receiver hands to the sound decoder.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundEvent {
    /// Packets follow: AAC-ELD, 44.1 kHz, stereo, 480 samples each.
    Started,
    /// Relates the two clocks. Comes about once per second.
    Clock {
        /// A time in samples, which wraps around.
        sample: u32,
        /// The same time on the clock that pictures use.
        time: Duration,
    },
    /// One packet, decrypted.
    Packet {
        /// When its first sample is due.
        sample: u32,
        /// The compressed sound.
        data: Vec<u8>,
    },
    /// What has not been played yet should not be.
    Flush,
    /// The user changed the volume on the iPad.
    Volume {
        /// How much to multiply the sound with, from 0 to 1.
        gain: f32,
    },
    /// The sound is over. May come more than once.
    Ended,
}

const HEADER_LENGTH: usize = 12;
const REPEATED_HEADER_LENGTH: usize = 4;
/// Stands for silence at the start, instead of a payload. Not encrypted.
const NO_SOUND: [u8; 4] = [0x00, 0x68, 0x34, 0x00];
/// Clock packets count from 1900, as NTP does, and pictures from the iPad's start.
const NTP_EPOCH_SECONDS: u64 = 2_208_988_800;

/// Packets to hold back for a missing one: 87 ms. The iPad sends sound about 250 ms ahead.
const MAX_WAITING: usize = 8;
/// Asks for a packet only once its three regular copies should have come.
const ASK_AFTER: usize = 3;
/// A larger difference means that the iPad started counting anew.
const MAX_JUMP: u16 = 512;

#[derive(Debug, PartialEq, Eq)]
struct Packet<'a> {
    sequence: u16,
    sample: u32,
    payload: &'a [u8],
}

fn parse_packet(bytes: &[u8]) -> Option<Packet<'_>> {
    let (header, payload) = bytes.split_first_chunk::<HEADER_LENGTH>()?;
    let [_, kind, s0, s1, t0, t1, t2, t3, ..] = *header;
    (kind & 0x7F == 0x60).then_some(Packet {
        sequence: u16::from_be_bytes([s0, s1]),
        sample: u32::from_be_bytes([t0, t1, t2, t3]),
        payload,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Control<'a> {
    Clock { sample: u32, time: Duration },
    Repeated(Packet<'a>),
}

fn parse_control(bytes: &[u8]) -> Option<Control<'_>> {
    match bytes.get(1)? & 0x7F {
        0x54 => {
            let sample = u32::from_be_bytes(*bytes.get(4..)?.first_chunk()?);
            let seconds = u32::from_be_bytes(*bytes.get(8..)?.first_chunk()?);
            let fraction = u32::from_be_bytes(*bytes.get(12..)?.first_chunk()?);
            let seconds = u64::from(seconds);
            let seconds = seconds.checked_sub(NTP_EPOCH_SECONDS).unwrap_or(seconds);
            let nanoseconds = (u64::from(fraction) * 1_000_000_000) >> 32;
            let time = Duration::from_secs(seconds) + Duration::from_nanos(nanoseconds);
            Some(Control::Clock { sample, time })
        }
        0x56 => parse_packet(bytes.get(REPEATED_HEADER_LENGTH..)?).map(Control::Repeated),
        _ => None,
    }
}

/// Puts packets into order and drops repeated ones.
#[derive(Default)]
struct Order {
    /// The sequence number to come next, once there was a first one.
    next: Option<u16>,
    /// Packets that came too early, by their distance from `next`.
    waiting: BTreeMap<u16, (u32, Vec<u8>)>,
    /// Whether the missing packets were asked for already.
    asked: bool,
}

/// Packets that the iPad should send again.
#[derive(Debug, PartialEq, Eq)]
struct Missing {
    first: u16,
    count: u16,
}

impl Order {
    /// Takes one packet, and passes on those that are ready.
    fn push(&mut self, packet: &Packet<'_>, ready: &mut Vec<(u32, Vec<u8>)>) -> Option<Missing> {
        let next = *self.next.get_or_insert(packet.sequence);
        let ahead = packet.sequence.wrapping_sub(next);
        if ahead > MAX_JUMP {
            if ahead > u16::MAX - MAX_JUMP {
                return None; // An old one.
            }
            // A new count. What was waiting belongs to the old one.
            *self = Self::default();
            return self.push(packet, ready);
        }
        self.waiting
            .entry(ahead)
            .or_insert_with(|| (packet.sample, packet.payload.to_vec()));

        if self.waiting.len() > MAX_WAITING {
            // The missing packets are too late by now. Go on without them.
            let first = self
                .waiting
                .first_key_value()
                .map_or(0, |(&ahead, _)| ahead);
            self.advance(first);
        }
        let mut taken = 0;
        while let Some(packet) = self.waiting.remove(&taken) {
            ready.push(packet);
            taken += 1;
        }
        self.advance(taken);

        let (&count, _) = self.waiting.first_key_value()?;
        if self.asked || self.waiting.len() < ASK_AFTER {
            return None;
        }
        self.asked = true;
        self.next.map(|first| Missing { first, count })
    }

    /// Moves `next`, from which the waiting packets count their distance.
    fn advance(&mut self, by: u16) {
        if by > 0 {
            self.next = self.next.map(|next| next.wrapping_add(by));
            let waiting = std::mem::take(&mut self.waiting);
            self.waiting = waiting.into_iter().map(|(at, p)| (at - by, p)).collect();
            self.asked = false;
        }
    }
}

fn request_for(missing: &Missing, number: u16) -> [u8; 8] {
    let mut bytes = [0x80, 0xD5, 0, 0, 0, 0, 0, 0];
    bytes[2..4].copy_from_slice(&number.to_be_bytes());
    bytes[4..6].copy_from_slice(&missing.first.to_be_bytes());
    bytes[6..].copy_from_slice(&missing.count.to_be_bytes());
    bytes
}

/// The two ports of a sound stream, and who may send to them.
pub(crate) struct Ports {
    pub data: UdpSocket,
    pub control: UdpSocket,
    /// The iPad's control port.
    pub client: SocketAddr,
}

/// Receives until the task is cancelled or nobody listens any more.
pub(crate) async fn receive(ports: Ports, cipher: SoundCipher, events: mpsc::Sender<SoundEvent>) {
    if events.send(SoundEvent::Started).await.is_err() {
        return;
    }
    let mut stream = Stream {
        cipher,
        events,
        order: Order::default(),
        ready: Vec::new(),
        requests: 0,
    };
    // Room for any packet: on Windows, a larger one than the buffer is an error.
    let mut buffers = (vec![0; 65536], vec![0; 65536]);
    loop {
        let (received, from_control) = tokio::select! {
            received = ports.data.recv_from(&mut buffers.0) => (received, false),
            received = ports.control.recv_from(&mut buffers.1) => (received, true),
        };
        let taken = match received {
            Ok((length, peer)) if peer.ip() != ports.client.ip() => {
                tracing::trace!(length, "ignoring a stranger");
                Ok(())
            }
            Ok((length, _)) if from_control => stream.control(&buffers.1[..length], &ports).await,
            Ok((length, _)) => stream.data(&buffers.0[..length], &ports).await,
            Err(error) => {
                // Windows reports here when the iPad did not accept a request. The pause
                // keeps a lasting failure from spinning the CPU.
                tracing::debug!(%error, "cannot receive sound");
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok(())
            }
        };
        if taken.is_err() {
            return;
        }
    }
}

/// Nobody listens to the sound any more.
struct NoListener;

/// Sound on its way from the network to the player.
struct Stream {
    cipher: SoundCipher,
    events: mpsc::Sender<SoundEvent>,
    order: Order,
    /// Packets that are in order now.
    ready: Vec<(u32, Vec<u8>)>,
    /// How often lost packets were asked for.
    requests: u16,
}

impl Stream {
    /// Takes what came in on the control port.
    async fn control(&mut self, bytes: &[u8], ports: &Ports) -> Result<(), NoListener> {
        match parse_control(bytes) {
            Some(Control::Repeated(packet)) => self.packet(&packet, ports).await,
            Some(Control::Clock { sample, time }) => {
                let event = SoundEvent::Clock { sample, time };
                self.events.send(event).await.map_err(|_| NoListener)
            }
            None => Ok(()),
        }
    }

    /// Takes what came in on the data port.
    async fn data(&mut self, bytes: &[u8], ports: &Ports) -> Result<(), NoListener> {
        match parse_packet(bytes) {
            Some(packet) => self.packet(&packet, ports).await,
            None => Ok(()),
        }
    }

    async fn packet(&mut self, packet: &Packet<'_>, ports: &Ports) -> Result<(), NoListener> {
        if let Some(missing) = self.order.push(packet, &mut self.ready) {
            tracing::debug!(?missing, "asking for lost sound");
            let request = request_for(&missing, self.requests);
            self.requests = self.requests.wrapping_add(1);
            // If this fails, the sound has a gap, which the player copes with.
            let _ = ports.control.send_to(&request, ports.client).await;
        }
        for (sample, mut data) in self.ready.drain(..) {
            if data.is_empty() || data == NO_SOUND {
                continue;
            }
            self.cipher.decrypt(&mut data);
            match self.events.try_send(SoundEvent::Packet { sample, data }) {
                Ok(()) => {}
                // Sound that has to wait here would come too late.
                Err(TrySendError::Full(_)) => tracing::debug!("the player is too slow"),
                Err(TrySendError::Closed(_)) => return Err(NoListener),
            }
        }
        Ok(())
    }
}

/// Reads the volume from the body of `SET_PARAMETER`: `volume: -15.5`, in decibels from
/// -30 to 0, or -144 for mute.
pub(crate) fn parse_volume(body: &[u8]) -> Option<f32> {
    let text = std::str::from_utf8(body).ok()?;
    let value = text.lines().find_map(|line| line.strip_prefix("volume:"))?;
    let decibels: f32 = value.trim().parse().ok()?;
    decibels.is_finite().then(|| decibels.clamp(-144.0, 0.0))
}

/// Turns decibels into a factor.
pub(crate) fn gain(decibels: f32) -> f32 {
    if decibels <= -100.0 {
        0.0
    } else {
        10.0_f32.powf(decibels / 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(sequence: u16, payload: &[u8]) -> Packet<'_> {
        Packet {
            sequence,
            sample: u32::from(sequence) * 480,
            payload,
        }
    }

    /// Sends packets with these sequence numbers. Returns those that came out.
    fn order(sequences: &[u16]) -> (Vec<u16>, Vec<Missing>) {
        let (mut order, mut ready, mut missing) = (Order::default(), Vec::new(), Vec::new());
        for &sequence in sequences {
            missing.extend(order.push(&packet(sequence, &sequence.to_be_bytes()), &mut ready));
        }
        let sequences = ready.iter().map(|(sample, data)| {
            let sequence = u16::from_be_bytes(data[..].try_into().unwrap());
            assert_eq!(*sample, u32::from(sequence) * 480);
            sequence
        });
        (sequences.collect(), missing)
    }

    #[test]
    fn parses_sound_and_clock_packets() {
        let bytes = [0x80, 0x60, 1, 2, 0, 0, 1, 0xE0, 0, 0, 0, 0, 0x8C, 0x55];
        let expected = Packet {
            sequence: 0x0102,
            sample: 480,
            payload: &[0x8C, 0x55],
        };
        assert_eq!(parse_packet(&bytes).as_ref(), Some(&expected));
        let repeated = [&[0x80, 0xD6, 0, 1], &bytes[..]].concat();
        assert_eq!(
            parse_control(&repeated),
            Some(Control::Repeated(expected)),
            "the same packet, sent again"
        );

        // 100.5 seconds after the iPad started, counted from 1900.
        let seconds = (NTP_EPOCH_SECONDS as u32 + 100).to_be_bytes();
        let mut clock = [&[0x90, 0xD4, 0, 4, 0, 0, 0, 9], &seconds[..]].concat();
        clock.extend([0x80, 0, 0, 0, 0, 0, 0, 0]);
        let expected = Control::Clock {
            sample: 9,
            time: Duration::from_millis(100_500),
        };
        assert_eq!(parse_control(&clock), Some(expected));
    }

    #[test]
    fn damaged_packets_are_ignored() {
        let clock = [&[0x80, 0xD4][..], &[0; 14]].concat();
        for length in 0..16 {
            assert_eq!(parse_control(&clock[..length]), None, "{length}");
        }
        assert!(parse_control(&clock).is_some());
        for length in 0..12 {
            assert_eq!(parse_packet(&[0x60; 12][..length]), None, "{length}");
        }
        assert_eq!(parse_control(&[0x80, 0xD6, 0, 1, 0x80, 0x60]), None);
        assert_eq!(parse_packet(&[0; 40]), None, "not sound");
    }

    #[test]
    fn repeated_packets_come_out_once() {
        // This is how the iPad sends them.
        let sent = [0, 0, 1, 0, 1, 2, 1, 2, 3, 2, 3, 4];
        assert_eq!(order(&sent), (vec![0, 1, 2, 3, 4], vec![]));
    }

    #[test]
    fn order_is_restored_across_the_wrap() {
        let sent = [65533, 65535, 65534, 1, 0, 2];
        assert_eq!(order(&sent), (vec![65533, 65534, 65535, 0, 1, 2], vec![]));
    }

    #[test]
    fn lost_packets_are_asked_for_once_and_then_given_up() {
        let mut sent = vec![10, 13, 14, 15, 16];
        let missing = vec![Missing {
            first: 11,
            count: 2,
        }];
        let (received, asked) = order(&sent);
        assert_eq!(received, [10]);
        assert_eq!(asked, missing);

        sent.extend([12, 11]);
        assert_eq!(order(&sent), ((10..=16).collect(), asked));

        let lost: Vec<u16> = [10].into_iter().chain(13..=21).collect();
        let (received, asked) = order(&lost);
        assert_eq!(received, lost, "goes on without them");
        assert_eq!(asked, missing);
    }

    #[test]
    fn a_new_count_starts_over() {
        assert_eq!(order(&[7, 8, 40_000, 40_001]).0, [7, 8, 40_000, 40_001]);
        // Far too old for a repetition, so this is a new count as well.
        assert_eq!(order(&[5000, 1, 2]).0, [5000, 1, 2]);
    }

    #[test]
    fn asks_in_the_way_the_ipad_expects() {
        let missing = Missing {
            first: 0x0102,
            count: 3,
        };
        assert_eq!(request_for(&missing, 7), [0x80, 0xD5, 0, 7, 1, 2, 0, 3]);
    }

    #[test]
    fn reads_the_volume() {
        assert_eq!(parse_volume(b"volume: -15.500000\r\n"), Some(-15.5));
        assert_eq!(parse_volume(b"volume: 5\r\n"), Some(0.0), "never louder");
        for body in [
            &b"progress: 1/2/3\r\n"[..],
            b"volume: NaN",
            b"volume:",
            b"\xFF",
        ] {
            assert_eq!(parse_volume(body), None);
        }
        assert_eq!((gain(0.0), gain(-144.0)), (1.0, 0.0));
        assert!((gain(-20.0) - 0.1).abs() < 1e-6);
    }
}
