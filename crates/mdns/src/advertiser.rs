//! Runs the mDNS responder that answers "who offers AirPlay here?".

use std::net::IpAddr;

use mdns_sd::{DaemonEvent, IfKind, Receiver, ServiceDaemon, ServiceInfo};

use crate::{
    AIRPLAY_SERVICE, RAOP_SERVICE, ReceiverInfo, TxtRecord, airplay_txt, raop_instance_name,
    raop_txt,
};

/// Longest display name, in bytes of UTF-8.
///
/// A DNS label holds 63 bytes, and the RAOP instance name puts the 12-digit
/// device ID and an `@` in front of the display name.
pub const MAX_NAME_BYTES: usize = 63 - 13;

/// How long, in seconds, devices may remember the address and the port: as long as the name.
///
/// The usual value is 2 minutes. After that a device has to ask again, and some Wi-Fi
/// networks do not pass its question on to the PC. The iPad then still lists the name, but
/// says "Unable to connect". A new address replaces the old one as soon as it is announced.
const ADDRESS_TTL: u32 = 75 * 60;

/// Why advertising failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The display name is empty or does not fit in a DNS label.
    #[error(
        "the receiver name must be 1 to {MAX_NAME_BYTES} bytes of UTF-8, but \"{name}\" is {} bytes",
        name.len()
    )]
    InvalidName {
        /// The rejected name.
        name: String,
    },
    /// The mDNS responder reported a problem.
    #[error("mDNS responder: {0}")]
    Responder(#[from] mdns_sd::Error),
}

/// Which network adapters to advertise on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Interfaces {
    /// Every adapter that is up, including ones that appear later.
    #[default]
    All,
    /// One adapter, by name (`Wi-Fi`) or by its IPv4 address. Useful when VPN,
    /// Hyper-V or WSL adapters get in the way.
    Only(String),
}

/// Something that happened after [`Advertiser::start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A service was announced, so senders on that adapter can see it.
    Announced {
        /// Full service name, such as `Dimenshare._airplay._tcp.local.`.
        service: String,
        /// The adapter's name, such as `Wi-Fi`, or its address.
        interface: String,
    },
    /// Another device already uses the name, so a number was added to ours.
    Renamed {
        /// The name that was asked for.
        from: String,
        /// The name now in use.
        to: String,
    },
    /// The responder reported a problem but keeps running.
    Warning(String),
}

/// Advertises the receiver until [`stop`](Self::stop) is called.
pub struct Advertiser {
    daemon: ServiceDaemon,
    events: Receiver<DaemonEvent>,
    services: [ServiceInfo; 2],
    service_names: Vec<String>,
}

impl Advertiser {
    /// Starts advertising. Returns at once: the responder first spends up to a
    /// second checking that the names are free, then emits [`Event::Announced`].
    pub fn start(info: &ReceiverInfo, interfaces: &Interfaces) -> Result<Self, Error> {
        if info.name.is_empty() || info.name.len() > MAX_NAME_BYTES {
            return Err(Error::InvalidName {
                name: info.name.clone(),
            });
        }

        let services = [
            service(info, AIRPLAY_SERVICE, &info.name, &airplay_txt(info))?,
            service(
                info,
                RAOP_SERVICE,
                &raop_instance_name(info.device_id, &info.name),
                &raop_txt(info),
            )?,
        ];

        // The responder runs on its own thread and shares UDP port 5353 with
        // Windows' built-in mDNS client and with browsers.
        let daemon = ServiceDaemon::new()?;
        let events = daemon.monitor()?;
        select_interfaces(&daemon, interfaces)?;

        let mut service_names = Vec::with_capacity(services.len());
        for service in services.clone() {
            service_names.push(service.get_fullname().to_owned());
            daemon.register(service)?;
        }

        Ok(Self {
            daemon,
            events,
            services,
            service_names,
        })
    }

    /// Full names of the advertised services, AirPlay first.
    pub fn service_names(&self) -> &[String] {
        &self.service_names
    }

    /// Tells the network about the receiver once more, without being asked.
    ///
    /// Call this regularly: on some Wi-Fi networks the questions of an iPad never reach the
    /// PC, so what it hears this way is all it knows. Emits [`Event::Announced`] again.
    pub fn announce(&self) -> Result<(), Error> {
        for service in &self.services {
            self.daemon.register(service.clone())?;
        }
        Ok(())
    }

