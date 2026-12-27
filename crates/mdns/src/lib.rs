//! Makes the receiver discoverable: advertises `_airplay._tcp.local.` and
//! `_raop._tcp.local.` over mDNS / DNS-SD (what Apple calls Bonjour).
//!
//! ```no_run
//! # async fn demo(info: dimenshare_mdns::ReceiverInfo) -> Result<(), dimenshare_mdns::Error> {
//! use dimenshare_mdns::{Advertiser, Interfaces};
//!
//! let advertiser = Advertiser::start(&info, &Interfaces::All)?;
//! // ... the receiver is now in the iPad's Screen Mirroring list ...
//! advertiser.stop().await?;
//! # Ok(())
//! # }
//! ```

mod advertiser;
mod features;
mod txt;

use std::fmt;
use std::net::Ipv4Addr;

use uuid::Uuid;

pub use advertiser::{Advertiser, Error, Event, Interfaces, MAX_NAME_BYTES};
pub use features::{Features, StatusFlags};
pub use txt::{
    MODEL, SOURCE_VERSION, TxtRecord, airplay_txt, encode_txt, raop_instance_name, raop_txt,
};

/// Service type of the video, photo and mirroring half of AirPlay.
pub const AIRPLAY_SERVICE: &str = "_airplay._tcp.local.";

/// Service type of the audio half of AirPlay.
pub const RAOP_SERVICE: &str = "_raop._tcp.local.";

/// This PC's IPv4 address on an adapter, and how many bits at its start are the same for
/// every device on that network. If there is no such adapter, takes the first one that is
/// connected.
pub fn network_address(adapter: &str) -> Option<(Ipv4Addr, u8)> {
    let mut found = None;
    for interface in if_addrs::get_if_addrs().ok()? {
        let if_addrs::IfAddr::V4(address) = &interface.addr else {
            continue;
        };
        if address.ip.is_loopback() || address.ip.is_link_local() || !interface.is_oper_up() {
            continue;
        }
        let network = (address.ip, address.prefixlen);
        if interface.name == adapter {
            return Some(network);
        }
        found = found.or(Some(network));
    }
    found
}

/// Everything a sender learns about this receiver during discovery.
#[derive(Debug, Clone)]
pub struct ReceiverInfo {
    /// The name shown on the iPad. At most [`MAX_NAME_BYTES`] bytes of UTF-8.
    pub name: String,
    /// TCP port that answers both AirPlay and RAOP requests.
    pub port: u16,
    /// Unique ID of this receiver.
    pub device_id: DeviceId,
    /// Pairing identity, sent as `pi`.
    pub pairing_id: Uuid,
    /// Ed25519 public key, sent as `pk`.
    pub public_key: [u8; 32],
}

/// The receiver's unique ID, which has the form of a MAC address.
///
/// It must stay the same across restarts, because iOS remembers receivers by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceId([u8; 6]);

impl DeviceId {
    /// Wraps six raw bytes.
    pub const fn new(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }

    /// The form used in RAOP instance names: `02005E0ABCFF`.
    pub fn to_compact_string(self) -> String {
        self.0.iter().map(|byte| format!("{byte:02X}")).collect()
    }
}

/// The form used in the `deviceid` TXT value: `02:00:5E:0A:BC:FF`.
impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}
