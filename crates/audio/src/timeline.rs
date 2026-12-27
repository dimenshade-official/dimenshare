//! Decides which sound to play at which moment.
//!
//! The iPad says when each sample is due, on its own clock, and pictures have times on the
//! same clock. Showing a picture takes a moment: it is compressed, sent and decoded. So a
//! picture that is due at `t` is seen at `t + d`, and its sound has to be heard at `t + d`
//! as well. [`PictureClock`] measures `d`.
//!
//! The offset between the clocks of the iPad and the PC is part of `d`. It need not be
//! known, and it does not matter that no two clocks run equally fast: `d` then changes
//! slowly, and [`Timeline`] follows by playing up to 0.5 % faster or slower, which nobody
//! hears.
//!
//! If sound arrives too late to be in step with the picture, it is played as soon as
//! possible instead.
//!
//! All times are in seconds, on this PC's clock unless noted otherwise.

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::{Frame, SAMPLE_RATE};

const RATE: f64 = SAMPLE_RATE as f64;

/// Time between two arrivals that may pass without a gap in the sound.
const SLACK: f64 = 0.005;
/// Larger errors are corrected by a jump, smaller ones by playing faster or slower.
const JUMP: f64 = 0.060;
/// An error that starts a correction, and one that ends it.
const TOLERANCE: (f64, f64) = (0.004, 0.0005);
/// The largest change of speed.
const MAX_BEND: f64 = 0.005;
/// How long a correction should take.
const CORRECTION: f64 = 2.0;
/// How long to remember that sound came unusually late.
const MEMORY: f64 = 10.0;
/// Times that differ by more than this have nothing to do with each other.
const UNRELATED: f64 = 2.0;
/// A longer gap is not filled with silence.
const MAX_GAP: i64 = SAMPLE_RATE as i64;
/// The iPad sends sound 0.25 s ahead. Much more than that is a mistake.
const MAX_QUEUE: usize = 2 * SAMPLE_RATE as usize;
/// Samples that it takes to fade in: 3 ms.
const FADE: f32 = 128.0;

/// Now, on the clock that all times in this module use.
pub(crate) fn now() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

/// Locks `mutex`, even if a thread crashed while it held the lock.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Knows how long after their time pictures are shown, so that sound can match. Clones
/// share what they know.
#[derive(Debug, Clone, Default)]
pub struct PictureClock(Arc<Mutex<PictureDelay>>);

#[derive(Debug, Default)]
struct PictureDelay {
    average: Option<f64>,
    /// How many pictures the average is made of.
    count: u32,
    /// How many pictures in a row did not fit the average at all.
    strange: u32,
}

impl PictureClock {
    /// Forgets everything, because another device's pictures follow.
    pub fn reset(&self) {
        *lock(&self.0) = PictureDelay::default();
    }

    /// Notes that the picture with this time has just been shown.
    pub fn shown(&self, time: Duration) {
        lock(&self.0).add(now() - time.as_secs_f64());
    }

    pub(crate) fn delay(&self) -> Option<f64> {
        lock(&self.0).average
    }
}

impl PictureDelay {
    fn add(&mut self, delay: f64) {
        match &mut self.average {
            // Slowly after a while, so that a single late picture does not disturb the sound.
            // The first one is always late, because decoding starts with it.
            Some(average) if (delay - *average).abs() < UNRELATED => {
                self.count += 1;
                *average += (delay - *average) / f64::from(self.count.min(50));
                self.strange = 0;
            }
            Some(_) if self.strange < 10 => self.strange += 1,
            _ => {
                self.average = Some(delay);
                self.count = 1;
                self.strange = 0;
            }
        }
    }
}

/// Relates a time in samples to one in seconds.
#[derive(Debug, Clone, Copy)]
struct Clock {
    sample: i64,
    time: f64,
}

impl Clock {
    fn time_of(self, sample: i64) -> f64 {
        self.time + (sample - self.sample) as f64 / RATE
    }

    fn sample_at(self, time: f64) -> f64 {
        self.sample as f64 + (time - self.time) * RATE
    }
}

