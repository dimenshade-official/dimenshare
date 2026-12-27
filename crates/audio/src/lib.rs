//! Plays the sound of the mirrored screen.
//!
//! - `aac`: turns packets into sound, with FFmpeg
//! - `timeline`: decides what to play when, so that sound and picture match
//! - [`Player`]: puts both together and plays through the default output device

mod aac;
#[cfg(test)]
mod test_signal;
mod timeline;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, StreamConfig};
use timeline::{Timeline, lock, now};

pub use aac::Error;
pub use timeline::PictureClock;

/// One moment of sound: left and right.
type Frame = [f32; 2];

/// Everything AirPlay sends has this rate.
const SAMPLE_RATE: u32 = 44_100;
/// Pause before trying to open an output device again.
const RETRY: Duration = Duration::from_secs(1);

/// Plays one device's sound. Has to stay on one thread.
pub struct Player {
    picture: PictureClock,
    volume: f32,
    stream: Option<Stream>,
}

/// What exists only while a device sends sound.
struct Stream {
    decoder: aac::Decoder,
    timeline: Arc<Mutex<Timeline>>,
    output: Option<cpal::Stream>,
    /// Set when the output device is gone.
    broken: Arc<AtomicBool>,
    /// When to try again to open one.
    retry: Instant,
    damaged: u32,
}

impl Player {
    /// Plays nothing yet. `picture` has to hear about every picture shown.
    pub fn new(picture: PictureClock) -> Self {
        Self {
            picture,
            volume: 1.0,
            stream: None,
        }
    }

    /// Gets ready for packets. Fails if they cannot be decoded.
    pub fn start(&mut self) -> Result<(), Error> {
        self.stop();
        let mut stream = Stream {
            decoder: aac::Decoder::new()?,
            timeline: Arc::new(Mutex::new(Timeline::new(self.volume))),
            output: None,
            broken: Arc::default(),
            retry: Instant::now(),
            damaged: 0,
        };
        stream.keep_open(&self.picture);
        self.stream = Some(stream);
        Ok(())
    }

    /// Learns that the time `sample`, counted in samples, equals `time` on the clock that
    /// pictures use.
    pub fn synchronise(&mut self, sample: u32, time: Duration) {
        if let Some(stream) = &self.stream {
            lock(&stream.timeline).synchronise(sample, time);
        }
    }

    /// Plays a packet when it is due. Does not wait for that.
    pub fn play(&mut self, sample: u32, packet: &[u8]) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        stream.keep_open(&self.picture);
        match stream.decoder.decode(packet) {
            Ok(frames) => lock(&stream.timeline).push(sample, frames, now()),
            Err(error) => {
                stream.damaged += 1;
                tracing::debug!(%error, "skipped");
            }
        }
    }

    /// Discards what has not been played yet.
    pub fn flush(&mut self) {
        if let Some(stream) = &self.stream {
            lock(&stream.timeline).flush();
        }
    }

    /// Multiplies the sound with `volume`, from 0 to 1.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        if let Some(stream) = &self.stream {
            lock(&stream.timeline).set_volume(volume);
        }
    }

    /// Stops playing and lets go of the output device.
    pub fn stop(&mut self) {
        let Some(stream) = self.stream.take() else {
            return;
        };
        let stats = lock(&stream.timeline).stats();
        tracing::info!(
            seconds = stats.played.round(),
            lost_seconds = stats.lost,
            damaged_packets = stream.damaged,
            ran_dry = stats.ran_dry,
            jumps = stats.jumps,
            ms_behind_picture = stats.behind.map(|seconds| (seconds * 1000.0).round()),
            "sound ended"
        );
    }
}

impl Stream {
    /// Opens the default output device, unless it is open. Headphones may be unplugged at
    /// any time, and a PC may have no output at all.
    fn keep_open(&mut self, picture: &PictureClock) {
        if self.broken.swap(false, Ordering::Relaxed) {
            self.output = None;
        }
        if self.output.is_some() || Instant::now() < self.retry {
            return;
        }
        self.retry = Instant::now() + RETRY;
        match self.open(picture) {
            Ok(output) => self.output = Some(output),
            Err(error) => tracing::warn!(%error, "cannot play sound; trying again"),
        }
    }

    fn open(&self, picture: &PictureClock) -> Result<cpal::Stream, cpal::Error> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(ErrorKind::DeviceNotAvailable)?;
        let config = StreamConfig {
            channels: 2,
            // Windows converts it to whatever the device needs.
            sample_rate: SAMPLE_RATE,
            buffer_size: BufferSize::Default,
        };
        let (timeline, picture) = (Arc::clone(&self.timeline), picture.clone());
        let broken = Arc::clone(&self.broken);
        let stream = device.build_output_stream(
            config,
            move |samples: &mut [f32], info| {
                let time = info.timestamp();
                let ahead = time.playback.saturating_duration_since(time.callback);
                let (frames, _) = samples.as_chunks_mut();
                lock(&timeline).pull(frames, now(), ahead.as_secs_f64(), picture.delay());
            },
            move |error| match error.kind() {
                // Playing goes on, on another device in the first case.
                ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => {
                    tracing::debug!(%error, "sound output");
                }
                _ => {
                    tracing::warn!(%error, "lost the sound output");
                    broken.store(true, Ordering::Relaxed);
                }
            },
            None,
        )?;
        stream.play()?;
        tracing::info!(%device, "playing sound");
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aac::FRAMES_PER_PACKET;
    use crate::test_signal::encode_tones;

    /// The whole way, through the real output device if there is one, but muted.
    #[test]
    fn plays_in_step_with_the_picture() {
        let picture = PictureClock::default();
        let mut player = Player::new(picture.clone());
        player.set_volume(0.0);
        player.start().unwrap();
        let opened = player.stream.as_ref().unwrap().output.is_some();

        // An iPad that was started 500 s earlier and sends 0.25 s ahead. Pictures take
        // 60 ms.
        let started = now() - 500.0;
        let packet_length = FRAMES_PER_PACKET as f64 / f64::from(SAMPLE_RATE);
        for (index, packet) in encode_tones(20, 60, 180).into_iter().enumerate() {
            let sample = (index * FRAMES_PER_PACKET) as u32;
            let sent = 500.0 + index as f64 * packet_length;
            let wait = sent - (now() - started);
            std::thread::sleep(Duration::from_secs_f64(wait.max(0.0)));
            if index % 90 == 0 {
                player.synchronise(sample, Duration::from_secs_f64(sent + 0.25));
            }
            let seen = Duration::from_secs_f64((now() - started - 0.06).max(0.0));
            picture.shown(seen);
            player.play(sample, &packet);
        }

        let stats = lock(&player.stream.as_ref().unwrap().timeline).stats();
        if opened {
            assert!(stats.played > 1.0, "{stats:?}");
            assert_eq!((stats.ran_dry, stats.jumps, stats.lost), (0, 0, 0.0));
            assert_eq!(stats.behind, Some(0.0), "sound is in step with the picture");
        }
        assert_eq!(player.stream.as_ref().unwrap().damaged, 0);
        player.stop();
    }
}
