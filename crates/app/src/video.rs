//! The video thread: decodes pictures and draws them, and the home screen, into the
//! window. Everything that touches the graphics card happens here.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Context;
use dimenshare_audio::PictureClock;
use dimenshare_decoder::{Decoder, Picture, annexb, create_device};
use dimenshare_rtsp_server::mirror::VideoEvent;
use dimenshare_ui::{Controls, Frame, Problem, Remote, Renderer, Status, Target};
use tokio::sync::mpsc;

/// How many pictures in a row may go undrawn when drawing cannot keep up.
const MAX_SKIPPED: u32 = 3;

/// News from the window.
pub enum Input {
    /// It can be drawn into. Comes first.
    Opened(Target),
    /// The home screen has changed.
    Home(Frame),
    /// The buttons over the picture have changed.
    Controls(Option<Controls>),
    /// The user has stopped mirroring.
    Stop,
    /// The window has a new size.
    Resized((u32, u32)),
}

/// Draws until the sender of `window` is dropped, and tells `clock` about every picture.
/// Fails if the graphics card cannot be used at all.
pub async fn run(
    mut window: mpsc::UnboundedReceiver<Input>,
    mut events: mpsc::Receiver<VideoEvent>,
    remote: Remote,
    clock: PictureClock,
) -> anyhow::Result<()> {
    let target = loop {
        match window.recv().await {
            Some(Input::Opened(target)) => break target,
            Some(_) => {}
            None => return Ok(()),
        }
    };
    let mut screen = Screen {
        target,
        renderer: Some(open(target)?),
        remote,
        clock,
        home: None,
        controls: None,
        stopped: false,
        view: View::Home,
        decoder: None,
        size: None,
        stats: Stats::default(),
    };
    loop {
        tokio::select! {
            input = window.recv() => {
                let Some(mut input) = input else { return Ok(()) };
                // Draw once for everything that has piled up, such as while resizing.
                loop {
                    screen.apply(input)?;
                    match window.try_recv() {
                        Ok(next) => input = next,
                        Err(_) => break,
                    }
                }
                screen.draw()?;
            }
            Some(event) = events.recv() => screen.handle(event, !events.is_empty())?,
        }
    }
}

fn open(target: Target) -> anyhow::Result<Renderer> {
    let device = create_device()?;
    Renderer::new(target, &device).context("cannot draw into the window")
}

enum View {
    Home,
    Picture(Picture),
    Paused,
}

struct Screen {
    target: Target,
    /// Only missing while it is replaced.
    renderer: Option<Renderer>,
    remote: Remote,
    /// Lets the sound match the picture.
    clock: PictureClock,
    /// The home screen as it should look now.
    home: Option<Frame>,
    /// The buttons over the picture, while they are visible.
    controls: Option<Controls>,
    /// Ignores what is left of a session that the user has stopped.
    stopped: bool,
    view: View,
    decoder: Option<Decoder>,
    /// Size of the pictures, once there are any.
    size: Option<(u32, u32)>,
    stats: Stats,
}

impl Screen {
    fn apply(&mut self, input: Input) -> anyhow::Result<()> {
        match input {
            Input::Opened(target) => self.target = target,
            Input::Home(frame) => {
                let first = self.home.replace(frame).is_none();
                if first {
                    self.draw()?;
                    self.remote.reveal();
                }
            }
            Input::Controls(controls) => self.controls = controls,
            Input::Stop => {
                tracing::info!("stopped by the user");
                self.stopped = true;
                self.leave_video()?;
                self.remote.set_status(Status::Ready);
            }
            Input::Resized(size) => {
                self.target.resize(size);
                if let Some(renderer) = &mut self.renderer
                    && let Err(error) = renderer.resize(size)
                {
                    self.reopen(&error)?;
                }
            }
        }
        Ok(())
    }

    fn handle(&mut self, event: VideoEvent, more_waiting: bool) -> anyhow::Result<()> {
        if self.stopped && !matches!(event, VideoEvent::Connected { .. }) {
            return Ok(());
        }
        match event {
            VideoEvent::Connected { device } => {
                self.stopped = false;
                self.clock.reset();
                tracing::info!(?device, "a device wants to mirror");
                self.remote.set_status(Status::Connecting(device));
            }
            VideoEvent::Format { width, height } => {
                tracing::info!(width, height, "video format");
                self.prepare();
            }
            VideoEvent::Picture {
                data,
                keyframe,
                time,
            } => {
                // After an error, decoding can go on at the next keyframe.
                if self.decoder.is_none() && keyframe {
                    self.prepare();
                }
                return self.picture(&data, time, more_waiting);
            }
            VideoEvent::Paused => {
                tracing::info!("the device has paused");
                if self.size.is_some() {
                    self.view = View::Paused;
                    self.draw()?;
                }
            }
            VideoEvent::Ended => {
                self.leave_video()?;
                self.remote.set_status(Status::Ready);
            }
        }
        Ok(())
    }

    fn prepare(&mut self) {
        if self.decoder.is_none()
            && let Some(renderer) = &self.renderer
        {
            match Decoder::new(renderer.device()) {
                Ok(decoder) => self.decoder = Some(decoder),
                Err(error) => self.report(&error),
            }
        }
    }

