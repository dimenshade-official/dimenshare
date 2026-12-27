//! Legacy pairing: the `/pair-verify` exchange.
//!
//! Both sides make a temporary X25519 key pair, agree on a shared secret, and
//! prove who they are by signing both temporary public keys with their long-term
//! Ed25519 key.
//!
//! ```text
//! iPad     -> receiver   01 00 00 00 | X25519 key (32) | Ed25519 key (32)
//! receiver -> iPad       X25519 key (32) | encrypted signature (64)
//! iPad     -> receiver   00 00 00 00 | encrypted signature (64)
//! ```
//!
//! `/pair-setup`, which comes first, merely swaps Ed25519 public keys. There is
//! no PIN, so this does not control *who* may connect: anyone on the network can.

use ctr::cipher::StreamCipher;
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

use crate::Identity;
use crate::stream::{Aes128Ctr, aes_ctr, hash16};

/// Why pairing failed.
#[derive(Debug, thiserror::Error)]
pub enum PairingError {
    /// The message has the wrong length or contains an unusable key.
    #[error("malformed pairing message")]
    Malformed,
    /// The sender does not own the key it claims.
    #[error("the sender's signature is wrong")]
    BadSignature,
    /// Windows could not supply random numbers.
    #[error("no secure random numbers available: {0}")]
    Random(#[from] getrandom::Error),
}

/// A pairing that waits for the iPad's signature.
pub struct PairVerify {
    our_key: [u8; 32],
    their_key: [u8; 32],
    their_identity: VerifyingKey,
    shared_secret: [u8; 32],
    /// Runs on through both messages: our signature uses the first 64 bytes of
    /// key stream and the iPad's signature the next 64.
    cipher: Aes128Ctr,
}

impl PairVerify {
    /// Handles the first message (without its 4-byte prefix) and returns the
    /// 96-byte reply.
    pub fn start(identity: &Identity, message: &[u8]) -> Result<(Self, Vec<u8>), PairingError> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret)?;
        Self::start_with(identity, message, secret)
    }

    fn start_with(
        identity: &Identity,
        message: &[u8],
        secret: [u8; 32],
    ) -> Result<(Self, Vec<u8>), PairingError> {
        let (their_key, their_identity) = message
            .split_first_chunk::<32>()
            .ok_or(PairingError::Malformed)?;
        let their_identity = their_identity
            .try_into()
            .ok()
            .and_then(|bytes| VerifyingKey::from_bytes(bytes).ok())
            .ok_or(PairingError::Malformed)?;

        let our_key = x25519(secret, X25519_BASEPOINT_BYTES);
        let shared_secret = x25519(secret, *their_key);
        if shared_secret == [0; 32] {
            // Only a deliberately weak public key leads to this.
            return Err(PairingError::Malformed);
        }

        let mut cipher = aes_ctr(
            &hash16(&[b"Pair-Verify-AES-Key", &shared_secret]),
            &hash16(&[b"Pair-Verify-AES-IV", &shared_secret]),
        );
        let mut signature = identity
            .signing_key()
            .sign(&[our_key, *their_key].concat())
            .to_bytes();
        cipher.apply_keystream(&mut signature);

        let reply = [our_key.as_slice(), &signature].concat();
        let pairing = Self {
            our_key,
            their_key: *their_key,
            their_identity,
            shared_secret,
            cipher,
        };
        Ok((pairing, reply))
    }

    /// Handles the second message (without its 4-byte prefix) and returns the
    /// shared secret.
    pub fn finish(mut self, message: &[u8]) -> Result<[u8; 32], PairingError> {
        let mut signature: [u8; 64] = message.try_into().map_err(|_| PairingError::Malformed)?;
        self.cipher.apply_keystream(&mut signature);
        self.their_identity
            .verify_strict(
                &[self.their_key, self.our_key].concat(),
                &Signature::from_bytes(&signature),
            )
            .map_err(|_| PairingError::BadSignature)?;
        Ok(self.shared_secret)
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey;

    use super::*;

    fn identity() -> Identity {
        let folder = tempfile::tempdir().unwrap();
        Identity::load_or_create(&folder.path().join("identity.toml")).unwrap()
    }

    /// Plays the iPad's part. Returns both sides' result.
    fn pair(tamper: bool) -> (Result<[u8; 32], PairingError>, [u8; 32]) {
        let identity = identity();
        let ipad = SigningKey::from_bytes(&[7; 32]);
        let secret = [9; 32];
        let ipad_key = x25519(secret, X25519_BASEPOINT_BYTES);

        let hello = [ipad_key, ipad.verifying_key().to_bytes()].concat();
        let (pairing, reply) = PairVerify::start(&identity, &hello).unwrap();

        let receiver_key: [u8; 32] = reply[..32].try_into().unwrap();
        let shared = x25519(secret, receiver_key);
        let mut cipher = aes_ctr(
            &hash16(&[b"Pair-Verify-AES-Key", &shared]),
            &hash16(&[b"Pair-Verify-AES-IV", &shared]),
        );
        let mut proof: [u8; 64] = reply[32..].try_into().unwrap();
        cipher.apply_keystream(&mut proof);
        VerifyingKey::from_bytes(&identity.public_key())
            .unwrap()
            .verify_strict(
                &[receiver_key, ipad_key].concat(),
                &Signature::from_bytes(&proof),
            )
            .expect("the receiver must prove its identity");

        let mut answer = ipad.sign(&[ipad_key, receiver_key].concat()).to_bytes();
        cipher.apply_keystream(&mut answer);
        answer[5] ^= u8::from(tamper);
        (pairing.finish(&answer), shared)
    }

    #[test]
    fn both_sides_agree_on_the_secret() {
        let (receiver, ipad) = pair(false);
        assert_eq!(receiver.unwrap(), ipad);
    }

    #[test]
    fn a_wrong_signature_is_rejected() {
        assert!(matches!(pair(true).0, Err(PairingError::BadSignature)));
    }

    #[test]
    fn malformed_messages_are_rejected() {
        let identity = identity();
        let good_identity = SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes();
        let weak_key = [[0; 32], good_identity].concat();
        for message in [&[][..], &[1; 63], &[1; 65], &weak_key] {
            assert!(PairVerify::start(&identity, message).is_err());
        }
    }
}
