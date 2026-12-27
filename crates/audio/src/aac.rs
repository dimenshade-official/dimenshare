//! Decodes AAC-ELD with FFmpeg, which is in a library of its own, `dimenshare-aac.dll`.
//! `aac/` in this crate has its source code.

// Functions of a library can only be called through unsafe code.
#![allow(unsafe_code)]

use std::ffi::{CStr, OsStr, c_char, c_int, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{PCSTR, PCWSTR, s};

use crate::Frame;

const FILE_NAME: &str = "dimenshare-aac.dll";
/// What the iPad sends, as an `AudioSpecificConfig`: AAC-ELD, 44.1 kHz, stereo, 480 samples
/// per packet. The iPad does not transmit this.
const CONFIG: [u8; 4] = [0xF8, 0xE8, 0x50, 0x00];
/// Samples in one packet.
pub const FRAMES_PER_PACKET: usize = 480;

/// Why sound cannot be decoded.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The library is missing or damaged.
    #[error("cannot load {}: {reason}", path.display())]
    Library {
        /// Where it should be.
        path: PathBuf,
        /// What Windows says.
        reason: windows::core::Error,
    },
    /// The decoder did not start.
    #[error("the AAC decoder does not start")]
    Start,
    /// A packet is damaged. The next one may be fine.
    #[error("damaged sound packet (FFmpeg error {0})")]
    Packet(i32),
}

type Open = unsafe extern "C" fn(*const u8, c_int) -> Option<NonNull<c_void>>;
type Decode = unsafe extern "C" fn(NonNull<c_void>, *const u8, c_int, *mut f32, c_int) -> c_int;
type Close = unsafe extern "C" fn(NonNull<c_void>);
type Version = unsafe extern "C" fn() -> *const c_char;

/// The functions in the library, which stays loaded until the program ends.
#[derive(Clone, Copy)]
struct Library {
    open: Open,
    decode: Decode,
    close: Close,
}

impl Library {
    /// Loads the library, unless that was done before.
    fn get() -> Result<Self, Error> {
        static LIBRARY: OnceLock<Library> = OnceLock::new();
        if let Some(library) = LIBRARY.get() {
            return Ok(*library);
        }
        let path = find();
        let library = Self::load(&path).map_err(|reason| Error::Library { path, reason })?;
        Ok(*LIBRARY.get_or_init(|| library))
    }

    fn load(path: &Path) -> windows::core::Result<Self> {
        let wide: Vec<u16> = OsStr::new(path).encode_wide().chain([0]).collect();
        // SAFETY: the path ends with a zero. The types of the functions are those in
        // dimenshare-aac.c, and the library is never unloaded.
        unsafe {
            // The full path, and Windows' own folder for what the library needs in turn: no
            // other folder can slip in a library of the same name.
            let library =
                LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let version = function(library, s!("dimenshare_aac_version"))?;
            let version = std::mem::transmute::<Function, Version>(version)();
            let version = CStr::from_ptr(version).to_string_lossy();
            tracing::debug!(%version, "loaded FFmpeg's AAC decoder");
            Ok(Self {
                open: std::mem::transmute::<Function, Open>(function(
                    library,
                    s!("dimenshare_aac_open"),
                )?),
                decode: std::mem::transmute::<Function, Decode>(function(
                    library,
                    s!("dimenshare_aac_decode"),
                )?),
                close: std::mem::transmute::<Function, Close>(function(
                    library,
                    s!("dimenshare_aac_close"),
                )?),
            })
        }
    }
}

type Function = unsafe extern "system" fn() -> isize;

fn function(library: HMODULE, name: PCSTR) -> windows::core::Result<Function> {
    // SAFETY: `library` is loaded and `name` ends with a zero.
    unsafe { GetProcAddress(library, name) }.ok_or_else(windows::core::Error::from_thread)
}

/// Next to the program. While developing also where `aac/build.ps1` puts it.
fn find() -> PathBuf {
    let installed = std::env::current_exe()
        .unwrap_or_default()
        .with_file_name(FILE_NAME);
    if cfg!(any(test, debug_assertions)) && !installed.exists() {
        return Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../dist")
            .join(FILE_NAME);
    }
    installed
}

