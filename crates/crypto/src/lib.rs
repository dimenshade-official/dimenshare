//! Keys and handshakes. This crate does no networking.
//!
//! How the key of the video stream comes about:
//!
//! ```text
//! /pair-verify ------> shared secret --+
//!                                      +--> SessionKey --+--> VideoCipher
//! /fp-setup + ekey --> FairPlay key ---+                 |
//! SETUP -------------> streamConnectionID ---------------+
//! ```

mod fairplay;
mod identity;
mod pairing;
mod stream;

pub use fairplay::{FairPlay, FairPlayError};
pub use identity::{Identity, IdentityError};
pub use pairing::{PairVerify, PairingError};
pub use stream::{SessionKey, SoundCipher, VideoCipher};
