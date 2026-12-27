//! What the user has chosen in the window, kept in a small file.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Everything is optional, so that files from other versions stay readable.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Receiver name.
    pub name: Option<String>,
    /// Language of the window, `th` or `en`.
    pub language: Option<String>,
}

impl Settings {
    /// Reads the file. If that fails, starts over: nothing in it is precious.
    pub fn load(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    tracing::warn!(%error, "cannot read the settings");
                }
                return Self::default();
            }
        };
        toml::from_str(&text).unwrap_or_else(|error| {
            tracing::warn!(%error, "ignoring damaged settings");
            Self::default()
        })
    }

    /// Writes the file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        fs::write(path, toml::to_string(self).map_err(io::Error::other)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survive_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.toml");
        assert_eq!(Settings::load(&path), Settings::default());

        let settings = Settings {
            name: Some("ทีวี \"ห้องนั่งเล่น\"".into()),
            language: Some("th".into()),
        };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);

        fs::write(&path, "name = [").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        // From a newer version.
        fs::write(&path, "name = \"A\"\nvolume = 3").unwrap();
        assert_eq!(Settings::load(&path).name.as_deref(), Some("A"));
    }
}
