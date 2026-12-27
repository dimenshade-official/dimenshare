//! The two bit fields an AirPlay receiver advertises: what it *can do*
//! ([`Features`]) and what state it *is in* ([`StatusFlags`]).
//!
//! Apple does not document either. The meanings below come from the community
//! specification at <https://openairplay.github.io/airplay-spec/> and from what
//! the UxPlay receiver advertises. Bits whose purpose nobody has established
//! are named `UNKNOWN_n` instead of being given a guess for a name.

use std::fmt;

use bitflags::bitflags;

bitflags! {
    /// The 64-bit capability mask, sent as `features` (AirPlay) and `ft` (RAOP).
    ///
    /// iOS reads this before it connects. It decides whether the receiver
    /// belongs in the Screen Mirroring list, which pairing handshake to use and
    /// which codecs to send.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Features: u64 {
        /// Plays video from a URL ("AirPlay" button in video apps, not mirroring).
        const VIDEO = 1 << 0;
        /// Displays photos.
        const PHOTO = 1 << 1;
        /// Accepts FairPlay-protected video.
        const VIDEO_FAIRPLAY = 1 << 2;
        /// Lets the sender control the volume of URL video.
        const VIDEO_VOLUME_CONTROL = 1 << 3;
        /// Plays HTTP Live Streaming (HLS) URLs.
        const VIDEO_HTTP_LIVE_STREAMS = 1 << 4;
        /// Displays photo slideshows.
        const SLIDESHOW = 1 << 5;
        /// Purpose unknown; set by working receivers.
        const UNKNOWN_6 = 1 << 6;
        /// **Screen mirroring.** Without this bit the receiver is not offered in
        /// Control Center's Screen Mirroring list.
        const SCREEN = 1 << 7;
        /// Rotates the mirrored picture on the receiver.
        const SCREEN_ROTATE = 1 << 8;
        /// Receives audio.
        const AUDIO = 1 << 9;
        /// Purpose unknown; set by working receivers.
        const UNKNOWN_10 = 1 << 10;
        /// Handles redundant audio packets, used to hide packet loss.
        const AUDIO_REDUNDANT = 1 << 11;
        /// Supports FairPlay SAP v2.5 with AES-GCM.
        const FAIRPLAY_SAP_V2_5 = 1 << 12;
        /// Preloads photos.
        const PHOTO_CACHING = 1 << 13;
        /// Authentication type 4: FairPlay (the `/fp-setup` handshake).
        const AUTH_FAIRPLAY = 1 << 14;
        /// Accepts "now playing" artwork.
        const METADATA_ARTWORK = 1 << 15;
        /// Accepts "now playing" progress.
        const METADATA_PROGRESS = 1 << 16;
        /// Accepts "now playing" text.
        const METADATA_TEXT = 1 << 17;
        /// Audio format group 1.
        const AUDIO_FORMAT_1 = 1 << 18;
        /// Audio format group 2.
        const AUDIO_FORMAT_2 = 1 << 19;
        /// Audio format group 3.
        const AUDIO_FORMAT_3 = 1 << 20;
        /// Audio format group 4.
        const AUDIO_FORMAT_4 = 1 << 21;
        /// Labelled FairPlay authentication by UxPlay, unnamed in the community
        /// specification.
        const UNKNOWN_22 = 1 << 22;
        /// Authentication type 1: RSA. Needs an Apple private key, so leave off.
        const AUTH_RSA = 1 << 23;
        /// Purpose unknown; set by working receivers.
        const UNKNOWN_25 = 1 << 25;
        /// Has "unified advertiser info".
        const UNIFIED_ADVERTISER_INFO = 1 << 26;
        /// **Legacy pairing.** The sender uses the older `/pair-setup` and
        /// `/pair-verify` exchange (Ed25519 and X25519) and not HomeKit pairing.
        const LEGACY_PAIRING = 1 << 27;
        /// Purpose unknown; set by working receivers.
        const UNKNOWN_28 = 1 << 28;
        /// RAOP audio is served on the same port as AirPlay.
        const RAOP = 1 << 30;

        // --- Second 32-bit word: AirPlay 2 territory. ---

        /// Buffered audio, needed for AirPlay 2 multi-room.
        const BUFFERED_AUDIO = 1 << 40;
        /// PTP clock synchronisation, needed for AirPlay 2 multi-room.
        const PTP = 1 << 41;
        /// Mirroring may use codecs other than H.264. If set, the sender can
        /// choose H.265, so leave it off until the decoder supports that.
        const SCREEN_MULTI_CODEC = 1 << 42;
        /// HomeKit pairing and access control.
        const HOMEKIT_PAIRING = 1 << 46;
        /// Transient (PIN-less) HomeKit pairing.
        const TRANSIENT_PAIRING = 1 << 48;
    }
}