    /// Waits for the next event. Returns `None` if the responder has died.
    ///
    /// Dropping the returned future loses no events, so this is safe to use in
    /// `tokio::select!`.
    pub async fn next_event(&self) -> Option<Event> {
        loop {
            let event = match self.events.recv_async().await.ok()? {
                // Lists addresses, not an adapter. One event for each adapter follows.
                DaemonEvent::Announce(_, place) if place.starts_with('[') => continue,
                DaemonEvent::Announce(service, place) => Event::Announced {
                    service,
                    // The responder reports "<host name>:<adapter>".
                    interface: place.rsplit(':').next().unwrap_or_default().to_owned(),
                },
                DaemonEvent::NameChange(change) => Event::Renamed {
                    from: change.original,
                    to: change.new_name,
                },
                DaemonEvent::Error(error) => Event::Warning(error.to_string()),
                other => {
                    tracing::debug!(event = ?other, "mDNS responder");
                    continue;
                }
            };
            return Some(event);
        }
    }

    /// Withdraws both services and stops the responder.
    ///
    /// This sends "goodbye" packets, which make the receiver vanish from the
    /// iPad's list at once. Without them the entry lingers until its records
    /// expire, which can take over an hour.
    pub async fn stop(self) -> Result<(), Error> {
        for name in &self.service_names {
            let done = self.daemon.unregister(name)?;
            // An error here only means that the responder is already gone.
            let _ = done.recv_async().await;
        }
        let done = self.daemon.shutdown()?;
        let _ = done.recv_async().await;
        Ok(())
    }
}

/// Describes one service: its PTR, SRV, TXT and A records.
fn service(
    info: &ReceiverInfo,
    service_type: &str,
    instance_name: &str,
    txt: &TxtRecord,
) -> Result<ServiceInfo, Error> {
    // The host name the SRV record points to. It is our own and not the
    // computer's name, because Windows already answers for `<computer>.local`
    // and two responders claiming one name would conflict.
    let host_name = format!("dimenshare-{}.local.", info.device_id.to_compact_string());

    // No fixed address: the responder fills in each adapter's own address and
    // follows changes, such as a new DHCP lease or a different Wi-Fi network.
    let mut service = ServiceInfo::new(
        service_type,
        instance_name,
        &host_name,
        (),
        info.port,
        txt.as_slice(),
    )?
    .enable_addr_auto();
    service.set_host_ttl(ADDRESS_TTL)?;
    Ok(service)
}

fn select_interfaces(daemon: &ServiceDaemon, interfaces: &Interfaces) -> Result<(), Error> {
    if let Interfaces::Only(adapter) = interfaces {
        daemon.disable_interface(IfKind::All)?;
        daemon.enable_interface(match adapter.parse::<IpAddr>() {
            Ok(address) => IfKind::Addr(address),
            Err(_) => IfKind::Name(adapter.clone()),
        })?;
    }
    // Later rules win, so these exclusions apply in both cases.
    // Loopback: an iPad cannot reach 127.0.0.1.
    // IPv6: the control server listens on IPv4 only for now, so an AAAA record
    // would send the iPad to an address where nothing answers.
    daemon.disable_interface(vec![IfKind::LoopbackV4, IfKind::LoopbackV6, IfKind::IPv6])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::DeviceId;

    fn info(name: &str) -> ReceiverInfo {
        ReceiverInfo {
            name: name.to_owned(),
            port: 7000,
            device_id: DeviceId::new([0x02, 0x00, 0x5E, 0x0A, 0xBC, 0xFF]),
            pairing_id: Uuid::nil(),
            public_key: [0; 32],
        }
    }

    #[test]
    fn rejects_names_that_do_not_fit_in_a_dns_label() {
        for name in [
            String::new(),
            "x".repeat(MAX_NAME_BYTES + 1),
            "ก".repeat(17),
        ] {
            let result = Advertiser::start(&info(&name), &Interfaces::All);
            assert!(matches!(result, Err(Error::InvalidName { .. })), "{name}");
        }
    }

    #[test]
    fn service_carries_the_txt_record_in_order() {
        let info = info("Dimenshare");
        let txt = raop_txt(&info);
        let service = service(&info, RAOP_SERVICE, "X@Dimenshare", &txt).unwrap();

        let sent: Vec<_> = service
            .get_properties()
            .iter()
            .map(|p| (p.key().to_owned(), p.val_str().to_owned()))
            .collect();
        let wanted: Vec<_> = txt.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        assert_eq!(sent, wanted);
        assert_eq!(service.get_fullname(), "X@Dimenshare._raop._tcp.local.");
        assert_eq!(service.get_hostname(), "dimenshare-02005E0ABCFF.local.");
        assert_eq!(service.get_port(), 7000);
        assert_eq!(service.get_host_ttl(), service.get_other_ttl());
    }
}
