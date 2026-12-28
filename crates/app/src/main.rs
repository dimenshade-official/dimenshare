//! Dimenshare: an AirPlay screen mirroring receiver for Windows.
//!
//! This crate wires the others together:
//!
//! - main thread: the window
//! - `video`: decoding and drawing, on a thread of its own
//! - `sound`: decoding and playing, on another
//! - `receiver`: the network, on Tokio's threads

// Without this, Windows would open a console next to the window. Development builds keep
// it, for the log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod firewall;
mod receiver;
mod settings;
mod sound;
mod video;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use dimenshare_audio::PictureClock;
use dimenshare_mdns::{Interfaces, MAX_NAME_BYTES};
use dimenshare_rtsp_server::Outputs;
use dimenshare_ui::{Language, Options, Remote, Window, WindowEvent};
use directories::ProjectDirs;
use settings::Settings;
use tokio::signal::windows;
use tokio::sync::{Notify, mpsc, watch};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};
use video::Input;

/// Receiver name until the user chooses one.
const DEFAULT_NAME: &str = "Dimenshare";
/// How long closing the program may take.
const GOODBYE: Duration = Duration::from_secs(2);

/// AirPlay screen mirroring receiver for Windows.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Name shown in the iPad's Screen Mirroring list [default: as set in the window].
    #[arg(long)]
    name: Option<String>,

    /// TCP port for the control connection.
    #[arg(long, default_value_t = 7000, value_parser = clap::value_parser!(u16).range(1..))]
    port: u16,

    /// Advertise on one adapter only, by name ("Wi-Fi") or IPv4 address.
    #[arg(long, value_name = "ADAPTER")]
    interface: Option<String>,

    /// Folder for identity, settings and log [default: %APPDATA%\Dimenshare\data].
    #[arg(long, value_name = "FOLDER")]
    data_dir: Option<PathBuf>,

    /// Play an H.264 file (Annex B) instead of receiving, to test the video part.
    #[arg(long, value_name = "FILE")]
    play: Option<PathBuf>,

    /// Let devices on the network reach this program, and end. Needs administrator rights.
    #[arg(long = "allow-through-firewall", hide = true)]
    open_firewall: bool,
}

