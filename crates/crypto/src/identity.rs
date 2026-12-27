//! The receiver's long-term identity.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Why the identity could not be loaded or created.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// Reading or writing the file failed.
    #[error("cannot access the identity file {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// The file exists but is not a valid identity.
    #[error("the identity file {path} is damaged ({reason}); delete it to create a new identity")]
    Damaged {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// Windows could not supply random numbers.
    #[error("no secure random numbers available: {0}")]
    Random(#[from] getrandom::Error),
}

/// Who this receiver is, across restarts.
///
/// iOS remembers receivers by these values. If they changed on every start, the
/// iPad would treat Dimenshare as a new device each time.
pub struct Identity {
    device_id: [u8; 6],
    pairing_id: Uuid,
    signing_key: SigningKey,
}

/// The identity as stored on disk.
#[derive(Serialize, Deserialize)]
struct IdentityFile {
    device_id: String,
    pairing_id: Uuid,
    /// Ed25519 private key. Anyone who has it can impersonate this receiver.
    secret_key: String,
}

impl Identity {
    /// Loads the identity from `path`, creating the file on first use.
    ///
    /// A damaged file is reported and never overwritten.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|reason| IdentityError::Damaged {
                path: path.to_owned(),
                reason,
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let identity = Self::generate()?;
                identity.save(path).map_err(|source| IdentityError::Io {
                    path: path.to_owned(),
                    source,
                })?;
                Ok(identity)
            }
            Err(source) => Err(IdentityError::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// Unique ID in the form of a MAC address.
    pub fn device_id(&self) -> [u8; 6] {
        self.device_id
    }

    /// Pairing identity, published as `pi`.
    pub fn pairing_id(&self) -> Uuid {
        self.pairing_id
    }

    /// Ed25519 public key, published as `pk`.
    pub fn public_key(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    /// The private key. Never leaves this crate.
    pub(crate) fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    fn generate() -> Result<Self, IdentityError> {
        let mut device_id = [0; 6];
        getrandom::fill(&mut device_id)?;
        // Mark it as a locally administered (bit 1 set), unicast (bit 0 clear)
        // address. No manufacturer uses that range, so it cannot collide with a
        // real network card. A random ID also avoids publishing this computer's
        // MAC address and survives a change of network adapter.
        device_id[0] = (device_id[0] | 0b10) & !0b01;

        let mut secret = [0; 32];
        getrandom::fill(&mut secret)?;

        Ok(Self {
            device_id,
            pairing_id: Uuid::new_v4(),
            signing_key: SigningKey::from_bytes(&secret),
        })
    }

    fn parse(text: &str) -> Result<Self, String> {
        let file: IdentityFile = toml::from_str(text).map_err(|e| e.message().to_owned())?;
        let mut device_id = [0; 6];
        hex::decode_to_slice(&file.device_id, &mut device_id)
            .map_err(|e| format!("device_id: {e}"))?;
        let mut secret = [0; 32];
        hex::decode_to_slice(&file.secret_key, &mut secret)
            .map_err(|e| format!("secret_key: {e}"))?;
        Ok(Self {
            device_id,
            pairing_id: file.pairing_id,
            signing_key: SigningKey::from_bytes(&secret),
        })
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let file = IdentityFile {
            device_id: hex::encode(self.device_id),
            pairing_id: self.pairing_id,
            secret_key: hex::encode(self.signing_key.to_bytes()),
        };
        let text = toml::to_string(&file).map_err(std::io::Error::other)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        // `create_new` fails if another instance got here first, so an existing
        // identity is never replaced.
        let mut out = OpenOptions::new().write(true).create_new(true).open(path)?;
        out.write_all(b"# Dimenshare's identity. Keep this file private.\n")?;
        out.write_all(text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_survives_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new folder").join("identity.toml");

        let first = Identity::load_or_create(&path).unwrap();
        let second = Identity::load_or_create(&path).unwrap();

        assert_eq!(first.device_id(), second.device_id());
        assert_eq!(first.pairing_id(), second.pairing_id());
        assert_eq!(first.public_key(), second.public_key());
    }

    #[test]
    fn device_id_is_a_local_unicast_address() {
        for _ in 0..64 {
            let first_byte = Identity::generate().unwrap().device_id()[0];
            assert_eq!(first_byte & 0b11, 0b10);
        }
    }

    #[test]
    fn damaged_file_is_reported_and_kept() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("identity.toml");
        for text in ["", "device_id = 1", "not toml at all"] {
            fs::write(&path, text).unwrap();
            let result = Identity::load_or_create(&path);
            assert!(matches!(result, Err(IdentityError::Damaged { .. })));
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    /// RFC 8032, section 7.1, test 1. The key is printed there, so it is no secret.
    #[test]
    fn public_key_matches_the_ed25519_test_vector() {
        let identity = Identity::parse(
            r#"
            device_id = "02005e0abcff"
            pairing_id = "2e388006-13ba-4041-9a67-25dd4a43d536"
            secret_key = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60" # gitleaks:allow
            "#,
        )
        .unwrap();
        assert_eq!(
            hex::encode(identity.public_key()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
    }
}
