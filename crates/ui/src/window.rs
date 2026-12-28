//! The window. It has a title bar while it shows the home screen, and is borderless
//! while it shows a mirrored device.

use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayoutList, HKL};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MB_ICONERROR, MB_SETFOREGROUND, MessageBoxW, SW_RESTORE, SetForegroundWindow,
    ShowWindow, WM_SIZING, WMSZ_BOTTOM, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
};
use windows::core::{HSTRING, PCWSTR, w};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, WindowEvent as WinitEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::platform::windows::{
    Color, CornerPreference, IconExtWindows, WindowAttributesExtWindows, WindowExtWindows,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{
    CursorIcon, Fullscreen, Icon, ResizeDirection, Theme, Window as WinitWindow, WindowButtons,
    WindowId, WindowLevel,
};

use crate::controls::{self, Control, Controls};
#[cfg(doc)]
use crate::home::Problem;
use crate::home::{self, Button, Frame, Language, Network, Status};
use crate::renderer::Target;

const CLASS: &str = "DimenshareWindow";
/// Number of the icon that the `app` crate puts into the program.
const ICON: u16 = 1;
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// Width of the edges that resize the borderless window, before scaling.
const EDGE: f64 = 8.0;
/// Share of the monitor that a mirrored picture may cover at first.
const SHARE: f64 = 0.85;
/// How long the buttons over the picture stay after the mouse has moved.
const LINGER: Duration = Duration::from_millis(2500);
/// The same at the start of mirroring, so that people see that there are buttons.
const INTRODUCTION: Duration = Duration::from_secs(5);
/// How long the buttons take to appear or to fade away.
const FADE: Duration = Duration::from_millis(150);
const STEP: Duration = Duration::from_millis(16);

/// How to start the window.
#[derive(Debug, Clone)]
pub struct Options {
    /// Receiver name to show.
    pub name: String,
    /// Longest name that may be typed, in bytes of UTF-8.
    pub name_limit: usize,
    /// Language of the texts.
    pub language: Language,
}

/// What the window tells the program. Comes on the main thread.
#[derive(Debug, Clone)]
pub enum WindowEvent {
    /// The window exists and can be drawn into.
    Opened(Target),
    /// The home screen has changed and should be drawn, if it is visible.
    Home(Frame),
    /// The buttons over the picture have changed. Nothing while they are hidden.
    Controls(Option<Controls>),
    /// The user wants to stop mirroring.
    Stop,
    /// The window has a new size in pixels.
    Resized((u32, u32)),
    /// The user has answered [`Problem::Firewall`]: open it, or go on without.
    Firewall(bool),
    /// The user has chosen a new receiver name.
    Renamed(String),
    /// The user has chosen a language.
    Language(Language),
}

/// The window failed.
#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    /// The message loop could not start or broke.
    #[error("window: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    /// Windows refused to create the window.
    #[error("cannot open the window: {0}")]
    Create(#[from] winit::error::OsError),
}

enum Request {
    Reveal,
    Status(Status),
    Name(String),
    Network(Option<Network>),
    Firewall(String),
    Video((u32, u32)),
    Home,
    Close,
}

/// Controls the window from any thread. Does nothing once the window is closed.
#[derive(Clone)]
pub struct Remote(EventLoopProxy<Request>);

impl Remote {
    /// Makes the window visible. Call this once something is drawn, so that it never
    /// shows up empty.
    pub fn reveal(&self) {
        self.send(Request::Reveal);
    }

    /// Changes the receiver name on the home screen.
    pub fn set_name(&self, name: String) {
        self.send(Request::Name(name));
    }

    /// Changes the address on the home screen.
    pub fn set_network(&self, network: Option<Network>) {
        self.send(Request::Network(network));
    }

    /// Tells the help screen which firewall there is besides the one in Windows.
    pub fn set_firewall(&self, name: String) {
        self.send(Request::Firewall(name));
    }

    /// Changes what the home screen says.
    pub fn set_status(&self, status: Status) {
        self.send(Request::Status(status));
    }

    /// Becomes borderless, in the shape of a picture of this size.
    pub fn show_video(&self, size: (u32, u32)) {
        self.send(Request::Video(size));
    }

    /// Goes back to the home screen.
    pub fn show_home(&self) {
        self.send(Request::Home);
    }

    /// Closes the window, which ends [`Window::run`].
    pub fn close(&self) {
        self.send(Request::Close);
    }

    fn send(&self, request: Request) {
        let _ = self.0.send_event(request);
    }
}

/// The program's only window.
pub struct Window {
    event_loop: EventLoop<Request>,
    options: Options,
}

impl Window {
    /// Prepares the window. Call this on the main thread.
    pub fn new(options: Options) -> Result<(Self, Remote), WindowError> {
        let event_loop = EventLoop::with_user_event().build()?;
        let remote = Remote(event_loop.create_proxy());
        Ok((
            Self {
                event_loop,
                options,
            },
            remote,
        ))
    }

    /// Opens the window and returns when it is closed.
    pub fn run(self, on_event: impl FnMut(WindowEvent)) -> Result<(), WindowError> {
        let mut app = App {
            on_event,
            window: None,
            frame: Frame {
                name: self.options.name,
                network: None,
                firewall: None,
                status: Status::Starting,
                language: self.options.language,
                editing: None,
                help: false,
                hover: None,
                focus: None,
                scale: 1.0,
            },
            controls: Overlay::default(),
            device: String::new(),
            name_limit: self.options.name_limit,
            video: None,
            fitted: PhysicalSize::default(),
            place: None,
            unsettled: false,
            cursor: PhysicalPosition::default(),
            last_click: None,
            error: None,
        };
        self.event_loop.run_app(&mut app)?;
        app.error.map_or(Ok(()), |error| Err(error.into()))
    }
}

struct App<F> {
    on_event: F,
    window: Option<WinitWindow>,
    frame: Frame,
    name_limit: usize,
    /// The buttons over the picture.
    controls: Overlay,
    /// Name of the mirrored device.
    device: String,
    /// Size of the mirrored picture, if one is shown.
    video: Option<(u32, u32)>,
    /// The size that the window got from here. If it has another, the user chose it.
    fitted: PhysicalSize<u32>,
    /// Where the picture was when it was last seen outside full screen.
    place: Option<Place>,
    /// The window needs a new size, but was minimised.
    unsettled: bool,
    cursor: PhysicalPosition<f64>,
    last_click: Option<Instant>,
    error: Option<winit::error::OsError>,
}

/// The state of the buttons over the picture.
#[derive(Default)]
struct Overlay {
    hover: Option<Control>,
    pinned: bool,
    opacity: f32,
    /// When they start to fade away.
    until: Option<Instant>,
    /// When `opacity` was last changed.
    stepped: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Place {
    centre: (f64, f64),
    /// Only if the user chose it.
    height: Option<f64>,
}

impl<F: FnMut(WindowEvent)> ApplicationHandler<Request> for App<F> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let icon = |size| Icon::from_resource(ICON, Some(PhysicalSize::new(size, size))).ok();
        let attributes = WinitWindow::default_attributes()
            .with_title("Dimenshare")
            .with_class_name(CLASS)
            .with_inner_size(LogicalSize::new(home::SIZE.0, home::SIZE.1))
            .with_title_background_color(Some(title_bar()))
            .with_resizable(false)
            .with_enabled_buttons(WindowButtons::MINIMIZE | WindowButtons::CLOSE)
            .with_visible(false)
            .with_theme(Some(Theme::Dark))
            .with_window_icon(icon(32))
            .with_taskbar_icon(icon(256));
        let window = match event_loop.create_window(attributes) {
            Ok(window) => window,
            Err(error) => {
                self.error = Some(error);
                return event_loop.exit();
            }
        };
        let handle = window.window_handle().map(|handle| handle.as_raw());
        let Ok(RawWindowHandle::Win32(handle)) = handle else {
            unreachable!("a window on Windows has a Win32 handle");
        };
        lock_shape(HWND(handle.hwnd.get() as *mut _));
        self.window = Some(window);
        self.settle();
        let size = self.fitted;
        (self.on_event)(WindowEvent::Opened(Target {
            window: handle.hwnd.get(),
            size: size.into(),
        }));
        self.redraw();
    }

    /// Runs whenever there is nothing else to do: lets the buttons appear and fade.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(match self.animate(Instant::now()) {
            Some(next) => ControlFlow::WaitUntil(next),
            None => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, request: Request) {
        match request {
            Request::Reveal => {
                if let Some(window) = &self.window {
                    window.set_visible(true);
                }
            }
            Request::Name(name) => {
                self.frame.name = name;
                self.redraw();
            }
            Request::Network(network) => {
                self.frame.network = network;
                self.redraw();
            }
            Request::Firewall(name) => {
                self.frame.firewall = Some(name);
                self.redraw();
            }
            Request::Status(status) => {
                if let Status::Connecting(device) = &status {
                    self.device.clone_from(device);
                }
                if matches!(status, Status::Problem(_)) {
                    self.stop_typing();
                }
                self.frame.status = status;
                // Another button may be under the cursor now.
                self.frame.hover = self.button();
                self.redraw();
            }
            Request::Video(size) => self.show_video(size),
            Request::Home => self.show_home(),
            Request::Close => event_loop.exit(),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WinitEvent) {
        match event {
            WinitEvent::CloseRequested => event_loop.exit(),
            WinitEvent::Resized(size) => {
                (self.on_event)(WindowEvent::Resized(size.into()));
                if self.unsettled && size.width > 0 {
                    self.settle();
                }
                self.redraw();
            }
            WinitEvent::ScaleFactorChanged { .. } => {
                self.frame.scale = self.scale();
                self.redraw();
            }
            WinitEvent::CursorMoved { position, .. } => {
                self.cursor = position;
                self.pointer_moved();
            }
            WinitEvent::CursorLeft { .. } => {
                self.set_hover(None);
                self.set_control(None);
            }
            WinitEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.clicked(),
            WinitEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event);
            }
            WinitEvent::Ime(Ime::Commit(text)) => self.typed(&text),
            _ => {}
        }
    }
}