/// How long after their time packets arrive.
#[derive(Debug, Clone, Copy)]
struct Lateness {
    typical: f64,
    /// The worst case, which fades after a while.
    worst: f64,
    updated: f64,
}

/// What happened while playing, for the log.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Stats {
    /// Seconds of sound played.
    pub played: f64,
    /// How often there was nothing left to play.
    pub ran_dry: u32,
    /// How often sound was skipped or delayed to get back in step.
    pub jumps: u32,
    /// Seconds that never arrived and were replaced by silence.
    pub lost: f64,
    /// Seconds by which the sound comes after its picture.
    pub behind: Option<f64>,
}

/// Sound that waits to be played, and the clocks that say when.
pub(crate) struct Timeline {
    queue: VecDeque<Frame>,
    /// Time in samples of the first frame in the queue.
    front: i64,
    /// The next sample to play lies this far between the second and third frame.
    fraction: f64,
    clock: Option<Clock>,
    /// Whether `clock` comes from the iPad. Before that, sound is due when it arrives.
    synchronised: bool,
    lateness: Option<Lateness>,
    playing: bool,
    /// How far playing is ahead, averaged.
    error: f64,
    correcting: bool,
    volume: f32,
    /// Follows `volume` smoothly.
    gain: f32,
    fade: f32,
    /// What was played last. Dies away instead of stopping with a click.
    tail: Frame,
    stats: Stats,
}