/// Decodes one stream of sound.
pub struct Decoder {
    library: Library,
    decoder: NonNull<c_void>,
    output: Vec<Frame>,
}

// SAFETY: FFmpeg's decoder is not tied to a thread, and `&mut self` keeps calls apart.
unsafe impl Send for Decoder {}

impl Decoder {
    /// Prepares decoding.
    pub fn new() -> Result<Self, Error> {
        let library = Library::get()?;
        // SAFETY: the pointer and length describe `CONFIG`, which the library copies.
        let decoder = unsafe { (library.open)(CONFIG.as_ptr(), CONFIG.len() as c_int) };
        Ok(Self {
            library,
            decoder: decoder.ok_or(Error::Start)?,
            // FFmpeg refuses to write more than this.
            output: vec![[0.0; 2]; FRAMES_PER_PACKET],
        })
    }

    /// Decodes one packet. Packets build on the ones before, so they have to come in order.
    pub fn decode(&mut self, packet: &[u8]) -> Result<&[Frame], Error> {
        let length = c_int::try_from(packet.len()).unwrap_or(c_int::MAX);
        // SAFETY: both pairs of pointer and length describe valid memory. A `Frame` is two
        // floats without padding, which is what the library writes.
        let count = unsafe {
            (self.library.decode)(
                self.decoder,
                packet.as_ptr(),
                length,
                self.output.as_mut_ptr().cast(),
                self.output.len() as c_int,
            )
        };
        let count = usize::try_from(count).map_err(|_| Error::Packet(count))?;
        Ok(&self.output[..count])
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: opened by the same library, and not used afterwards.
        unsafe { (self.library.close)(self.decoder) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_signal::{encode_tones, loudness_at, silence};

    #[test]
    fn decodes_each_channel_to_its_own_tone() {
        // Line k of the spectrum stands for the frequency (k + 1/2) * 44100 / 960.
        let (left, right) = (20, 60);
        let frequency = |line: usize| (line as f32 + 0.5) * 44_100.0 / 960.0;
        let mut decoder = Decoder::new().unwrap();
        let mut sound = Vec::new();
        for packet in encode_tones(left, right, 40) {
            let frames = decoder.decode(&packet).unwrap();
            assert_eq!(frames.len(), FRAMES_PER_PACKET);
            sound.extend_from_slice(frames);
        }

        // The decoder needs a moment to get going.
        let sound = &sound[4 * FRAMES_PER_PACKET..];
        for (channel, own, other) in [(0, left, right), (1, right, left)] {
            let samples: Vec<f32> = sound.iter().map(|frame| frame[channel]).collect();
            let wanted = loudness_at(&samples, frequency(own));
            let unwanted = loudness_at(&samples, frequency(other));
            assert!(wanted > 0.01, "channel {channel}: {wanted}");
            assert!(wanted > 100.0 * unwanted, "{channel}: {wanted} {unwanted}");
        }
    }

    #[test]
    fn decodes_silence() {
        let mut decoder = Decoder::new().unwrap();
        for _ in 0..3 {
            let frames = decoder.decode(&silence()).unwrap();
            assert!(frames.iter().all(|frame| *frame == [0.0; 2]));
        }
    }

    #[test]
    fn survives_any_input() {
        let mut decoder = Decoder::new().unwrap();
        assert!(decoder.decode(&[]).is_err());
        assert!(decoder.decode(&vec![0; 70_000]).is_err());

        // Valid packets with random changes get further than pure noise.
        let mut random = 1_u32;
        let mut next = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 16) as usize
        };
        for mut packet in encode_tones(20, 60, 5_000) {
            for _ in 0..next() % 4 {
                let at = next() % packet.len();
                packet[at] = next() as u8;
            }
            packet.truncate(1 + next() % (2 * packet.len()));
            if let Ok(frames) = decoder.decode(&packet) {
                assert!(frames.len() <= FRAMES_PER_PACKET);
            }
        }
        // And it still works.
        let packet = silence();
        assert!((0..3).any(|_| decoder.decode(&packet).is_ok()));
    }
}