impl<F: FnMut(WindowEvent)> App<F> {
    fn redraw(&mut self) {
        (self.on_event)(WindowEvent::Home(self.frame.clone()));
    }

    fn show_video(&mut self, picture: (u32, u32)) {
        let Some(window) = &self.window else { return };
        let first = self.video.is_none();
        if first {
            window.set_cursor(CursorIcon::Default);
            window.set_title(&format!("{} - Dimenshare", self.device));
            window.set_decorations(false);
            window.set_resizable(true);
            window.set_corner_preference(CornerPreference::Round);
            let (width, height) = controls::MIN_WINDOW;
            window.set_min_inner_size(Some(LogicalSize::new(width, height)));
            keep_awake(true);
            self.stop_typing();
            self.frame.hover = None;
            self.frame.focus = None;
            self.frame.help = false;
            self.controls.until = Some(Instant::now() + INTRODUCTION);
            self.set_pinned(self.controls.pinned);
        }
        // Also on every change of shape, such as when the iPad is rotated.
        if self.video.replace(picture) != Some(picture) {
            SHAPE.set(Some(picture));
            if !first {
                self.remember_place();
            }
            self.settle();
        }
    }

    fn show_home(&mut self) {
        if self.video.is_some() {
            self.remember_place();
            self.video = None;
            SHAPE.set(None);
            keep_awake(false);
            self.controls = Overlay {
                pinned: self.controls.pinned,
                ..Overlay::default()
            };
            (self.on_event)(WindowEvent::Controls(None));
            if let Some(window) = &self.window {
                window.set_fullscreen(None);
                window.set_maximized(false);
                window.set_window_level(WindowLevel::Normal);
                window.set_cursor(CursorIcon::Default);
                window.set_cursor_visible(true);
                window.set_title("Dimenshare");
                window.set_min_inner_size(None::<PhysicalSize<u32>>);
                window.set_decorations(true);
                window.set_resizable(false);
            }
            self.settle();
        }
        self.redraw();
    }

