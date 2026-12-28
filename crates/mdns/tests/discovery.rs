//! Advertises on the real network and finds the receiver again with a separate
//! mDNS client. Ignored by default because it needs a working network adapter:
//!
//! ```text
//! cargo test -p dimenshare-mdns --test discovery -- --ignored
//! ```

use std::time::{Duration, Instant};

use dimenshare_mdns::{
    AIRPLAY_SERVICE, Advertiser, DeviceId, Interfaces, RAOP_SERVICE, ReceiverInfo, airplay_txt,
    raop_txt,
};
use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent};
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(15);

/// Returns the first event that `pick` accepts.
fn wait_for<T>(events: &Receiver<ServiceEvent>, pick: impl Fn(ServiceEvent) -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_deadline(deadline)
            .expect("timed out waiting for an mDNS event");
        if let Some(found) = pick(event) {
            return found;
        }
    }
}

#[tokio::test]
#[ignore = "needs a network adapter with multicast"]
async fn receiver_appears_and_disappears() {
    let info = ReceiverInfo {
        name: "Dimenshare self-test".to_owned(),
        port: 47000,
        device_id: DeviceId::new([0x02, 0xD1, 0x3E, 0x50, 0x7E, 0x57]),
        pairing_id: Uuid::new_v4(),
        public_key: [0x5A; 32],
    };
    let advertiser = Advertiser::start(&info, &Interfaces::All).unwrap();
    let names = advertiser.service_names().to_vec();

    let client = ServiceDaemon::new().unwrap();
    let expected = [
        (AIRPLAY_SERVICE, &names[0], airplay_txt(&info)),
        (RAOP_SERVICE, &names[1], raop_txt(&info)),
    ];

    let mut browsers = Vec::new();
    for (service_type, name, txt) in expected {
        let events = client.browse(service_type).unwrap();
        let found = wait_for(&events, |event| match event {
            ServiceEvent::ServiceResolved(s) if s.get_fullname() == name => Some(s),
            _ => None,
        });
        assert_eq!(found.get_port(), 47000);
        assert!(!found.get_addresses().is_empty());
        for (key, value) in txt {
            assert_eq!(found.get_property_val_str(key), Some(value.as_str()));
        }
        browsers.push((events, name));
    }

    // Goodbye packets must remove both entries promptly.
    advertiser.stop().await.unwrap();
    for (events, name) in browsers {
        wait_for(&events, |event| match event {
            ServiceEvent::ServiceRemoved(_, removed) if removed == *name => Some(()),
            _ => None,
        });
    }
}

/// A device whose questions do not reach the PC still learns everything it needs.
#[tokio::test]
#[ignore = "needs a network adapter with multicast"]
async fn announces_again_without_being_asked() {
    let info = ReceiverInfo {
        name: "Dimenshare quiet self-test".to_owned(),
        port: 47001,
        device_id: DeviceId::new([0x02, 0xD1, 0x3E, 0x50, 0x7E, 0x58]),
        pairing_id: Uuid::new_v4(),
        public_key: [0x5A; 32],
    };
    let advertiser = Advertiser::start(&info, &Interfaces::All).unwrap();
    // Let the first announcements pass before anybody listens.
    tokio::time::sleep(Duration::from_secs(4)).await;

    // This client only listens: it looks into its memory and never asks.
    let client = ServiceDaemon::new().unwrap();
    client.accept_unsolicited(true).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let find = |events: Receiver<ServiceEvent>| {
        let wait = Duration::from_millis(500);
        std::iter::from_fn(|| events.recv_timeout(wait).ok()).find_map(|event| match event {
            ServiceEvent::ServiceResolved(s) if s.get_port() == info.port => Some(s),
            _ => None,
        })
    };
    assert!(find(client.browse_cache(AIRPLAY_SERVICE).unwrap()).is_none());
    client.stop_browse(AIRPLAY_SERVICE).unwrap();

    advertiser.announce().unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let found = find(client.browse_cache(AIRPLAY_SERVICE).unwrap()).expect("not announced again");
    assert_eq!(found.get_fullname(), advertiser.service_names()[0]);
    assert!(!found.get_addresses().is_empty());
    advertiser.stop().await.unwrap();
}
