//! The boundary to FairPlay.
//!
//! iOS wraps the key of the mirrored stream with FairPlay, which Apple does not
//! document. Dimenshare contains **no implementation**: the known open-source
//! ones are reverse-engineered and GPL-3.0, so adding one is a licensing decision
//! for the whole project. Whatever is chosen plugs in here, and nothing else has
//! to change.

/// Why a FairPlay step failed.
#[derive(Debug, thiserror::Error)]
pub enum FairPlayError {
    /// This build has no FairPlay implementation.
    #[error("this build of Dimenshare has no FairPlay support, so it cannot receive the stream")]
    Unavailable,
    /// The implementation refused the message or key.
    #[error("FairPlay rejected the message")]
    Rejected,
}

/// One connection's FairPlay state.
pub trait FairPlay: Send {
    /// Answers a `/fp-setup` message. iOS sends two: 16 bytes, which gets a
    /// 142-byte answer, then 164 bytes, which gets a 32-byte answer.
    fn respond(&mut self, message: &[u8]) -> Result<Vec<u8>, FairPlayError>;

    /// Unwraps the 72-byte `ekey` from `SETUP` into an AES-128 key.
    fn unwrap_key(&mut self, wrapped: &[u8; 72]) -> Result<[u8; 16], FairPlayError>;
}

/// Stands in until an implementation is chosen. Every step fails.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFairPlay;

impl FairPlay for NoFairPlay {
    fn respond(&mut self, _message: &[u8]) -> Result<Vec<u8>, FairPlayError> {
        Err(FairPlayError::Unavailable)
    }

    fn unwrap_key(&mut self, _wrapped: &[u8; 72]) -> Result<[u8; 16], FairPlayError> {
        Err(FairPlayError::Unavailable)
    }
}