    fn report(&self, error: &dyn std::error::Error) {
        tracing::error!(%error, "cannot show the video");
        let problem = Problem::Video(error.to_string());
        self.remote.set_status(Status::Problem(problem));
    }

    fn picture(&mut self, data: &[u8], time: Duration, more_waiting: bool) -> anyhow::Result<()> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(());
        };
        let start = Instant::now();
        let picture = match decoder.decode(data, time) {
            // Every picture has to be decoded, but only the newest is worth showing.
            Ok(mut pictures) => pictures.pop(),
            Err(error) => {
                self.leave_video()?;
                self.report(&error);
                return Ok(());
            }
        };
        let Some(picture) = picture else {
            return Ok(());
        };
        let size = picture.size();
        self.view = View::Picture(picture);
        if self.size != Some(size) {
            tracing::info!(width = size.0, height = size.1, "showing the video");
            self.size = Some(size);
            self.remote.show_video(size);
        }
        if more_waiting && self.stats.skipped_in_a_row < MAX_SKIPPED {
            self.stats.skip();
            return Ok(());
        }
        self.draw()?;
        self.clock.shown(time);
        self.stats.shown(start.elapsed());
        Ok(())
    }

    fn leave_video(&mut self) -> anyhow::Result<()> {
        self.decoder = None;
        if self.size.take().is_some() {
            std::mem::take(&mut self.stats).log();
            self.view = View::Home;
            self.remote.show_home();
            self.draw()?;
        }
        Ok(())
    }

    fn draw(&mut self) -> anyhow::Result<()> {
        if let Err(error) = self.try_draw() {
            self.reopen(&error)?;
            self.try_draw().context("cannot draw into the window")?;
        }
        Ok(())
    }

    fn try_draw(&mut self) -> windows::core::Result<()> {
        let Some(renderer) = &mut self.renderer else {
            return Ok(());
        };
        let controls = self.controls.as_ref();
        match (&self.view, &self.home) {
            (View::Picture(picture), _) => renderer.show_picture(picture, controls),
            (View::Home, Some(frame)) => renderer.show_home(frame),
            (View::Paused, Some(frame)) => renderer.show_paused(frame, controls),
            (_, None) => renderer.show_black(),
        }
    }

    /// Starts over after the graphics card was lost, such as when its driver is updated.
    fn reopen(&mut self, error: &windows::core::Error) -> anyhow::Result<()> {
        tracing::warn!(%error, "lost the graphics card; opening it again");
        self.decoder = None;
        self.view = View::Home;
        // The old one has to be gone before the window accepts another.
        self.renderer = None;
        self.renderer = Some(open(self.target)?);
        if self.size.take().is_some() {
            std::mem::take(&mut self.stats).log();
            // The device does not send a keyframe just because this side needs one.
            self.report(&std::io::Error::other(
                "the graphics card was reset; stop mirroring on the device and start again",
            ));
            self.remote.show_home();
        }
        Ok(())
    }
}

/// How well pictures of one mirroring session were shown.
#[derive(Default)]
struct Stats {
    shown: u32,
    skipped: u32,
    skipped_in_a_row: u32,
    total: Duration,
    worst: Duration,
}

impl Stats {
    fn skip(&mut self) {
        self.skipped += 1;
        self.skipped_in_a_row += 1;
    }

    fn shown(&mut self, took: Duration) {
        self.shown += 1;
        self.skipped_in_a_row = 0;
        self.total += took;
        self.worst = self.worst.max(took);
    }

    fn log(self) {
        let average = self.total / self.shown.max(1);
        tracing::info!(
            shown = self.shown,
            skipped = self.skipped,
            ?average,
            worst = ?self.worst,
            "mirroring ended; times are from receiving a picture to presenting it, without what the graphics card still has to do"
        );
    }
}

/// Plays an H.264 file as if a device sent it. For trying out the video part without
/// one. Closes the window at the end.
pub async fn play(file: &Path, video: mpsc::Sender<VideoEvent>, remote: Remote) {
    match std::fs::read(file) {
        Ok(clip) => {
            // Fails only once the window is closed, and then nobody is watching.
            let _ = send(file, &clip, &video).await;
        }
        Err(error) => tracing::error!(%error, "cannot read the file to play"),
    }
    remote.close();
}

async fn send(
    file: &Path,
    clip: &[u8],
    video: &mpsc::Sender<VideoEvent>,
) -> Result<(), mpsc::error::SendError<VideoEvent>> {
    let device = file.file_name().unwrap_or_default().to_string_lossy();
    video
        .send(VideoEvent::Connected {
            device: device.into_owned(),
        })
        .await?;
    let start = Instant::now();
    let mut clock = tokio::time::interval(Duration::from_micros(16_667));
    for (data, keyframe) in annexb::pictures(clip) {
        clock.tick().await;
        video
            .send(VideoEvent::Picture {
                data: data.to_vec(),
                keyframe,
                time: start.elapsed(),
            })
            .await?;
    }
    video.send(VideoEvent::Ended).await
}
