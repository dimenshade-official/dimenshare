//! The network side: makes the receiver visible and answers devices.

use std::collections::HashSet;
use std::convert::Infallible;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dimenshare_crypto::Identity;
use dimenshare_mdns::{
    AIRPLAY_SERVICE, Advertiser, DeviceId, Event, Features, Interfaces, MODEL, ReceiverInfo,
    SOURCE_VERSION, airplay_txt, encode_txt, network_address, raop_txt,
};
use dimenshare_rtsp_server::{ControlServer, Outputs, Profile};
use dimenshare_ui::{Network, Problem, Remote, Status};
use tokio::sync::{Notify, watch};

/// How long to wait for the first announcement before telling the user.
const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(5);
/// How often to announce the receiver again. Somebody who opens the iPad's list waits at
/// most this long if the network does not pass on the iPad's questions.
const ANNOUNCE_AGAIN: Duration = Duration::from_secs(15);
/// Pause before trying again after a problem.
const RETRY: Duration = Duration::from_secs(2);

/// What stays the same while the program runs.
pub struct Config {
    /// File with the receiver's identity.
    pub identity: PathBuf,
    /// TCP port.
    pub port: u16,
    /// Where to advertise.
    pub interfaces: Interfaces,
    /// Ends mirroring when signalled.
    pub hang_up: Arc<Notify>,
}

/// Runs the receiver under the name in `names`. Starts again when the name changes or
/// something fails, and returns once the sender of `names` is dropped.
pub async fn run(
    config: Config,
    mut names: watch::Receiver<String>,
    outputs: Outputs,
    remote: Remote,
) {
    let mut last_problem = None;
    loop {
        let name = names.borrow_and_update().clone();
        let problem = match serve(&config, name, &mut names, &outputs, &remote).await {
            Ok(End::NewName) => {
                last_problem = None;
                remote.set_status(Status::Starting);
                continue;
            }
            Ok(End::Stop) => return,
            Err(problem) => Some(problem),
        };
        // Do not repeat the same message every few seconds.
        if problem != last_problem
            && let Some(problem) = &problem
        {
            tracing::error!(?problem, "the receiver does not work; trying again");
            remote.set_status(Status::Problem(problem.clone()));
        }
        last_problem = problem;
        tokio::select! {
            changed = names.changed() => if changed.is_err() { return },
            () = tokio::time::sleep(RETRY) => {}
        }
    }
}

enum End {
    NewName,
    Stop,
}

async fn serve(
    config: &Config,
    name: String,
    names: &mut watch::Receiver<String>,
    outputs: &Outputs,
    remote: &Remote,
) -> Result<End, Problem> {
    // Open the port first: advertising a port that belongs to another program would
    // send the iPad there.
    let server = ControlServer::bind(config.port)
        .await
        .map_err(|error| match error.kind() {
            // The second one is what Windows says if the other program insists on
            // having the port alone.
            ErrorKind::AddrInUse | ErrorKind::PermissionDenied => Problem::PortInUse(config.port),
            _ => Problem::Network(error.to_string()),
        })?;
    let failed = |error: &dyn std::error::Error| Problem::Network(error.to_string());
    let identity = Identity::load_or_create(&config.identity).map_err(|e| failed(&e))?;
    let info = ReceiverInfo {
        name,
        port: config.port,
        device_id: DeviceId::new(identity.device_id()),
        pairing_id: identity.pairing_id(),
        public_key: identity.public_key(),
    };
    let hang_up = Arc::clone(&config.hang_up);
    let server = server.run(profile(&info), identity, outputs.clone(), hang_up);
    let advertiser = Advertiser::start(&info, &config.interfaces).map_err(|e| failed(&e))?;
    tracing::info!(name = %info.name, port = info.port, device_id = %info.device_id, "starting");

    let end = tokio::select! {
        changed = names.changed() => Ok(if changed.is_ok() { End::NewName } else { End::Stop }),
        () = server => Err(Problem::Network("the server stopped".into())),
        () = report_events(&advertiser, remote) => {
            Err(Problem::Network("the mDNS responder stopped".into()))
        }
        never = keep_announcing(&advertiser) => match never {},
    };
    // By now the port and all connections are closed.
    if let Err(error) = advertiser.stop().await {
        tracing::warn!(%error, "could not say goodbye to the network");
    }
    end
}

fn profile(info: &ReceiverInfo) -> Profile {
    Profile {
        name: info.name.clone(),
        device_id: info.device_id.to_string(),
        pairing_id: info.pairing_id.to_string(),
        public_key: info.public_key,
        features: Features::MIRRORING.bits(),
        model: MODEL.to_owned(),
        source_version: SOURCE_VERSION.to_owned(),
        airplay_txt: encode_txt(&airplay_txt(info)),
        raop_txt: encode_txt(&raop_txt(info)),
        screen_size: (1920, 1080),
        max_fps: 60,
    }
}

/// Announces the receiver again and again.
async fn keep_announcing(advertiser: &Advertiser) -> Infallible {
    loop {
        tokio::time::sleep(ANNOUNCE_AGAIN).await;
        if let Err(error) = advertiser.announce() {
            tracing::warn!(%error, "could not announce the receiver again");
        }
    }
}

/// Passes on what the responder does. Returns only if the responder dies.
async fn report_events(advertiser: &Advertiser, remote: &Remote) {
    let mut visible = false;
    // Announcements repeat all the time; the log needs each of them only once.
    let mut announced = HashSet::new();
    let mut patient = false;
    while let Some(event) = next_event(advertiser, remote, &mut patient).await {
        match event {
            Event::Announced { service, interface } => {
                if announced.insert((service.clone(), interface.clone())) {
                    tracing::info!(%service, %interface, "visible to AirPlay devices");
                }
                if !visible {
                    visible = true;
                    patient = true;
                    let network = network_address(&interface);
                    remote
                        .set_network(network.map(|(address, prefix)| Network { address, prefix }));
                    remote.set_status(Status::Ready);
                }
            }
            Event::Renamed { from, to } => {
                tracing::warn!(%from, %to, "name already taken on this network");
                if let Some(name) = display_name(&to) {
                    remote.set_name(name.to_owned());
                }
            }
            Event::Warning(message) => tracing::warn!("mDNS: {message}"),
        }
    }
}

/// Waits for the next event. Unless `patient`, tells the user once if that takes too long.
async fn next_event(advertiser: &Advertiser, remote: &Remote, patient: &mut bool) -> Option<Event> {
    if !*patient {
        let wait = tokio::time::timeout(ANNOUNCE_TIMEOUT, advertiser.next_event());
        if let Ok(event) = wait.await {
            return event;
        }
        tracing::warn!(
            "not announced on any adapter yet; check that the network is up and \
             that --interface, if used, names an existing adapter"
        );
        remote.set_status(Status::Problem(Problem::NoNetwork));
        *patient = true;
    }
    advertiser.next_event().await
}

/// The part of an AirPlay service name that the iPad shows.
fn display_name(service: &str) -> Option<&str> {
    service.strip_suffix(AIRPLAY_SERVICE)?.strip_suffix('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_name_that_the_ipad_shows() {
        let name = display_name("Dimenshare (2)._airplay._tcp.local.");
        assert_eq!(name, Some("Dimenshare (2)"));
        assert_eq!(display_name("0200@Dimenshare._raop._tcp.local."), None);
        assert_eq!(display_name("dimenshare-0200-2.local."), None);
    }
}