    /// Notes where the user has put the picture, and how large.
    fn remember_place(&mut self) {
        let Some(window) = &self.window else { return };
        let hidden = window.is_minimized().unwrap_or_default();
        let Ok(corner) = window.outer_position() else {
            return;
        };
        if hidden || self.unsettled || window.fullscreen().is_some() {
            return;
        }
        let size = window.inner_size();
        let chosen = size.width.abs_diff(self.fitted.width) > 1
            || size.height.abs_diff(self.fitted.height) > 1;
        let before = self.place.and_then(|place| place.height);
        self.place = Some(Place {
            centre: (
                f64::from(corner.x) + f64::from(size.width) / 2.0,
                f64::from(corner.y) + f64::from(size.height) / 2.0,
            ),
            height: if chosen {
                Some(f64::from(size.height))
            } else {
                before
            },
        });
    }

    /// Gives the window the size and place for what it shows.
    fn settle(&mut self) {
        let Some(window) = &self.window else { return };
        if window.fullscreen().is_some() {
            return;
        }
        // The size of a minimised window means nothing. This runs again once it is back.
        self.unsettled = window.is_minimized().unwrap_or_default();
        if self.unsettled {
            return;
        }
        let Some(monitor) = window.current_monitor() else {
            return;
        };
        let origin: (i32, i32) = monitor.position().into();
        let room: (u32, u32) = monitor.size().into();
        let middle = (
            f64::from(origin.0) + f64::from(room.0) / 2.0,
            f64::from(origin.1) + f64::from(room.1) / 2.0,
        );
        let centre = self.place.map_or(middle, |place| place.centre);
        self.frame.scale = self.scale();
        let size = match self.video {
            Some(picture) => {
                let height = self.place.and_then(|place| place.height);
                window_size(picture, room, height)
            }
            None => (
                (home::SIZE.0 * self.frame.scale).round() as u32,
                (home::SIZE.1 * self.frame.scale).round() as u32,
            ),
        };
        self.fitted = size.into();
        let _ = window.request_inner_size(self.fitted);
        let corner = place_around(centre, size, origin, room);
        window.set_outer_position(PhysicalPosition::<i32>::from(corner));
    }

