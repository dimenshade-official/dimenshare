//! Turns decrypted media into pictures and sound. **Phase 3: nothing here yet.**
//!
//! - In: H.264 access units and AAC-ELD packets, already decrypted, each with
//!   its presentation time.
//! - Out: NV12 pictures for the `ui` crate, and PCM samples at 44.1 kHz stereo.
//!
//! Planned on `ffmpeg-next`, because FFmpeg covers both codecs. Windows' own
//! Media Foundation decodes H.264 but not AAC-ELD, which mirroring uses.