impl Features {
    /// The profile Dimenshare advertises: `0x5A7FFEE6,0x0`.
    ///
    /// This is the same mask UxPlay uses, because it is known to work with
    /// current iOS versions. It describes an older Apple TV, which keeps iOS on
    /// the simpler protocol: legacy pairing, FairPlay, H.264 and AAC-ELD. It
    /// deliberately claims a few things Dimenshare will not implement soon, such
    /// as photos, since iOS expects this combination from that Apple TV model.
    pub const MIRRORING: Self = Self::PHOTO
        .union(Self::VIDEO_FAIRPLAY)
        .union(Self::SLIDESHOW)
        .union(Self::UNKNOWN_6)
        .union(Self::SCREEN)
        .union(Self::AUDIO)
        .union(Self::UNKNOWN_10)
        .union(Self::AUDIO_REDUNDANT)
        .union(Self::FAIRPLAY_SAP_V2_5)
        .union(Self::PHOTO_CACHING)
        .union(Self::AUTH_FAIRPLAY)
        .union(Self::METADATA_ARTWORK)
        .union(Self::METADATA_PROGRESS)
        .union(Self::METADATA_TEXT)
        .union(Self::AUDIO_FORMAT_1)
        .union(Self::AUDIO_FORMAT_2)
        .union(Self::AUDIO_FORMAT_3)
        .union(Self::AUDIO_FORMAT_4)
        .union(Self::UNKNOWN_22)
        .union(Self::UNKNOWN_25)
        .union(Self::LEGACY_PAIRING)
        .union(Self::UNKNOWN_28)
        .union(Self::RAOP);
}

/// Formats the mask as TXT records carry it: two 32-bit hex words, **low word
/// first**, for example `0x5A7FFEE6,0x0`.
impl fmt::Display for Features {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let low = self.bits() & 0xFFFF_FFFF;
        let high = self.bits() >> 32;
        write!(f, "0x{low:X},0x{high:X}")
    }
}

bitflags! {
    /// The receiver's current state, sent as `flags` (AirPlay) and `sf` (RAOP).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct StatusFlags: u32 {
        /// A problem has been detected.
        const PROBLEM_DETECTED = 1 << 0;
        /// The device has not been set up yet.
        const NOT_CONFIGURED = 1 << 1;
        /// An audio output is attached. Every ordinary receiver sets this.
        const AUDIO_CABLE_ATTACHED = 1 << 2;
        /// The sender must ask the user for the PIN shown on the receiver.
        const PIN_REQUIRED = 1 << 3;
        /// The sender must ask the user for a password.
        const PASSWORD_REQUIRED = 1 << 7;
        /// A PIN is needed once; the pairing is remembered afterwards.
        const ONE_TIME_PAIRING_REQUIRED = 1 << 9;
        /// Someone is already streaming to this receiver.
        const SESSION_ACTIVE = 1 << 17;
    }
}

impl StatusFlags {
    /// Idle, with no PIN or password: `0x4`.
    pub const READY: Self = Self::AUDIO_CABLE_ATTACHED;
}

/// Formats the flags as TXT records carry them, for example `0x4`.
impl fmt::Display for StatusFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:X}", self.bits())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirroring_profile_matches_the_known_good_mask() {
        assert_eq!(Features::MIRRORING.bits(), 0x5A7F_FEE6);
        assert_eq!(Features::MIRRORING.to_string(), "0x5A7FFEE6,0x0");
    }

    #[test]
    fn high_bits_go_in_the_second_word() {
        let features = Features::SCREEN | Features::SCREEN_MULTI_CODEC;
        assert_eq!(features.to_string(), "0x80,0x400");
    }

    #[test]
    fn ready_status_is_0x4() {
        assert_eq!(StatusFlags::READY.to_string(), "0x4");
    }
}
