//! Keys of the media streams, and decryption of video and sound.

use aes::{Aes128, Block};
use cbc::cipher::BlockModeDecrypt;
use ctr::cipher::{KeyIvInit, StreamCipher};
use sha2::{Digest, Sha512};

pub(crate) type Aes128Ctr = ctr::Ctr128BE<Aes128>;

pub(crate) fn aes_ctr(key: &[u8; 16], iv: &[u8; 16]) -> Aes128Ctr {
    Aes128Ctr::new(key.into(), iv.into())
}

/// AirPlay's way to derive keys: the first 16 bytes of a SHA-512 hash.
pub(crate) fn hash16(parts: &[&[u8]]) -> [u8; 16] {
    let mut hash = Sha512::new();
    for part in parts {
        hash.update(part);
    }
    let hash: [u8; 64] = hash.finalize().into();
    let mut key = [0; 16];
    key.copy_from_slice(&hash[..16]);
    key
}

/// The key of one mirroring session. Each stream derives its own key from it.
pub struct SessionKey([u8; 16]);

impl SessionKey {
    /// Combines the key that FairPlay unwrapped with the secret from pairing.
    pub fn derive(fairplay_key: &[u8; 16], shared_secret: &[u8; 32]) -> Self {
        Self(hash16(&[fairplay_key, shared_secret]))
    }

    /// The cipher of the video stream with this `streamConnectionID`.
    pub fn video_cipher(&self, stream_id: u64) -> VideoCipher {
        let derive = |label: &str| hash16(&[format!("{label}{stream_id}").as_bytes(), &self.0]);
        VideoCipher(aes_ctr(
            &derive("AirPlayStreamKey"),
            &derive("AirPlayStreamIV"),
        ))
    }

    /// The cipher of the sound. `iv` comes from the iPad, as `eiv`.
    pub fn sound_cipher(&self, iv: [u8; 16]) -> SoundCipher {
        SoundCipher { key: self.0, iv }
    }
}

/// Decrypts the video stream (AES-128 in counter mode).
///
/// The key stream runs on from one packet to the next, even in the middle of a
/// 16-byte block. So every video packet has to be decrypted, in order.
pub struct VideoCipher(Aes128Ctr);

impl VideoCipher {
    /// Decrypts one packet's payload in place.
    pub fn decrypt(&mut self, payload: &mut [u8]) {
        self.0.apply_keystream(payload);
    }
}

/// Decrypts sound (AES-128 in CBC mode).
///
/// Every packet starts afresh, so it does not matter if some are lost.
pub struct SoundCipher {
    key: [u8; 16],
    iv: [u8; 16],
}

impl SoundCipher {
    /// Decrypts one packet's payload in place. What does not fill a 16-byte block at the
    /// end is not encrypted.
    pub fn decrypt(&self, payload: &mut [u8]) {
        let (blocks, _plain) = Block::slice_as_chunks_mut(payload);
        cbc::Decryptor::<Aes128>::new(&self.key.into(), &self.iv.into()).decrypt_blocks(blocks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionKey {
        let fairplay_key = std::array::from_fn(|i| i as u8);
        let shared_secret = std::array::from_fn(|i| 32 + i as u8);
        SessionKey::derive(&fairplay_key, &shared_secret)
    }

    /// Expected values were computed separately, with Python's hashlib and .NET's
    /// AES, so this does not merely compare the code with itself.
    #[test]
    fn matches_independently_computed_values() {
        let session = session();
        assert_eq!(hex::encode(session.0), "845e82df15aa7c75fa1964c1557f80a8");

        let mut zeros = [0; 32];
        session
            .video_cipher(1_234_567_890_123_456_789)
            .decrypt(&mut zeros);
        assert_eq!(
            hex::encode(zeros),
            "b8e32dc288d646474f622e3918c3a1f3f6ebe0bb74c75ab693f2cc4e6ca9ae4c"
        );
    }

    /// The expected values come from Python's hashlib and .NET's AES.
    #[test]
    fn sound_is_decrypted_except_for_the_last_partial_block() {
        let cipher = session().sound_cipher(std::array::from_fn(|i| 0xA0 + i as u8));
        let plain: Vec<u8> = (0..37).collect();
        let encrypted =
            "44732309a3799c43cfade3a9fed3675f74ae154ce1388039a43aced9965cbcf42021222324";
        // Twice, because no packet may depend on the one before.
        for _ in 0..2 {
            let mut payload = hex::decode(encrypted).unwrap();
            cipher.decrypt(&mut payload);
            assert_eq!(payload, plain);
        }

        let mut short = *b"no block";
        cipher.decrypt(&mut short);
        assert_eq!(&short, b"no block");
    }

    #[test]
    fn key_stream_continues_across_packets_of_any_size() {
        let mut whole = [0; 100];
        session().video_cipher(1).decrypt(&mut whole);

        let mut pieces = [0; 100];
        let mut cipher = session().video_cipher(1);
        let mut rest = pieces.as_mut_slice();
        for size in [1, 16, 5, 0, 33, 45] {
            let (piece, tail) = rest.split_at_mut(size);
            cipher.decrypt(piece);
            rest = tail;
        }
        assert!(rest.is_empty());
        assert_eq!(pieces, whole);
    }
}
