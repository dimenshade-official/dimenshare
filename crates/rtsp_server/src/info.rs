//! The answer to `GET /info`: what this receiver is and what its screen is like.

use plist::{Dictionary, Value};

use crate::Profile;
use crate::session::dictionary;

/// Identifies the (only) screen. Any fixed UUID will do.
const DISPLAY_ID: &str = "5b0c5d0e-7f3c-4a52-9a64-0d1f6e0f7c11";

/// Bit mask of every audio format that working receivers offer.
const AUDIO_FORMATS: u64 = 0x03FF_FFFC;

pub(crate) fn describe(profile: &Profile) -> Dictionary {
    let audio_formats = [100_u64, 101].map(|kind| {
        Value::Dictionary(dictionary([
            ("type", kind.into()),
            ("audioInputFormats", AUDIO_FORMATS.into()),
            ("audioOutputFormats", AUDIO_FORMATS.into()),
        ]))
    });
    let audio_latencies = [100_u64, 101].map(|kind| {
        Value::Dictionary(dictionary([
            ("type", kind.into()),
            ("audioType", "default".into()),
            ("inputLatencyMicros", 0_u64.into()),
            ("outputLatencyMicros", false.into()),
        ]))
    });
    let (width, height) = profile.screen_size;
    let display = dictionary([
        ("uuid", DISPLAY_ID.into()),
        // iOS scales its picture to fit into this size before it encodes it.
        ("width", width.into()),
        ("height", height.into()),
        ("widthPixels", width.into()),
        ("heightPixels", height.into()),
        // Millimetres. 0 = unknown.
        ("widthPhysical", 0_u64.into()),
        ("heightPhysical", 0_u64.into()),
        ("rotation", false.into()),
        ("overscanned", false.into()),
        // Seconds per frame.
        ("refreshRate", (1.0 / f64::from(profile.max_fps)).into()),
        ("maxFPS", profile.max_fps.into()),
        // Undocumented. The value working receivers send.
        ("features", 14_u64.into()),
    ]);

    dictionary([
        ("deviceID", profile.device_id.as_str().into()),
        ("macAddress", profile.device_id.as_str().into()),
        ("name", profile.name.as_str().into()),
        ("model", profile.model.as_str().into()),
        ("sourceVersion", profile.source_version.as_str().into()),
        ("pi", profile.pairing_id.as_str().into()),
        ("pk", Value::Data(profile.public_key.to_vec())),
        ("features", profile.features.into()),
        // Idle, plus bit 6. The value working receivers send.
        ("statusFlags", 0x44_u64.into()),
        ("vv", 2_u64.into()),
        ("initialVolume", 0.0.into()),
        ("keepAliveLowPower", true.into()),
        ("keepAliveSendStatsAsBody", true.into()),
        ("audioFormats", Value::Array(audio_formats.into())),
        ("audioLatencies", Value::Array(audio_latencies.into())),
        ("displays", Value::Array(vec![display.into()])),
    ])
}
