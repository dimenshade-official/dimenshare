//! Lists the AirPlay receivers on this network, the way an iPad finds them.
//!
//! ```text
//! cargo run -p dimenshare-mdns --example browse
//! ```

use std::time::{Duration, Instant};

use dimenshare_mdns::{AIRPLAY_SERVICE, RAOP_SERVICE};
use mdns_sd::{ServiceDaemon, ServiceEvent};

const SEARCH_TIME: Duration = Duration::from_secs(5);

fn main() -> Result<(), mdns_sd::Error> {
    let client = ServiceDaemon::new()?;
    let searches = [
        client.browse(AIRPLAY_SERVICE)?,
        client.browse(RAOP_SERVICE)?,
    ];
    println!("Searching for {} seconds...", SEARCH_TIME.as_secs());

    let deadline = Instant::now() + SEARCH_TIME;
    for events in searches {
        // Both searches run at once. The second loop drains what has arrived.
        while let Ok(event) = events.recv_deadline(deadline.max(Instant::now())) {
            if let ServiceEvent::ServiceResolved(service) = event {
                println!("\n{}", service.get_fullname());
                println!("  host {}:{}", service.get_hostname(), service.get_port());
                for address in service.get_addresses() {
                    println!("  addr {address}");
                }
                for property in service.get_properties().iter() {
                    println!("  txt  {property}");
                }
            }
        }
    }
    Ok(())
}
