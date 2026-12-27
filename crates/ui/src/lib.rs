//! Shows the mirrored screen. **Phase 4: nothing here yet.**
//!
//! Planned on `winit` for the window and `wgpu` (Direct3D 12) for drawing. The
//! window's event loop has to run on the main thread, so in Phase 4 the `app`
//! crate moves the Tokio runtime to a background thread. Pictures cross over
//! through a one-slot channel: if drawing falls behind, old pictures are dropped
//! and the delay does not grow.
