//! Dimenshare's window: a home screen that explains how to connect, and the mirrored
//! picture once a device does.
//!
//! - `window`: the window itself, mouse and keyboard. Runs on the main thread.
//! - `home`: texts and layout of the home screen.
//! - `controls`: the buttons over a mirrored picture.
//! - `pen`: shapes, text and icons for both.
//! - `renderer`: brings all of it into the window. Runs on a thread of its own, so that moving or resizing the
//!   window does not hold up the video.

// Direct3D, Direct2D and Win32 can only be called through unsafe functions.
#![allow(unsafe_code)]

mod controls;
mod home;
mod pen;
mod renderer;
mod window;

pub use controls::Controls;
pub use home::{Frame, Language, Network, Problem, Status};
pub use renderer::{Renderer, Target};
pub use window::{
    Options, Remote, Window, WindowError, WindowEvent, already_running, attach_console, show_error,
    system_language,
};
