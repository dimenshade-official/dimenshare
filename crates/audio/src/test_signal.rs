//! A tiny AAC-ELD encoder, just able to produce silence and pure tones. With it the tests
//! need no recording, and know exactly what should come out.

use std::f32::consts::TAU;

/// Lines of the spectrum that a packet can fill: 15 bands, which end at line 64.
const BANDS: u32 = 15;
const LINES: usize = 64;

/// Collects bits, first bit first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    count: usize,
}

impl Bits {
    fn put(&mut self, value: u32, length: u32) {
        for shift in (0..length).rev() {
            if self.count.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let bit = (value >> shift & 1) as u8;
            self.bytes[self.count / 8] |= bit << (7 - self.count % 8);
            self.count += 1;
        }
    }
}

/// A packet of silence.
pub fn silence() -> Vec<u8> {
    let mut bits = Bits::default();
    bits.put(0, 6); // No bands.
    bits.put(0, 2); // Left and right are separate.
    for _ in 0..2 {
        bits.put(100, 8); // Loudness, which does not matter.
        bits.put(0, 1); // No noise shaping.
    }
    bits.bytes
}

/// `count` packets with one tone on the left and another on the right. A tone is given as
/// its line in the spectrum.
pub fn encode_tones(left: usize, right: usize, count: usize) -> Vec<Vec<u8>> {
    let packet = |index: usize| {
        let mut bits = Bits::default();
        bits.put(BANDS, 6);
        bits.put(0, 2); // Left and right are separate.
        for line in [left, right] {
            // The phase of a tone in the middle of an even line moves on by a quarter turn
            // from packet to packet.
            channel(&mut bits, line, matches!(index % 4, 0 | 1));
        }
        bits.bytes
    };
    (0..count).map(packet).collect()
}

fn channel(bits: &mut Bits, line: usize, positive: bool) {
    assert!(line < LINES && line.is_multiple_of(2));
    bits.put(180, 8); // Loudness.
    bits.put(1, 4); // Code book 1 ...
    bits.put(BANDS, 5); // ... for all bands.
    for _ in 0..BANDS {
        bits.put(0, 1); // As loud as the band before.
    }
    bits.put(0, 1); // No noise shaping.
    for first in (0..LINES).step_by(4) {
        // Code book 1 has a code for each group of four lines with values from -1 to 1.
        // These are the ones for a single 1 or -1, by its place in the group.
        let codes = [[0x11, 0x10], [0x17, 0x13], [0x15, 0x16], [0x12, 0x14]];
        match line.checked_sub(first).and_then(|place| codes.get(place)) {
            Some(code) => bits.put(code[usize::from(positive)], 5),
            None => bits.put(0, 1),
        }
    }
}

/// The amplitude of the part of `samples` that has this frequency, in Hz.
pub fn loudness_at(samples: &[f32], frequency: f32) -> f32 {
    let length = samples.len() as f32;
    let (mut real, mut imaginary) = (0.0, 0.0);
    for (index, sample) in samples.iter().enumerate() {
        let index = index as f32;
        // Fading in and out keeps other frequencies from leaking in.
        let window = 1.0 - (TAU * index / length).cos();
        let (sin, cos) = (TAU * (frequency * index / 44_100.0).fract()).sin_cos();
        real += sample * window * cos;
        imaginary += sample * window * sin;
    }
    2.0 / length * f32::hypot(real, imaginary)
}