fn main() -> ExitCode {
    dimenshare_ui::attach_console();
    let args = Args::parse();
    if args.open_firewall {
        return firewall::open();
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            dimenshare_ui::show_error(&format!("{error:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> anyhow::Result<()> {
    if args.play.is_none() && dimenshare_ui::already_running(args.port) {
        return Ok(());
    }
    let data_dir = match args.data_dir {
        Some(folder) => folder,
        None => ProjectDirs::from("", "", "Dimenshare")
            .context("cannot find this user's application data folder")?
            .data_dir()
            .to_owned(),
    };
    start_log(&data_dir)
        .with_context(|| format!("cannot write to the folder {}", data_dir.display()))?;

    let settings_file = data_dir.join("settings.toml");
    let mut settings = Settings::load(&settings_file);
    let name = args
        .name
        .or_else(|| settings.name.clone())
        .unwrap_or_else(|| DEFAULT_NAME.to_owned());
    let (window, remote) = Window::new(Options {
        name: name.clone(),
        name_limit: MAX_NAME_BYTES,
        language: settings
            .language
            .as_deref()
            .and_then(Language::from_code)
            .unwrap_or_else(dimenshare_ui::system_language),
    })?;

    // A short queue: pictures waiting in it are pictures shown late.
    let (video, events) = mpsc::channel(4);
    let (input, inputs) = mpsc::unbounded_channel();
    let clock = PictureClock::default();
    let screen = {
        let closer = CloseOnDrop(remote.clone());
        let (remote, clock) = (remote.clone(), clock.clone());
        std::thread::Builder::new()
            .name("video".into())
            .spawn(move || {
                let _closer = closer;
                tokio::runtime::Builder::new_current_thread()
                    .build()?
                    .block_on(video::run(inputs, events, remote, clock))
            })?
    };
    // Up to 1.4 s of sound, but it is taken out at once.
    let (sound, sound_events) = mpsc::channel(128);
    // Ends together with the network.
    std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || sound::run(sound_events, clock))?;

    let runtime = tokio::runtime::Runtime::new()?;
    runtime.spawn(close_on_shutdown(remote.clone()));
    let (names, new_names) = watch::channel(name);
    let hang_up = Arc::new(Notify::new());
    let (answers, mut new_answers) = mpsc::unbounded_channel();
    let network = if let Some(file) = args.play {
        runtime.spawn(async move { video::play(&file, video, remote).await })
    } else {
        let config = receiver::Config {
            identity: data_dir.join("identity.toml"),
            port: args.port,
            interfaces: args.interface.map_or(Interfaces::All, Interfaces::Only),
            hang_up: Arc::clone(&hang_up),
        };
        let outputs = Outputs { video, sound };
        runtime.spawn(async move {
            if firewall::pass(&remote, &mut new_answers).await {
                receiver::run(config, new_names, outputs, remote).await;
            }
        })
    };

    let mut save = |change: &dyn Fn(&mut Settings)| {
        change(&mut settings);
        if let Err(error) = settings.save(&settings_file) {
            tracing::warn!(%error, "cannot save the settings");
        }
    };
    let result = window.run(|event| {
        // Sending fails only if the video thread has ended, which closes the window.
        let _ = match event {
            WindowEvent::Opened(target) => input.send(Input::Opened(target)),
            WindowEvent::Home(frame) => input.send(Input::Home(frame)),
            WindowEvent::Controls(controls) => input.send(Input::Controls(controls)),
            WindowEvent::Stop => {
                hang_up.notify_one();
                input.send(Input::Stop)
            }
            WindowEvent::Resized(size) => input.send(Input::Resized(size)),
            WindowEvent::Firewall(allow) => {
                // Fails only if nobody has asked, or not any more.
                let _ = answers.send(allow);
                Ok(())
            }
            WindowEvent::Renamed(name) => {
                save(&|settings| settings.name = Some(name.clone()));
                names.send_replace(name);
                Ok(())
            }
            WindowEvent::Language(language) => {
                save(&|settings| settings.language = Some(language.code().to_owned()));
                Ok(())
            }
        };
    });

    tracing::info!("stopping");
    // Tells both sides to finish.
    drop((input, names, answers));
    let _ = runtime.block_on(async { tokio::time::timeout(GOODBYE, network).await });
    runtime.shutdown_background();
    match screen.join() {
        Ok(drawn) => drawn?,
        Err(_) => anyhow::bail!(
            "the video part crashed; see dimenshare.log in {}",
            data_dir.display()
        ),
    }
    result.context("the window failed")
}

/// Logs to a file, and to the console if there is one. Keeps the previous log.
fn start_log(folder: &Path) -> std::io::Result<()> {
    fs::create_dir_all(folder)?;
    let path = folder.join("dimenshare.log");
    let _ = fs::rename(&path, folder.join("dimenshare.previous.log"));
    let file = Mutex::new(File::create(path)?);
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(fmt::layer().with_target(false).with_writer(std::io::stderr))
        .with(
            fmt::layer()
                .with_target(false)
                .with_ansi(false)
                .with_writer(file),
        )
        .init();
    // Crashes would otherwise leave no trace.
    std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));
    Ok(())
}

/// Closes the window even if the thread that holds this crashes.
struct CloseOnDrop(Remote);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Closes the window on Ctrl+C, Ctrl+Break, or when the console is closed.
async fn close_on_shutdown(remote: Remote) {
    let requested = async {
        let mut ctrl_c = windows::ctrl_c()?;
        let mut ctrl_break = windows::ctrl_break()?;
        let mut close = windows::ctrl_close()?;
        tokio::select! {
            _ = ctrl_c.recv() => {}
            _ = ctrl_break.recv() => {}
            _ = close.recv() => {}
        }
        std::io::Result::Ok(())
    };
    match requested.await {
        Ok(()) => remote.close(),
        Err(error) => tracing::debug!(%error, "cannot listen for Ctrl+C"),
    }
}
