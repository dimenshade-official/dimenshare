//! FairPlay: how iOS hands over the key of the mirrored stream.
//!
//! ```text
//! iPad     -> receiver   /fp-setup, 16 bytes: which of 4 modes to use
//! receiver -> iPad       a fixed 142-byte answer for that mode
//! iPad     -> receiver   /fp-setup, 164 bytes: the key message
//! receiver -> iPad       a header and the message's last 20 bytes
//! iPad     -> receiver   SETUP with `ekey`: the stream key, wrapped
//! ```
//!
//! Apple does not document this. Unwrapping is done by `playfair`, C code that
//! others reverse-engineered. It is under the GPL-3.0, which is why all of
//! Dimenshare is; see `vendor/playfair/README.md`.

mod replies;

/// Version of the handshake that `playfair` understands.
const VERSION: u8 = 3;
const MODES: u8 = 4;

/// Start of the second answer.
const HEADER: [u8; 12] = *b"FPLY\x03\x01\x04\x00\x00\x00\x00\x14";

/// Why a FairPlay step failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FairPlayError {
    /// Not a FairPlay message, or one with impossible values.
    #[error("malformed FairPlay message")]
    Malformed,
    /// The device uses a version of the handshake that is not implemented.
    #[error("FairPlay version {0} is not supported")]
    Version(u8),
    /// The key came before the handshake.
    #[error("the stream key arrived before the FairPlay handshake")]
    NoHandshake,
}

/// One connection's FairPlay state.
#[derive(Default)]
pub struct FairPlay {
    key_message: Option<[u8; 164]>,
}

impl FairPlay {
    /// Answers one of the two `/fp-setup` messages.
    pub fn respond(&mut self, message: &[u8]) -> Result<Vec<u8>, FairPlayError> {
        if !message.starts_with(b"FPLY") || !matches!(message.len(), 16 | 164) {
            return Err(FairPlayError::Malformed);
        }
        if message[4] != VERSION {
            return Err(FairPlayError::Version(message[4]));
        }
        if let Ok(key_message) = <[u8; 164]>::try_from(message) {
            // The mode selects a table inside playfair, which does not check it.
            if key_message[12] >= MODES {
                return Err(FairPlayError::Malformed);
            }
            self.key_message = Some(key_message);
            Ok([&HEADER, &key_message[144..]].concat())
        } else {
            replies::REPLIES
                .get(usize::from(message[14]))
                .map(|reply| reply.to_vec())
                .ok_or(FairPlayError::Malformed)
        }
    }

    /// Unwraps the `ekey` from `SETUP` into an AES-128 key.
    pub fn unwrap_key(&self, wrapped: &[u8; 72]) -> Result<[u8; 16], FairPlayError> {
        let key_message = self.key_message.ok_or(FairPlayError::NoHandshake)?;
        Ok(playfair::decrypt(key_message, *wrapped))
    }
}

/// The only place that calls C.
#[allow(unsafe_code)]
mod playfair {
    unsafe extern "C" {
        fn playfair_decrypt(message3: *mut u8, cipher_text: *mut u8, key_out: *mut u8);
    }

    /// `message[12]`, the mode, must be below [`MODES`](super::MODES).
    pub fn decrypt(mut message: [u8; 164], mut wrapped: [u8; 72]) -> [u8; 16] {
        assert!(message[12] < super::MODES);
        let mut key = [0; 16];
        // SAFETY: playfair reads the first 144 bytes of the message and 72 bytes of
        // the wrapped key, and writes 16 bytes of key. It keeps no pointers and
        // changes no global data. The mode, checked above, is the only input that
        // it uses as an index without limiting it.
        unsafe {
            playfair_decrypt(message.as_mut_ptr(), wrapped.as_mut_ptr(), key.as_mut_ptr());
        }
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_message(mode: u8) -> [u8; 164] {
        let mut message = std::array::from_fn(|i| i as u8);
        message[..12].copy_from_slice(b"FPLY\x03\x01\x03\x00\x00\x00\x00\x98");
        message[12] = mode;
        message
    }

    #[test]
    fn answers_both_messages() {
        for mode in 0..MODES {
            let mut fairplay = FairPlay::default();
            let mut hello = *b"FPLY\x03\x01\x01\x00\x00\x00\x00\x04\x02\x00\x00\xBB";
            hello[14] = mode;
            let reply = fairplay.respond(&hello).unwrap();
            assert_eq!(reply.len(), 142);
            // The answer names the mode it is for.
            assert_eq!((&reply[..4], reply[13]), (&b"FPLY"[..], mode));

            let message = key_message(mode);
            let reply = fairplay.respond(&message).unwrap();
            assert_eq!(reply.len(), 32);
            assert_eq!(reply[12..], message[144..]);
        }
    }

    #[test]
    fn unwrapping_is_deterministic_and_uses_every_input() {
        let unwrap = |mode, wrapped| {
            let mut fairplay = FairPlay::default();
            fairplay.respond(&key_message(mode)).unwrap();
            fairplay.unwrap_key(&wrapped).unwrap()
        };
        let mut keys: Vec<_> = (0..MODES).map(|mode| unwrap(mode, [0x5A; 72])).collect();
        assert_eq!(keys[0], unwrap(0, [0x5A; 72]));
        keys.push(unwrap(0, [0x5B; 72]));
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 5, "each mode and key must give another result");
    }

    #[test]
    fn rejects_what_playfair_cannot_handle() {
        let mut fairplay = FairPlay::default();
        assert_eq!(
            fairplay.unwrap_key(&[0; 72]),
            Err(FairPlayError::NoHandshake)
        );
        assert_eq!(fairplay.respond(b"FPLY"), Err(FairPlayError::Malformed));
        assert_eq!(fairplay.respond(&[0; 164]), Err(FairPlayError::Malformed));
        assert_eq!(
            fairplay.respond(&key_message(4)),
            Err(FairPlayError::Malformed)
        );
        assert_eq!(
            fairplay.respond(b"FPLY\x03\x01\x01\x00\x00\x00\x00\x04\x02\x00\x04\xBB"),
            Err(FairPlayError::Malformed)
        );
        assert_eq!(
            fairplay.respond(b"FPLY\x02\x01\x01\x00\x00\x00\x00\x04\x02\x00\x00\xBB"),
            Err(FairPlayError::Version(2))
        );
    }
}