    /// Pixels per unit. Less than usual if the home screen would not fit the monitor.
    fn scale(&self) -> f32 {
        let Some(window) = &self.window else {
            return 1.0;
        };
        let usual = window.scale_factor() as f32;
        window.current_monitor().map_or(usual, |monitor| {
            let room = monitor.size();
            usual
                .min(room.width as f32 * 0.95 / home::SIZE.0)
                .min(room.height as f32 * 0.88 / home::SIZE.1)
        })
    }

    fn toggle_full_screen(&mut self) {
        if self.video.is_none() {
            return;
        }
        self.remember_place();
        let Some(window) = &self.window else { return };
        if window.fullscreen().is_some() {
            window.set_fullscreen(None);
            window.set_corner_preference(CornerPreference::Round);
            // The iPad may have been rotated in the meantime.
            self.settle();
        } else {
            window.set_cursor(CursorIcon::Default);
            window.set_corner_preference(CornerPreference::DoNotRound);
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        self.wake_controls();
    }

    fn full_screen(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|window| window.fullscreen().is_some())
    }

    fn set_pinned(&mut self, pinned: bool) {
        self.controls.pinned = pinned;
        if let Some(window) = &self.window {
            window.set_window_level(if pinned {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        }
    }

    /// Shows the buttons over the picture for a while.
    fn wake_controls(&mut self) {
        let until = Instant::now() + LINGER;
        self.controls.until = Some(self.controls.until.map_or(until, |now| now.max(until)));
        self.draw_controls();
    }

    fn draw_controls(&mut self) {
        let visible = self.video.is_some() && self.controls.opacity > 0.0;
        let controls = visible.then(|| Controls {
            device: self.device.clone(),
            language: self.frame.language,
            hover: self.controls.hover,
            pinned: self.controls.pinned,
            full_screen: self.full_screen(),
            opacity: self.controls.opacity,
            scale: self.frame.scale,
        });
        (self.on_event)(WindowEvent::Controls(controls));
    }

    /// Moves the fading of the buttons on, and tells when to come back.
    fn animate(&mut self, now: Instant) -> Option<Instant> {
        self.video?;
        let controls = &mut self.controls;
        let wanted = controls.hover.is_some() || controls.until.is_some_and(|until| now < until);
        let goal = if wanted { 1.0 } else { 0.0 };
        if controls.opacity == goal {
            controls.stepped = None;
            // While the mouse is on a button, only its next move matters.
            return controls.until.filter(|until| now < *until);
        }
        let passed = controls.stepped.map_or(STEP, |last| now - last);
        if passed < STEP {
            return controls.stepped.map(|last| last + STEP);
        }
        let step = passed.as_secs_f32() / FADE.as_secs_f32();
        let before = controls.opacity;
        controls.opacity = if wanted {
            (before + step).min(goal)
        } else {
            (before - step).max(goal)
        };
        controls.stepped = Some(now);
        let hidden = controls.opacity == 0.0;
        if let Some(window) = &self.window
            && (hidden || before == 0.0)
        {
            // In full screen nothing but the picture should remain.
            window.set_cursor_visible(!hidden || window.fullscreen().is_none());
        }
        self.draw_controls();
        Some(now + STEP)
    }

    /// The button over the picture that is under the cursor.
    fn control(&self) -> Option<Control> {
        self.video?;
        let window = self.window.as_ref()?;
        let scale = f64::from(self.frame.scale);
        let point = (
            (self.cursor.x / scale) as f32,
            (self.cursor.y / scale) as f32,
        );
        let width = f64::from(window.inner_size().width) / scale;
        controls::control_at(point, width as f32)
    }

    fn set_control(&mut self, hover: Option<Control>) {
        if self.controls.hover != hover {
            self.controls.hover = hover;
            self.draw_controls();
        }
    }

    fn press(&mut self, control: Control) {
        match control {
            Control::Pin => {
                self.set_pinned(!self.controls.pinned);
                self.draw_controls();
            }
            Control::Minimise => {
                self.remember_place();
                self.set_control(None);
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
            }
            Control::FullScreen => self.toggle_full_screen(),
            Control::Stop => (self.on_event)(WindowEvent::Stop),
        }
    }

    /// The edge under the cursor, if the window is borderless and not full screen.
    fn edge(&self) -> Option<ResizeDirection> {
        let window = self.window.as_ref()?;
        if self.video.is_none() || window.fullscreen().is_some() {
            return None;
        }
        edge_at(
            (self.cursor.x, self.cursor.y),
            window.inner_size().into(),
            EDGE * window.scale_factor(),
        )
    }

    /// The home screen's button under the cursor.
    fn button(&self) -> Option<Button> {
        if self.video.is_some() {
            return None;
        }
        let scale = f64::from(self.frame.scale);
        let (x, y) = (self.cursor.x / scale, self.cursor.y / scale);
        self.frame.button_at((x as f32, y as f32))
    }

    fn pointer_moved(&mut self) {
        let (hover, control) = (self.button(), self.control());
        if let Some(window) = &self.window {
            window.set_cursor(match self.edge() {
                Some(edge) => CursorIcon::from(edge),
                None if hover.is_some() || control.is_some() => CursorIcon::Pointer,
                None => CursorIcon::Default,
            });
        }
        self.set_hover(hover);
        if self.video.is_some() {
            self.controls.hover = control;
            self.wake_controls();
        }
    }

    fn set_hover(&mut self, hover: Option<Button>) {
        if self.frame.hover != hover {
            self.frame.hover = hover;
            self.redraw();
        }
    }

    fn clicked(&mut self) {
        self.frame.focus = None;
        if self.video.is_none() {
            return match self.button() {
                Some(button) => self.push(button),
                // A click anywhere else also finishes typing.
                None => self.finish_typing(true),
            };
        }
        if let Some(control) = self.control() {
            self.last_click = None;
            return self.press(control);
        }

        let now = Instant::now();
        let twice = self
            .last_click
            .is_some_and(|last| now - last < DOUBLE_CLICK);
        self.last_click = if twice { None } else { Some(now) };
        if twice {
            return self.toggle_full_screen();
        }
        let edge = self.edge();
        if let Some(window) = &self.window {
            // Errors only mean that the button was already released.
            let _ = match edge {
                Some(edge) => window.drag_resize_window(edge),
                None if window.fullscreen().is_none() => window.drag_window(),
                None => Ok(()),
            };
        }
    }

    fn push(&mut self, button: Button) {
        match button {
            Button::Rename => self.start_typing(),
            Button::Save => self.finish_typing(true),
            Button::Cancel => self.finish_typing(false),
            Button::Allow | Button::Skip => {
                (self.on_event)(WindowEvent::Firewall(button == Button::Allow));
            }
            Button::Help | Button::Back => {
                self.frame.help = button == Button::Help;
                // For the keyboard, the button that leads back is the next one to press.
                self.frame.focus = self.frame.focus.map(|_| match button {
                    Button::Help => Button::Back,
                    _ => Button::Help,
                });
            }
            Button::Language => {
                self.frame.language = self.frame.language.other();
                (self.on_event)(WindowEvent::Language(self.frame.language));
            }
        }
        // Another button may be under the cursor now.
        self.frame.hover = self.button();
        self.redraw();
    }

    fn key(&mut self, event: &KeyEvent) {
        let typing = self.frame.editing.is_some();
        let home = self.video.is_none();
        match &event.logical_key {
            Key::Named(NamedKey::F11) => self.toggle_full_screen(),
            Key::Named(NamedKey::Escape) if typing => self.finish_typing(false),
            Key::Named(NamedKey::Escape) if home && self.frame.help => self.push(Button::Back),
            Key::Named(NamedKey::Escape) if self.full_screen() => self.toggle_full_screen(),
            Key::Named(NamedKey::F2) if home && !typing => {
                self.frame.help = false;
                self.start_typing();
            }
            Key::Named(NamedKey::Tab) if home => self.next_focus(),
            Key::Named(NamedKey::Enter) if home => match self.frame.focus {
                Some(button) => self.push(button),
                None => self.finish_typing(true),
            },
            Key::Named(NamedKey::Space) if home && !typing => {
                if let Some(button) = self.frame.focus {
                    self.push(button);
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(name) = &mut self.frame.editing {
                    name.pop();
                    self.redraw();
                }
            }
            _ => {
                if let Some(text) = &event.text {
                    self.typed(text);
                }
            }
        }
    }

    /// Goes to the next button, and from the last one to none.
    fn next_focus(&mut self) {
        let buttons = self.frame.buttons();
        let next = match self.frame.focus {
            None => 0,
            Some(focus) => buttons
                .iter()
                .position(|(button, _)| *button == focus)
                .map_or(0, |index| index + 1),
        };
        self.frame.focus = buttons.get(next).map(|(button, _)| *button);
        self.redraw();
    }

    fn start_typing(&mut self) {
        // Not while a problem hides the name.
        if matches!(self.frame.status, Status::Problem(_)) {
            return;
        }
        if let Some(window) = &self.window {
            window.set_ime_allowed(true);
        }
        self.frame.hover = None;
        self.frame.focus = None;
        self.frame.editing = Some(self.frame.name.clone());
        self.redraw();
    }

    fn typed(&mut self, text: &str) {
        if let Some(name) = &mut self.frame.editing {
            append(name, text, self.name_limit);
            self.redraw();
        }
    }

    fn stop_typing(&mut self) -> Option<String> {
        let typed = self.frame.editing.take()?;
        self.frame.focus = None;
        if let Some(window) = &self.window {
            window.set_ime_allowed(false);
        }
        Some(typed)
    }

    fn finish_typing(&mut self, save: bool) {
        let Some(typed) = self.stop_typing() else {
            return;
        };
        let name = typed.trim();
        if save && !name.is_empty() && name != self.frame.name {
            self.frame.name = name.to_owned();
            (self.on_event)(WindowEvent::Renamed(self.frame.name.clone()));
        }
        self.redraw();
    }
}

/// Adds typed text, up to a length and without control characters.
fn append(name: &mut String, text: &str, limit: usize) {
    for character in text.chars().filter(|c| !c.is_control()) {
        if name.len() + character.len_utf8() > limit {
            break;
        }
        name.push(character);
    }
}

fn edge_at((x, y): (f64, f64), size: (f64, f64), width: f64) -> Option<ResizeDirection> {
    let (left, right) = (x < width, x >= size.0 - width);
    let (top, bottom) = (y < width, y >= size.1 - width);
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, ..) => Some(ResizeDirection::West),
        (_, true, ..) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

/// The picture's shape in the given height if it fits the monitor, otherwise as large as
/// [`SHARE`] of the monitor allows.
fn window_size(picture: (u32, u32), monitor: (u32, u32), height: Option<f64>) -> (u32, u32) {
    let picture = (f64::from(picture.0.max(1)), f64::from(picture.1.max(1)));
    let largest = (f64::from(monitor.0) / picture.0).min(f64::from(monitor.1) / picture.1);
    let scale = height.map_or(largest * SHARE, |height| (height / picture.1).min(largest));
    (
        (picture.0 * scale).round() as u32,
        (picture.1 * scale).round() as u32,
    )
}

/// The corner of a window around `centre`, moved so that it does not leave the monitor.
fn place_around(
    centre: (f64, f64),
    size: (u32, u32),
    origin: (i32, i32),
    room: (u32, u32),
) -> (i32, i32) {
    let along = |centre: f64, size: u32, origin: i32, room: u32| {
        let last = origin + room.saturating_sub(size) as i32;
        ((centre - f64::from(size) / 2.0).round() as i32).clamp(origin, last)
    };
    (
        along(centre.0, size.0, origin.0, room.0),
        along(centre.1, size.1, origin.1, room.1),
    )
}

thread_local! {
    /// The shape that the window keeps while the user resizes it. Only the main thread
    /// has windows.
    static SHAPE: Cell<Option<(u32, u32)>> = const { Cell::new(None) };
}

/// Makes the window keep [`SHAPE`], so that no black bars appear around the picture.
fn lock_shape(window: HWND) {
    // SAFETY: the window belongs to this thread, and the function lives forever. If this
    // fails, the window only resizes freely.
    unsafe {
        let _ = SetWindowSubclass(window, Some(keep_shape), 1, 0);
    }
}

unsafe extern "system" fn keep_shape(
    window: HWND,
    message: u32,
    edge: WPARAM,
    area: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if message == WM_SIZING
        && let Some(shape) = SHAPE.get()
    {
        // SAFETY: with this message, Windows passes the new area and lets us change it.
        let area = unsafe { &mut *(area.0 as *mut RECT) };
        *area = shaped(*area, edge.0 as u32, shape);
        return LRESULT(1);
    }
    // SAFETY: passes on what Windows sent.
    unsafe { DefSubclassProc(window, message, edge, area) }
}

/// Gives `area` a shape by moving an edge that the user is not dragging, or both edges
/// of the corner that is.
fn shaped(mut area: RECT, edge: u32, shape: (u32, u32)) -> RECT {
    let (width, height) = (f64::from(shape.0.max(1)), f64::from(shape.1.max(1)));
    if edge == WMSZ_TOP || edge == WMSZ_BOTTOM {
        let wanted = f64::from(area.bottom - area.top) * width / height;
        area.right = area.left + wanted.round() as i32;
        return area;
    }
    let wanted = (f64::from(area.right - area.left) * height / width).round() as i32;
    if edge == WMSZ_TOPLEFT || edge == WMSZ_TOPRIGHT {
        area.top = area.bottom - wanted;
    } else {
        area.bottom = area.top + wanted;
    }
    area
}

/// Watching a mirrored screen needs no mouse or keyboard, so Windows would otherwise
/// turn the monitor off.
fn keep_awake(on: bool) {
    let what = if on {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: plain call. It applies to the calling thread, which is the main thread
    // and lives as long as the window.
    unsafe {
        SetThreadExecutionState(what);
    }
}

/// Lets a program without a console of its own write to the one it was started from.
pub fn attach_console() {
    // SAFETY: plain call. Fails if there is no such console, which is fine.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Shows an error in a dialog and waits until the user has closed it.
pub fn show_error(text: &str) {
    // SAFETY: plain call with valid strings.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("Dimenshare"),
            MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// Makes sure that Dimenshare runs only once per `port`. If it already does, brings its
/// window to the front and returns `true`.
pub fn already_running(port: u16) -> bool {
    // SAFETY: plain calls with valid strings. The mutex stays open on purpose: it
    // marks this program as running until it ends.
    unsafe {
        let name = HSTRING::from(format!("Local\\Dimenshare-{port}"));
        let mutex = CreateMutexW(None, false, &name);
        if mutex.is_err() || GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        // By its class only, because the title changes.
        if let Ok(window) = FindWindowW(&HSTRING::from(CLASS), PCWSTR::null()) {
            let _ = ShowWindow(window, SW_RESTORE);
            let _ = SetForegroundWindow(window);
        }
        true
    }
}

/// Thai if Windows is in Thai or has a Thai keyboard, otherwise English.
pub fn system_language() -> Language {
    const THAI: u16 = 0x1E;
    let mut keyboards = [HKL::default(); 32];
    // SAFETY: plain calls; the second one is told the size of the buffer.
    let (interface, count) = unsafe {
        (
            GetUserDefaultUILanguage(),
            GetKeyboardLayoutList(Some(&mut keyboards)),
        )
    };
    // The low 16 bits of a keyboard are its language, and the low 10 bits of a language
    // leave out the country.
    let mut languages = keyboards[..count as usize]
        .iter()
        .map(|keyboard| keyboard.0 as usize as u16)
        .chain([interface]);
    if languages.any(|language| language & 0x3FF == THAI) {
        Language::Thai
    } else {
        Language::English
    }
}

/// The colour at the top of the home screen, so that the title bar continues it.
fn title_bar() -> Color {
    let [_, red, green, blue] = crate::pen::DUSK.to_be_bytes();
    Color::from_rgb(red, green, blue)
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SendMessageW, WINDOW_EX_STYLE, WMSZ_LEFT, WMSZ_RIGHT,
        WS_POPUP,
    };

    use super::*;

    #[test]
    fn typed_names_stay_within_the_limit() {
        let mut name = "ab".to_owned();
        append(&mut name, "c\r\n\t\u{8}d", 50);
        assert_eq!(name, "abcd");
        // A Thai letter takes 3 bytes, and only whole letters are added.
        append(&mut name, "กขค", 11);
        assert_eq!(name, "abcdกข");
    }

    #[test]
    fn edges_resize_and_the_middle_does_not() {
        let at = |x, y| edge_at((x, y), (800.0, 600.0), 8.0);
        assert_eq!(at(400.0, 300.0), None);
        assert_eq!(at(3.0, 300.0), Some(ResizeDirection::West));
        assert_eq!(at(799.0, 300.0), Some(ResizeDirection::East));
        assert_eq!(at(400.0, 0.0), Some(ResizeDirection::North));
        assert_eq!(at(799.0, 599.0), Some(ResizeDirection::SouthEast));
        assert_eq!(at(0.0, 599.0), Some(ResizeDirection::SouthWest));
    }

    #[test]
    fn windows_take_the_shape_of_the_picture() {
        let size = |picture, monitor| window_size(picture, monitor, None);
        assert_eq!(size((1440, 1080), (3840, 2160)), (2448, 1836));
        assert_eq!(size((1080, 1440), (3840, 2160)), (1377, 1836));
        assert_eq!(size((1920, 1080), (1080, 1920)), (918, 516));
        // The height that the user chose, unless the monitor is too small for it.
        let screen = (1920, 1080);
        assert_eq!(window_size((1440, 1080), screen, Some(600.0)), (800, 600));
        assert_eq!(window_size((3840, 1080), screen, Some(900.0)), (1920, 540));
    }

    #[test]
    fn windows_stay_on_the_monitor() {
        // A second monitor to the left of the first.
        let place = |centre| place_around(centre, (800, 600), (-1920, 0), (1920, 1080));
        assert_eq!(place((-960.0, 540.0)), (-1360, 240));
        assert_eq!(place((-10.0, 1000.0)), (-800, 480));
        assert_eq!(place((-1900.0, 0.0)), (-1920, 0));
        let huge = place_around((960.0, 540.0), (3000, 2000), (0, 0), (1920, 1080));
        assert_eq!(huge, (0, 0));
    }

    #[test]
    fn windows_asks_for_the_shape_while_resizing() {
        let mut area = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 50,
        };
        // SAFETY: as when Windows sends it, the message points to a rectangle that outlives it.
        let mut resize = |window| unsafe {
            let (edge, area) = (
                WPARAM(WMSZ_RIGHT as usize),
                LPARAM((&raw mut area) as isize),
            );
            SendMessageW(window, WM_SIZING, Some(edge), Some(area));
        };
        // SAFETY: a plain window, used and destroyed by this thread.
        unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("test"),
                WS_POPUP,
                0,
                0,
                400,
                300,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            lock_shape(window);
            SHAPE.set(Some((4, 3)));
            resize(window);
            SHAPE.set(None);
            DestroyWindow(window).unwrap();
        }
        assert_eq!((area.right, area.bottom), (400, 300));
    }

    #[test]
    fn resizing_keeps_the_shape() {
        let area = RECT {
            left: 100,
            top: 100,
            right: 500,
            bottom: 200,
        };
        let edges = |edge| {
            let RECT {
                left,
                top,
                right,
                bottom,
            } = shaped(area, edge, (4, 3));
            (left, top, right, bottom)
        };
        assert_eq!(edges(WMSZ_LEFT), (100, 100, 500, 400));
        assert_eq!(edges(WMSZ_RIGHT), (100, 100, 500, 400));
        assert_eq!(edges(WMSZ_BOTTOM), (100, 100, 233, 200));
        assert_eq!(edges(WMSZ_TOPLEFT), (100, -100, 500, 200));
    }
}