impl Timeline {
    pub fn new(volume: f32) -> Self {
        Self {
            queue: VecDeque::with_capacity(MAX_QUEUE),
            front: 0,
            fraction: 0.0,
            clock: None,
            synchronised: false,
            lateness: None,
            playing: false,
            error: 0.0,
            correcting: false,
            volume,
            gain: volume,
            fade: 0.0,
            tail: [0.0; 2],
            stats: Stats::default(),
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Discards what has not been played yet.
    pub fn flush(&mut self) {
        self.queue.clear();
        self.playing = false;
    }

    /// Learns that `sample` is due at `time` on the iPad's clock.
    pub fn synchronise(&mut self, sample: u32, time: Duration) {
        let sample = self.unwrap(sample);
        let new = Clock {
            sample,
            time: time.as_secs_f64(),
        };
        if let Some(old) = self.clock.replace(new)
            && let Some(lateness) = &mut self.lateness
        {
            // The same arrivals, seen on the new clock.
            let shift = new.time - old.time_of(sample);
            lateness.typical -= shift;
            lateness.worst -= shift;
        }
        self.synchronised = true;
    }

    /// Adds a packet's sound, which arrived `now`.
    pub fn push(&mut self, sample: u32, frames: &[Frame], now: f64) {
        let at = self.unwrap(sample);
        self.note_arrival(at, now);

        let end = self.front + self.queue.len() as i64;
        if self.queue.is_empty() || at > end + MAX_GAP {
            self.flush();
            self.front = at;
        } else if at > end {
            self.stats.lost += (at - end) as f64 / RATE;
            self.queue.extend((end..at).map(|_| [0.0; 2]));
        }
        let end = self.front + self.queue.len() as i64;
        let known = usize::try_from(end - at).unwrap_or(0);
        let new = frames.iter().skip(known);
        self.queue.extend(new.map(|frame| frame.map(tame)));

        let excess = self.queue.len().saturating_sub(MAX_QUEUE);
        if excess > 0 {
            self.queue.drain(..excess);
            self.front += excess as i64;
            self.playing = false;
        }
    }

    /// Extends a time in samples, which wraps around every 27 hours, to one that does not.
    fn unwrap(&self, sample: u32) -> i64 {
        let Some(clock) = self.clock else {
            return sample.into();
        };
        let difference = sample.wrapping_sub(clock.sample as u32).cast_signed();
        clock.sample + i64::from(difference)
    }

    fn note_arrival(&mut self, sample: i64, now: f64) {
        let start = Clock { sample, time: now };
        let late = now - self.clock.get_or_insert(start).time_of(sample);
        match &mut self.lateness {
            Some(known) if (late - known.typical).abs() < UNRELATED => {
                let fading = ((now - known.updated) / MEMORY).clamp(0.0, 1.0);
                known.typical += (late - known.typical) * 0.02;
                known.worst += (known.typical - known.worst) * fading;
                known.worst = known.worst.max(late);
                known.updated = now;
            }
            unrelated => {
                let late = if unrelated.is_some() {
                    // The iPad has started counting anew.
                    self.queue.clear();
                    self.playing = false;
                    self.clock = Some(start);
                    self.synchronised = false;
                    0.0
                } else {
                    late
                };
                *unrelated = Some(Lateness {
                    typical: late,
                    worst: late,
                    updated: now,
                });
            }
        }
    }

    /// Fills `output`, whose first sample will be heard at `now + ahead`. `picture` is how
    /// long after their time pictures are shown.
    pub fn pull(&mut self, output: &mut [Frame], now: f64, ahead: f64, picture: Option<f64>) {
        let silent = self.steer(output.len(), now, ahead, picture);
        let (start, rest) = output.split_at_mut(silent);
        for frame in start {
            *frame = self.finish(None);
        }
        let step = self.step();
        for frame in rest {
            let next = self.next(step);
            *frame = self.finish(next);
        }
        self.stats.played += output.len() as f64 / RATE;
    }

    /// Compares what would be played next with what should be. Returns how many samples of
    /// silence come first.
    fn steer(&mut self, length: usize, now: f64, ahead: f64, picture: Option<f64>) -> usize {
        let (Some(clock), Some(lateness)) = (self.clock, self.lateness) else {
            return length;
        };
        // A sample has to be here before the block that it belongs to is filled.
        let possible = lateness.worst + ahead + length as f64 / RATE + SLACK;
        let delay = match picture {
            Some(picture) if self.synchronised => {
                self.stats.behind = Some(possible.max(picture) - picture);
                possible.max(picture)
            }
            _ => possible,
        };
        let wanted = clock.sample_at(now + ahead - delay);

        if self.playing {
            let error = self.position() - wanted;
            self.error += (error - self.error) * 0.1;
            if self.error.abs() < JUMP * RATE {
                return 0;
            }
            self.stats.jumps += 1;
            self.playing = false;
        }
        // Start with the right sample, or wait until the first one is due.
        let overdue = wanted.round() as i64 - 1 - self.front;
        let skipped = overdue.clamp(0, self.queue.len() as i64);
        self.queue.drain(..skipped as usize);
        self.front += skipped;
        let silent = (-overdue).clamp(0, length as i64) as usize;
        if silent < length && self.queue.len() > 3 {
            self.playing = true;
            self.fraction = 0.0;
            self.error = 0.0;
            self.correcting = false;
            self.fade = 0.0;
            silent
        } else {
            length
        }
    }

    fn position(&self) -> f64 {
        (self.front + 1) as f64 + self.fraction
    }

    /// How far to move for each sample: 1, unless there is an error to correct.
    fn step(&mut self) -> f64 {
        let error = self.error / RATE;
        let (start, end) = TOLERANCE;
        self.correcting = error.abs() > if self.correcting { end } else { start };
        if self.correcting {
            1.0 - (error / CORRECTION).clamp(-MAX_BEND, MAX_BEND)
        } else if self.fraction > 0.0 {
            // Moves on to a whole sample. From there sound passes through unchanged.
            1.0 + MAX_BEND / 10.0
        } else {
            1.0
        }
    }

    fn next(&mut self, step: f64) -> Option<Frame> {
        if !self.playing {
            return None;
        }
        let (Some(&a), Some(&b), Some(&c), Some(&d)) = (
            self.queue.front(),
            self.queue.get(1),
            self.queue.get(2),
            self.queue.get(3),
        ) else {
            self.playing = false;
            self.stats.ran_dry += 1;
            return None;
        };
        let at = self.fraction as f32;
        let frame = if at == 0.0 {
            b
        } else {
            std::array::from_fn(|channel| {
                interpolate([a[channel], b[channel], c[channel], d[channel]], at)
            })
        };
        self.fraction += step;
        let passed = self.fraction.floor();
        if passed >= 1.0 {
            // The queue has at least the four samples from above, and `step` is about 1.
            let count = (passed as usize).min(self.queue.len());
            self.queue.drain(..count);
            self.front += count as i64;
            // Without a correction, samples are used just as they are.
            self.fraction = if self.correcting {
                self.fraction - passed
            } else {
                0.0
            };
        }
        Some(frame)
    }

    /// Applies the volume, and avoids clicks where sound starts and stops.
    fn finish(&mut self, frame: Option<Frame>) -> Frame {
        self.gain += (self.volume - self.gain) * 0.005;
        self.tail = self.tail.map(|value| value * 0.97);
        let Some(frame) = frame else {
            return self.tail;
        };
        if self.fade < 1.0 {
            self.fade += 1.0 / FADE;
            let (gain, tail) = (self.gain * self.fade, self.tail);
            return [frame[0] * gain + tail[0], frame[1] * gain + tail[1]];
        }
        let frame = frame.map(|value| value * self.gain);
        self.tail = frame;
        frame
    }
}

/// A damaged packet can decode to anything, but the speaker should only get sound.
fn tame(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// The value between `b` and `c`, on a smooth curve through all four (Catmull-Rom).
fn interpolate([a, b, c, d]: [f32; 4], at: f32) -> f32 {
    let bend = 3.0 * (b - c) + d - a;
    b + 0.5 * at * (c - a + at * (2.0 * a - 5.0 * b + 4.0 * c - d + at * bend))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: u32 = 480;
    const BLOCK: usize = 441;
    /// Between filling a block and hearing it.
    const AHEAD: f64 = 0.02;

    /// Sound that tells its own time: a ramp that restarts every second.
    fn ramp(sample: i64) -> f32 {
        sample.rem_euclid(44_100) as f32 / 44_100.0
    }

    fn packet(sample: i64) -> Vec<Frame> {
        (sample..sample + i64::from(PACKET))
            .map(|at| [ramp(at), -ramp(at)])
            .collect()
    }

    /// An iPad whose clock started 1000 s before this PC's and may run at another speed.
    struct Simulation {
        timeline: Timeline,
        now: f64,
        first_sample: u32,
        sent: i64,
        speed: f64,
        /// How long before it is due sound is sent.
        lead: f64,
        /// How long packets take, by their number.
        journey: fn(i64) -> f64,
        picture: Option<f64>,
        /// The error of each block that was played, in seconds.
        errors: Vec<f64>,
    }

    impl Simulation {
        fn new() -> Self {
            Self {
                timeline: Timeline::new(1.0),
                now: 0.0,
                first_sample: 1_000_000,
                sent: 0,
                speed: 1.0,
                lead: 0.25,
                journey: |_| 0.005,
                picture: Some(-1000.0 + 0.05),
                errors: Vec::new(),
            }
        }

        /// When the iPad's sample is due, on the iPad's clock.
        fn due(sample: i64) -> f64 {
            1000.0 + 0.25 + sample as f64 / RATE
        }

        /// Whether the packet that starts with this sample got here by now.
        fn has_arrived(&self, sample: i64) -> bool {
            let ipad_now = 1000.0 + self.now * self.speed;
            Self::due(sample) - self.lead + (self.journey)(sample / 480) <= ipad_now
        }

        fn run(&mut self, seconds: f64) {
            let blocks = (seconds * RATE / BLOCK as f64).ceil() as usize;
            for _ in 0..blocks {
                while self.has_arrived(self.sent) {
                    let sample = self.first_sample.wrapping_add(self.sent as u32);
                    if self.sent % 48_000 == 0 {
                        let time = Duration::from_secs_f64(Self::due(self.sent));
                        self.timeline.synchronise(sample, time);
                    }
                    self.timeline.push(sample, &packet(self.sent), self.now);
                    self.sent += i64::from(PACKET);
                }
                let mut block = [[0.0; 2]; BLOCK];
                self.timeline
                    .pull(&mut block, self.now, AHEAD, self.picture);
                self.check(&block);
                self.now += BLOCK as f64 / RATE;
            }
        }

        fn check(&mut self, block: &[Frame]) {
            // The time that is heard, compared with that of the picture seen then.
            let [left, right] = block[BLOCK - 1];
            assert!((left + right).abs() < 1e-6, "channels are mixed up");
            if !self.timeline.playing || self.timeline.fade < 1.0 {
                return;
            }
            let heard_at = self.now + AHEAD + (BLOCK - 1) as f64 / RATE;
            let picture = self.picture.unwrap_or(-1000.0) + heard_at * (1.0 - self.speed);
            let expected = (heard_at - picture - Self::due(0)) * RATE;
            let error = f64::from(left) * RATE - expected;
            self.errors
                .push((error + 22_050.0).rem_euclid(RATE) / RATE - 0.5);
        }

        /// The largest error in the last `seconds`.
        fn worst(&self, seconds: f64) -> f64 {
            let blocks = (seconds * RATE / BLOCK as f64) as usize;
            assert!(self.errors.len() >= blocks, "hardly anything was played");
            let last = &self.errors[self.errors.len() - blocks..];
            last.iter().fold(0.0, |worst, error| worst.max(error.abs()))
        }
    }

    #[test]
    fn sound_matches_the_picture() {
        let mut simulation = Simulation::new();
        simulation.run(10.0);
        assert!(simulation.worst(9.0) < 0.001, "{}", simulation.worst(9.0));
        let stats = simulation.timeline.stats();
        assert_eq!((stats.ran_dry, stats.jumps, stats.lost), (0, 0, 0.0));
        assert_eq!(stats.behind, Some(0.0));
    }

    #[test]
    fn follows_a_clock_that_runs_at_another_speed() {
        for speed in [1.0002, 0.9998] {
            let mut simulation = Simulation::new();
            simulation.speed = speed;
            // The picture's delay drifts in the same way. `check` expects that.
            for _ in 0..6000 {
                simulation.picture = Some(-999.95 - simulation.now * (speed - 1.0));
                let base = simulation.picture;
                simulation.run(0.01);
                simulation.picture = base;
            }
            let stats = simulation.timeline.stats();
            assert_eq!((stats.ran_dry, stats.jumps), (0, 0), "{speed}");
        }
    }

    #[test]
    fn a_changed_picture_delay_is_followed_without_a_jump() {
        let mut simulation = Simulation::new();
        simulation.run(2.0);
        simulation.picture = simulation.picture.map(|delay| delay + 0.03);
        simulation.run(12.0);
        assert!(simulation.worst(1.0) < 0.005, "{}", simulation.worst(1.0));
        assert_eq!(simulation.timeline.stats().jumps, 0);
    }

    #[test]
    fn uneven_arrival_leaves_no_gaps() {
        let mut simulation = Simulation::new();
        simulation.journey = |packet| 0.005 + (packet * 7919 % 100) as f64 * 0.001;
        simulation.run(10.0);
        assert_eq!(simulation.timeline.stats().ran_dry, 0);
        assert!(simulation.worst(9.0) < 0.001);
    }

    #[test]
    fn late_sound_is_played_as_soon_as_possible() {
        let mut simulation = Simulation::new();
        // Sent only when it is due, and slowly, so it cannot match the picture.
        simulation.lead = 0.0;
        simulation.journey = |packet| 0.080 + (packet % 5) as f64 * 0.004;
        simulation.run(20.0);
        let stats = simulation.timeline.stats();
        assert_eq!(stats.jumps, 0);
        assert!(stats.ran_dry <= 2, "{stats:?}");
        let behind = stats.behind.unwrap();
        assert!((0.07..0.12).contains(&behind), "{behind}");
    }

    #[test]
    fn works_without_pictures_and_without_a_clock() {
        let mut simulation = Simulation::new();
        simulation.picture = None;
        simulation.run(3.0);
        assert_eq!(simulation.timeline.stats().ran_dry, 0);

        let mut timeline = Timeline::new(1.0);
        let mut heard = false;
        for step in 0..200_i64 {
            let now = step as f64 * 480.0 / RATE;
            timeline.push(step as u32 * PACKET, &packet(step * 480), now);
            let mut block = [[0.0; 2]; PACKET as usize];
            timeline.pull(&mut block, now, AHEAD, Some(5000.0));
            heard |= block.iter().any(|frame| frame[0] > 0.5);
        }
        assert!(heard);
        assert_eq!(timeline.stats().ran_dry, 0);
        assert_eq!(timeline.stats().behind, None);
    }

    #[test]
    fn lost_packets_become_silence_of_the_same_length() {
        let mut timeline = Timeline::new(1.0);
        timeline.push(0, &packet(0), 0.0);
        timeline.push(3 * PACKET, &packet(1440), 0.0);
        assert_eq!(timeline.queue.len(), 4 * 480);
        assert_eq!(timeline.queue[480 + 5], [0.0; 2]);
        assert_eq!(timeline.queue[1440 + 5][0], ramp(1445));

        // One that is there already changes nothing.
        timeline.push(3 * PACKET, &packet(0), 0.0);
        assert_eq!(timeline.queue.len(), 4 * 480);
        assert_eq!(timeline.queue[1440 + 5][0], ramp(1445));
    }

    #[test]
    fn times_may_wrap_around_and_start_over() {
        let mut simulation = Simulation::new();
        simulation.first_sample = u32::MAX - 100_000;
        simulation.run(5.0);
        assert!(simulation.worst(4.0) < 0.001);
        assert_eq!(simulation.timeline.stats().jumps, 0);

        // As if the iPad began a new stream on the same connection.
        simulation.first_sample = 77_000_000;
        simulation.run(5.0);
        assert!(simulation.worst(2.0) < 0.001, "{}", simulation.worst(2.0));
    }

    #[test]
    fn the_queue_stays_short() {
        let mut timeline = Timeline::new(1.0);
        for step in 0..1000_u32 {
            timeline.push(step * PACKET, &packet(i64::from(step) * 480), 0.0);
        }
        assert!(timeline.queue.len() <= MAX_QUEUE);
        timeline.flush();
        assert!(timeline.queue.is_empty());
    }

    #[test]
    fn starting_stopping_and_volume_do_not_click() {
        let mut timeline = Timeline::new(1.0);
        let loud = vec![[0.9, -0.9]; 480];
        let mut heard = Vec::new();
        for step in 0..60_u32 {
            let now = f64::from(step) * 480.0 / RATE;
            if step < 30 {
                timeline.push(step * PACKET, &loud, now);
            }
            if step == 20 {
                timeline.set_volume(0.1);
            }
            let mut block = [[0.0; 2]; 480];
            timeline.pull(&mut block, now, AHEAD, None);
            heard.extend(block.map(|frame| frame[0]));
        }
        let steepest = heard
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(steepest < 0.03, "{steepest}");
        assert!(heard.iter().any(|&value| value > 0.89));
        assert_eq!(heard.last().map(|value| value.abs() < 1e-3), Some(true));
    }

    #[test]
    fn nonsense_never_reaches_the_speaker() {
        let values = [f32::NAN, f32::INFINITY, -1e30, 0.5];
        assert_eq!(values.map(tame), [0.0, 0.0, -1.0, 0.5]);
    }

    #[test]
    fn a_slow_start_is_soon_forgotten() {
        let mut delay = PictureDelay::default();
        delay.add(5.3);
        for _ in 0..30 {
            delay.add(5.0);
        }
        assert!((delay.average.unwrap() - 5.0).abs() < 0.01);
    }

    #[test]
    fn single_late_pictures_hardly_matter() {
        let mut delay = PictureDelay::default();
        for _ in 0..100 {
            delay.add(5.0);
        }
        delay.add(5.4);
        assert!((delay.average.unwrap() - 5.0).abs() < 0.01);
        delay.add(900.0);
        assert!((delay.average.unwrap() - 5.0).abs() < 0.01);
        for _ in 0..11 {
            delay.add(900.0);
        }
        assert_eq!(delay.average, Some(900.0), "the iPad's clock has changed");
    }
}
