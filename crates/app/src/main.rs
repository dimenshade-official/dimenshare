//! Dimenshare: an AirPlay screen mirroring receiver for Windows.
//!
//! This crate only wires the others together.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use dimenshare_crypto::{Identity, NoFairPlay};
use dimenshare_mdns::{
    Advertiser, DeviceId, Event, Features, Interfaces, MODEL, ReceiverInfo, SOURCE_VERSION,
    airplay_txt, encode_txt, raop_txt,
};
use dimenshare_rtsp_server::mirror::VideoEvent;
use dimenshare_rtsp_server::{ControlServer, Profile};
use directories::ProjectDirs;
use tokio::signal::windows;
use tokio::sync::mpsc;
use tracing_subscriber::EnvFilter;

/// How long to wait for the first announcement before suggesting causes.
const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(5);

/// AirPlay screen mirroring receiver for Windows.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Name shown in the iPad's Screen Mirroring list.
    #[arg(long, default_value = "Dimenshare")]
    name: String,

    /// TCP port for the control connection.
    #[arg(long, default_value_t = 7000, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,

    /// Advertise on one adapter only, by name ("Wi-Fi") or IPv4 address.
    #[arg(long, value_name = "ADAPTER")]
    interface: Option<String>,

    /// Folder for the receiver's identity [default: %APPDATA%\Dimenshare\data].
    #[arg(long, value_name = "FOLDER")]
    data_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let data_dir = match args.data_dir {
        Some(folder) => folder,
        None => ProjectDirs::from("", "", "Dimenshare")
            .context("cannot find this user's application data folder")?
            .data_dir()
            .to_owned(),
    };
    let identity = Identity::load_or_create(&data_dir.join("identity.toml"))?;

    // Open the port first: advertising a port we do not own would send the iPad
    // to some other program.
    let server = ControlServer::bind(args.port).await.with_context(|| {
        format!(
            "cannot open TCP port {}; another AirPlay receiver may be running, or try --port",
            args.port
        )
    })?;
    let info = ReceiverInfo {
        name: args.name,
        port: args.port,
        device_id: DeviceId::new(identity.device_id()),
        pairing_id: identity.pairing_id(),
        public_key: identity.public_key(),
    };
    let profile = Profile {
        name: info.name.clone(),
        device_id: info.device_id.to_string(),
        pairing_id: info.pairing_id.to_string(),
        public_key: info.public_key,
        features: Features::MIRRORING.bits(),
        model: MODEL.to_owned(),
        source_version: SOURCE_VERSION.to_owned(),
        airplay_txt: encode_txt(&airplay_txt(&info)),
        raop_txt: encode_txt(&raop_txt(&info)),
        screen_size: (1920, 1080),
        max_fps: 60,
    };
    // A short queue: pictures waiting in it are pictures shown late.
    let (video, pictures) = mpsc::channel(4);
    tokio::spawn(report_video(pictures));
    let server =
        tokio::spawn(server.run(profile, identity, Box::new(|| Box::new(NoFairPlay)), video));
    let interfaces = args.interface.map_or(Interfaces::All, Interfaces::Only);
    let advertiser = Advertiser::start(&info, &interfaces)?;
    tracing::info!(name = %info.name, port = info.port, device_id = %info.device_id, "starting");

    tokio::select! {
        () = report_events(&advertiser) => {
            anyhow::bail!("the mDNS responder stopped unexpectedly");
        }
        result = shutdown_requested() => result.context("cannot listen for Ctrl+C")?,
    }

    tracing::info!("stopping");
    server.abort();
    advertiser.stop().await?;
    Ok(())
}

/// Logs what the responder does. Returns only if the responder dies.
async fn report_events(advertiser: &Advertiser) {
    let mut announced = false;
    loop {
        let event = if announced {
            advertiser.next_event().await
        } else {
            match tokio::time::timeout(ANNOUNCE_TIMEOUT, advertiser.next_event()).await {
                Ok(event) => event,
                Err(_) => {
                    tracing::warn!(
                        "not announced on any adapter yet; check that the network is up and \
                         that --interface, if used, names an existing adapter"
                    );
                    announced = true; // Warn once, then just wait.
                    continue;
                }
            }
        };
        match event {
            Some(Event::Announced { service, interface }) => {
                announced = true;
                tracing::info!(%service, %interface, "visible to AirPlay devices");
            }
            Some(Event::Renamed { from, to }) => {
                tracing::warn!(%from, %to, "name already taken on this network; use --name to pick another");
            }
            Some(Event::Warning(message)) => tracing::warn!("mDNS: {message}"),
            None => return,
        }
    }
}

/// Stands in for the decoder until Phase 3: logs what arrives.
async fn report_video(mut events: mpsc::Receiver<VideoEvent>) {
    let mut pictures = 0_u64;
    while let Some(event) = events.recv().await {
        match event {
            VideoEvent::Format { width, height } => {
                tracing::info!(width, height, "video format");
            }
            VideoEvent::Picture { data, keyframe, .. } => {
                pictures += 1;
                if pictures == 1 {
                    tracing::info!(bytes = data.len(), keyframe, "first picture received");
                }
            }
            VideoEvent::Paused => tracing::info!("the sender paused"),
            VideoEvent::Ended => {
                tracing::info!(pictures, "mirroring ended");
                pictures = 0;
            }
        }
    }
}

/// Waits for Ctrl+C, Ctrl+Break, or the console window being closed.
async fn shutdown_requested() -> std::io::Result<()> {
    let mut ctrl_c = windows::ctrl_c()?;
    let mut ctrl_break = windows::ctrl_break()?;
    let mut close = windows::ctrl_close()?;
    tokio::select! {
        _ = ctrl_c.recv() => {}
        _ = ctrl_break.recv() => {}
        _ = close.recv() => {}
    }
    Ok(())
}
