//! Builds the TXT records of the two services.
//!
//! A TXT record is a list of `key=value` strings attached to a service. iOS
//! reads them during discovery, before opening any connection, so a wrong value
//! here shows up as "the receiver is missing from the list".
//!
//! Apple publishes no documentation for these keys. Where the community has not
//! worked out what a key means, the comment says so.

use crate::{DeviceId, Features, ReceiverInfo, StatusFlags};

/// Device model to report: a third-generation Apple TV.
///
/// That model predates AirPlay 2, so iOS uses the older protocol with it.
/// Claiming a newer model makes iOS expect HomeKit pairing.
pub const MODEL: &str = "AppleTV3,2";

/// AirPlay protocol version to report. It has to fit [`MODEL`].
pub const SOURCE_VERSION: &str = "220.68";

/// The `key=value` pairs of one TXT record.
pub type TxtRecord = Vec<(&'static str, String)>;

/// TXT record for `_airplay._tcp`: video, photos and **screen mirroring**.
/// This is the record that puts the receiver in the Screen Mirroring list.
pub fn airplay_txt(info: &ReceiverInfo) -> TxtRecord {
    vec![
        // Unique ID in MAC address form. iOS uses it to recognise the receiver
        // and to match this service with its RAOP twin, so both must agree.
        ("deviceid", info.device_id.to_string()),
        // Capability mask, low word first. See `Features`.
        ("features", Features::MIRRORING.to_string()),
        // Current state. 0x4 = idle, no PIN. See `StatusFlags`.
        ("flags", StatusFlags::READY.to_string()),
        // Device model.
        ("model", MODEL.to_owned()),
        // Whether a password is needed.
        ("pw", "false".to_owned()),
        // The receiver's Ed25519 public key as 64 hex digits. `/pair-verify`
        // proves that the receiver holds the matching private key.
        ("pk", hex_string(&info.public_key)),
        // Pairing identity: a UUID that stays the same across restarts.
        ("pi", info.pairing_id.to_string()),
        // AirPlay protocol version.
        ("srcvers", SOURCE_VERSION.to_owned()),
        // Nicknamed "vodka version". Meaning unknown; working receivers send 2.
        ("vv", "2".to_owned()),
    ]
}

/// TXT record for `_raop._tcp` (Remote Audio Output Protocol, once "AirTunes"):
/// the audio half. Mirroring sends sound separately from the picture, so a
/// mirroring receiver advertises both services.
pub fn raop_txt(info: &ReceiverInfo) -> TxtRecord {
    vec![
        // Version of this record's format. RFC 6763 wants it first.
        ("txtvers", "1".to_owned()),
        // Audio channels: stereo.
        ("ch", "2".to_owned()),
        // Codecs: 0 = PCM, 1 = ALAC, 2 = AAC, 3 = AAC-ELD (used by mirroring).
        ("cn", "0,1,2,3".to_owned()),
        // Encryption: 0 = none, 3 = FairPlay, 5 = FairPlay SAP v2.5.
        // 1 (RSA) is left out because it needs Apple's private key.
        ("et", "0,3,5".to_owned()),
        // Metadata accepted: 0 = text, 1 = artwork, 2 = progress.
        ("md", "0,1,2".to_owned()),
        // Audio sample rate in Hz, then sample size in bits.
        ("sr", "44100".to_owned()),
        ("ss", "16".to_owned()),
        // Transport for the audio packets.
        ("tp", "UDP".to_owned()),
        // Whether a password is needed.
        ("pw", "false".to_owned()),
        // The next five repeat the AirPlay record under older, shorter names:
        // features, flags, model, srcvers and pk. Keep them in step.
        ("ft", Features::MIRRORING.to_string()),
        ("sf", StatusFlags::READY.to_string()),
        ("am", MODEL.to_owned()),
        ("vs", SOURCE_VERSION.to_owned()),
        ("pk", hex_string(&info.public_key)),
        // Undocumented. These are the values working receivers send.
        ("da", "true".to_owned()),
        ("sv", "false".to_owned()),
        ("vn", "65537".to_owned()),
        ("vv", "2".to_owned()),
        ("rhd", "5.6.0.0".to_owned()),
    ]
}

/// RAOP instance name: `<device id without colons>@<display name>`.
///
/// iOS shows only the part after the `@`.
pub fn raop_instance_name(device_id: DeviceId, name: &str) -> String {
    format!("{}@{name}", device_id.to_compact_string())
}

/// The record in DNS wire format: each entry follows its length in one byte.
/// iOS also asks for it in this form over the control connection.
pub fn encode_txt(record: &TxtRecord) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (key, value) in record {
        let entry = format!("{key}={value}");
        debug_assert!(entry.len() <= 255, "{key} is too long");
        bytes.push(entry.len() as u8);
        bytes.extend(entry.as_bytes());
    }
    bytes
}

fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use uuid::Uuid;

    use super::*;

    fn info() -> ReceiverInfo {
        ReceiverInfo {
            name: "Dimenshare".to_owned(),
            port: 7000,
            device_id: DeviceId::new([0x02, 0x00, 0x5E, 0x0A, 0xBC, 0xFF]),
            pairing_id: Uuid::from_u128(0x2e38_8006_13ba_4041_9a67_25dd_4a43_d536),
            public_key: [0xA7; 32],
        }
    }

    fn get<'a>(record: &'a TxtRecord, key: &str) -> &'a str {
        let (_, value) = record
            .iter()
            .find(|(k, _)| *k == key)
            .unwrap_or_else(|| panic!("missing TXT key {key}"));
        value
    }

    #[test]
    fn airplay_record_has_the_values_ios_checks() {
        let txt = airplay_txt(&info());
        assert_eq!(get(&txt, "deviceid"), "02:00:5E:0A:BC:FF");
        assert_eq!(get(&txt, "features"), "0x5A7FFEE6,0x0");
        assert_eq!(get(&txt, "flags"), "0x4");
        assert_eq!(get(&txt, "model"), "AppleTV3,2");
        assert_eq!(get(&txt, "srcvers"), "220.68");
        assert_eq!(get(&txt, "pi"), "2e388006-13ba-4041-9a67-25dd4a43d536");
        assert_eq!(get(&txt, "pk"), "a7".repeat(32));
    }

    #[test]
    fn both_records_agree_on_shared_values() {
        let (airplay, raop) = (airplay_txt(&info()), raop_txt(&info()));
        for (airplay_key, raop_key) in [
            ("features", "ft"),
            ("flags", "sf"),
            ("model", "am"),
            ("srcvers", "vs"),
            ("pk", "pk"),
            ("pw", "pw"),
            ("vv", "vv"),
        ] {
            assert_eq!(get(&airplay, airplay_key), get(&raop, raop_key));
        }
    }

    #[test]
    fn records_obey_dns_sd_limits() {
        for record in [airplay_txt(&info()), raop_txt(&info())] {
            let keys: HashSet<_> = record.iter().map(|(key, _)| key).collect();
            assert_eq!(keys.len(), record.len(), "duplicate TXT key");
            for (key, value) in &record {
                // One length byte per entry, and '=' takes one character.
                assert!(key.len() + 1 + value.len() <= 255, "{key} is too long");
            }
        }
    }

    #[test]
    fn wire_format_prefixes_each_entry_with_its_length() {
        let record = vec![("pw", "false".to_owned()), ("vv", "2".to_owned())];
        assert_eq!(encode_txt(&record), b"\x08pw=false\x04vv=2");
    }

    #[test]
    fn raop_name_is_device_id_at_display_name() {
        let name = raop_instance_name(info().device_id, "Dimenshare");
        assert_eq!(name, "02005E0ABCFF@Dimenshare");
    }
}
