//! Draws pictures and the home screen into the window.
//!
//! The graphics card's video processor turns a picture into RGB and scales it, in one
//! step and without leaving graphics memory. The result goes to a flip-model swap
//! chain that is presented without waiting for the monitor: Windows shows the newest
//! picture at the next refresh, and one that was replaced before that is never shown.
//! So there is no tearing, and pictures cannot queue up.

use dimenshare_decoder::Picture;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory,
    ID2D1DeviceContext, ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_VIDEO_COLOR,
    D3D11_VIDEO_COLOR_0, D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11Texture2D, ID3D11VideoContext1,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601, DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter, IDXGIDevice,
    IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::core::{Interface, Result};

use crate::controls::{self, Controls};
use crate::home::{Frame, Language};
use crate::pen::{BLACK, Pen};

/// Where to draw: a window on the main thread. May be sent to another thread.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub(crate) window: isize,
    pub(crate) size: (u32, u32),
}

impl Target {
    /// Notes a new size of the window, for the next renderer.
    pub fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
    }
}

/// Draws into one window.
pub struct Renderer {
    device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext1,
    swap_chain: IDXGISwapChain1,
    size: (u32, u32),
    /// Depends on the sizes of the picture and the window.
    converter: Option<Converter>,
    canvas: ID2D1DeviceContext,
    fonts: IDWriteFactory,
}

impl Drop for Renderer {
    /// A window can only have one swap chain, and Direct3D puts off destroying the old
    /// one. This makes it happen now, so that another renderer can take over.
    fn drop(&mut self) {
        // SAFETY: plain method calls.
        unsafe {
            if let Ok(context) = self.device.GetImmediateContext() {
                context.ClearState();
                context.Flush();
            }
        }
    }
}

/// Turns pictures of one size into RGB pictures of the window's size.
struct Converter {
    texture_size: (u32, u32),
    kinds: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl Renderer {
    /// Prepares drawing into `target` with `device`.
    pub fn new(target: Target, device: &ID3D11Device) -> Result<Self> {
        let window = HWND(target.window as *mut _);
        let size = at_least_one(target.size);
        // SAFETY: all arguments are valid for the duration of each call. If the window
        // is gone, creating the swap chain fails.
        unsafe {
            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter: IDXGIAdapter = dxgi_device.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let layout = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                // One on screen, one waiting, one to draw into.
                BufferCount: 3,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swap_chain = factory.CreateSwapChainForHwnd(device, window, &layout, None, None)?;
            factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER)?;

            let drawing: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let canvas = drawing
                .CreateDevice(&dxgi_device)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            Ok(Self {
                device: device.clone(),
                video_device: device.cast()?,
                video_context: device.GetImmediateContext()?.cast()?,
                swap_chain,
                size,
                converter: None,
                canvas,
                fonts: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
            })
        }
    }

    /// The device in use, for a decoder that shares it.
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Follows the window to a new size. Draw again afterwards.
    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        let size = at_least_one(size);
        if size != self.size {
            self.converter = None;
            // SAFETY: nothing refers to the old buffers any more. Zeros keep the number
            // and format of the buffers.
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0,
                    size.0,
                    size.1,
                    Default::default(),
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
            self.size = size;
        }
        Ok(())
    }

    /// Shows a picture as large as fits, with black around it, and buttons above it if
    /// there are any.
    pub fn show_picture(&mut self, picture: &Picture, controls: Option<&Controls>) -> Result<()> {
        self.draw_picture(picture)?;
        if let Some(controls) = controls {
            self.draw_controls(controls)?;
        }
        self.present()
    }

    /// Says that the device sends no picture at the moment.
    pub fn show_paused(&mut self, home: &Frame, controls: Option<&Controls>) -> Result<()> {
        self.draw_paused(home)?;
        if let Some(controls) = controls {
            self.draw_controls(controls)?;
        }
        self.present()
    }

    /// Shows the home screen.
    pub fn show_home(&mut self, frame: &Frame) -> Result<()> {
        self.draw_home(frame)?;
        self.present()
    }

    /// Shows nothing but black.
    pub fn show_black(&mut self) -> Result<()> {
        self.paint(1.0, Language::English, |pen| {
            pen.clear(BLACK);
            Ok(())
        })?;
        self.present()
    }

    fn present(&self) -> Result<()> {
        // SAFETY: plain method call. Also succeeds while the window is hidden.
        unsafe { self.swap_chain.Present(0, DXGI_PRESENT(0)).ok() }
    }

    fn draw_picture(&mut self, picture: &Picture) -> Result<()> {
        let mut layout = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: plain method call.
        unsafe { picture.texture.GetDesc(&mut layout) };
        let texture_size = (layout.Width, layout.Height);
        let converter = match self.converter.take() {
            Some(converter) if converter.texture_size == texture_size => converter,
            _ => self.create_converter(texture_size)?,
        };
        let result = self.convert(&converter, picture);
        self.converter = Some(converter);
        result
    }

    fn create_converter(&self, texture_size: (u32, u32)) -> Result<Converter> {
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: texture_size.0,
            InputHeight: texture_size.1,
            OutputWidth: self.size.0,
            OutputHeight: self.size.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            ..Default::default()
        };
        // SAFETY: all arguments are valid for the duration of each call.
        unsafe {
            let kinds = self.video_device.CreateVideoProcessorEnumerator(&content)?;
            let processor = self.video_device.CreateVideoProcessor(&kinds, 0)?;
            let context = &self.video_context;
            // Drivers may otherwise "improve" the picture: sharpen, brighten, and so on.
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        A: 1.0,
                        ..Default::default()
                    },
                },
            };
            context.VideoProcessorSetOutputBackgroundColor(&processor, false, &black);
            Ok(Converter {
                texture_size,
                kinds,
                processor,
            })
        }
    }

    fn convert(&self, converter: &Converter, picture: &Picture) -> Result<()> {
        let Converter {
            kinds, processor, ..
        } = converter;
        let input_layout = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: picture.index,
                },
            },
        };
        let output_layout = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let colours = picture.colours;
        let space = match (colours.full_range, colours.bt601) {
            (true, false) => DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
            (true, true) => DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601,
            (false, false) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            (false, true) => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
        };
        let destination = fit(picture.size(), self.size);
        // SAFETY: all arguments are valid for the duration of each call. The stream's
        // reference to the input is released after the last use.
        unsafe {
            let back_buffer: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let mut output = None;
            self.video_device.CreateVideoProcessorOutputView(
                &back_buffer,
                kinds,
                &output_layout,
                Some(&mut output),
            )?;
            let mut input = None;
            self.video_device.CreateVideoProcessorInputView(
                &picture.texture,
                kinds,
                &input_layout,
                Some(&mut input),
            )?;

            let context = &self.video_context;
            context.VideoProcessorSetStreamColorSpace1(processor, 0, space);
            context.VideoProcessorSetStreamSourceRect(processor, 0, true, Some(&picture.visible));
            context.VideoProcessorSetStreamDestRect(processor, 0, true, Some(&destination));
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(input),
                ..Default::default()
            }];
            let result = context.VideoProcessorBlt(processor, output.as_ref(), 0, &streams);
            std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            result
        }
    }

    /// Draws with Direct2D, in units of `scale` pixels.
    fn paint(
        &self,
        scale: f32,
        language: Language,
        draw: impl FnOnce(Pen) -> Result<()>,
    ) -> Result<()> {
        let layout = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        // SAFETY: all arguments are valid for the duration of each call. The canvas lets
        // go of the back buffer before this returns, as resizing requires.
        unsafe {
            let surface: IDXGISurface = self.swap_chain.GetBuffer(0)?;
            let bitmap = self
                .canvas
                .CreateBitmapFromDxgiSurface(&surface, Some(&layout))?;
            self.canvas.SetTarget(&bitmap);
            self.canvas.SetDpi(96.0 * scale, 96.0 * scale);
            self.canvas.BeginDraw();
            let drawn = draw(Pen {
                canvas: &self.canvas,
                fonts: &self.fonts,
                language,
                opacity: 1.0,
            });
            let ended = self.canvas.EndDraw(None, None);
            self.canvas.SetTarget(None);
            drawn.and(ended)
        }
    }

    fn draw_home(&self, frame: &Frame) -> Result<()> {
        self.paint(frame.scale, frame.language, |pen| frame.draw(pen))
    }

    /// Draws over what is already there.
    fn draw_controls(&self, controls: &Controls) -> Result<()> {
        let width = self.size.0 as f32 / controls.scale;
        self.paint(controls.scale, controls.language, |pen| {
            controls.draw(pen, width)
        })
    }

    fn draw_paused(&self, home: &Frame) -> Result<()> {
        let size = (
            self.size.0 as f32 / home.scale,
            self.size.1 as f32 / home.scale,
        );
        self.paint(home.scale, home.language, |pen| {
            pen.clear(BLACK);
            controls::draw_paused(pen, size)
        })
    }
}

/// Swap chains cannot be empty, but a minimised window is.
fn at_least_one((width, height): (u32, u32)) -> (u32, u32) {
    (width.max(1), height.max(1))
}

/// The largest centred area with the shape of `inner` that fits into `outer`.
fn fit(inner: (u32, u32), outer: (u32, u32)) -> RECT {
    let (iw, ih) = (u64::from(inner.0.max(1)), u64::from(inner.1.max(1)));
    let (ow, oh) = (u64::from(outer.0), u64::from(outer.1));
    let (width, height) = if iw * oh > ow * ih {
        (ow, (ow * ih + iw / 2) / iw)
    } else {
        ((oh * iw + ih / 2) / ih, oh)
    };
    let (width, height) = (width.max(1), height.max(1));
    let (left, top) = (ow.saturating_sub(width) / 2, oh.saturating_sub(height) / 2);
    RECT {
        left: left as i32,
        top: top as i32,
        right: (left + width) as i32,
        bottom: (top + height) as i32,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use dimenshare_decoder::{Decoder, annexb, create_device};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_DESC,
        D3D11_QUERY_EVENT, D3D11_USAGE_STAGING,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
    };

    use windows::core::w;

    use super::*;
    use crate::controls::Control;
    use crate::home::{Button, Network, Problem, Status};

    /// Red and green above, blue and grey below. 320x240, full range.
    const COLOURS: &[u8] = include_bytes!("../../decoder/tests/fixtures/colours.h264");

    struct HiddenWindow(HWND);

    impl HiddenWindow {
        fn renderer(size: (u32, u32)) -> (Self, Renderer) {
            // SAFETY: a plain window of a class that always exists.
            let window = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("test"),
                    WS_POPUP,
                    0,
                    0,
                    size.0 as i32,
                    size.1 as i32,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .unwrap();
            let target = Target {
                window: window.0 as isize,
                size,
            };
            let renderer = Renderer::new(target, &create_device().unwrap()).unwrap();
            (Self(window), renderer)
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            // SAFETY: created by the same thread, and not used afterwards.
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    /// The pixels about to be shown, row by row, as red, green, blue.
    fn capture(renderer: &Renderer) -> Vec<[u8; 3]> {
        // SAFETY: the copy has the layout that Windows reports for the buffer, and is only
        // read while it is mapped, within its rows.
        unsafe {
            let buffer: ID3D11Texture2D = renderer.swap_chain.GetBuffer(0).unwrap();
            let mut layout = D3D11_TEXTURE2D_DESC::default();
            buffer.GetDesc(&mut layout);
            layout.Usage = D3D11_USAGE_STAGING;
            layout.BindFlags = 0;
            layout.MiscFlags = 0;
            layout.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy: Option<ID3D11Texture2D> = None;
            renderer
                .device
                .CreateTexture2D(&layout, None, Some(&mut copy))
                .unwrap();
            let copy = copy.unwrap();
            let context = renderer.device.GetImmediateContext().unwrap();
            context.CopyResource(&copy, &buffer);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let pixels = (0..layout.Height as usize)
                .flat_map(|row| {
                    let start = mapped
                        .pData
                        .cast::<u8>()
                        .add(row * mapped.RowPitch as usize);
                    std::slice::from_raw_parts(start.cast::<[u8; 4]>(), layout.Width as usize)
                })
                .map(|&[b, g, r, _]| [r, g, b])
                .collect();
            context.Unmap(&copy, 0);
            pixels
        }
    }

    #[test]
    fn pictures_keep_their_shape_and_colours() {
        // Twice as wide as needed, so there is black on both sides. The second size
        // tests resizing, with black above and below.
        let (_window, mut renderer) = HiddenWindow::renderer((640, 240));
        let mut decoder = Decoder::new(renderer.device()).unwrap();
        let (data, _) = annexb::pictures(COLOURS)[0];
        let picture = &decoder.decode(data, Duration::ZERO).unwrap()[0];

        for size in [(640, 240), (320, 480)] {
            renderer.resize(size).unwrap();
            renderer.draw_picture(picture).unwrap();
            let pixels = capture(&renderer);
            let (left, top) = ((size.0 - 320) / 2, (size.1 - 240) / 2);
            let at = |x: u32, y: u32| pixels[(y * size.0 + x) as usize];
            for (x, y, expected) in [
                (left + 80, top + 60, [255, 0, 0]),
                (left + 240, top + 60, [0, 255, 0]),
                (left + 80, top + 180, [0, 0, 255]),
                (left + 240, top + 180, [128, 128, 128]),
                (0, 0, [0, 0, 0]),
                (size.0 - 1, size.1 - 1, [0, 0, 0]),
            ] {
                let actual = at(x, y);
                let close = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 4);
                assert!(close, "{size:?} at {x},{y}: {actual:?}, not {expected:?}");
            }
            renderer.present().unwrap();
        }
    }

    #[test]
    fn a_second_renderer_can_take_over_the_window() {
        let (window, mut renderer) = HiddenWindow::renderer((640, 480));
        renderer.show_black().unwrap();
        drop(renderer);
        let target = Target {
            window: window.0.0 as isize,
            size: (640, 480),
        };
        let mut renderer = Renderer::new(target, &create_device().unwrap()).unwrap();
        renderer.show_black().unwrap();
    }

    #[test]
    fn fits_pictures_into_windows() {
        let edges = |r: RECT| (r.left, r.top, r.right, r.bottom);
        assert_eq!(edges(fit((4, 3), (1920, 1080))), (240, 0, 1680, 1080));
        assert_eq!(edges(fit((3, 4), (1920, 1080))), (555, 0, 1365, 1080));
        assert_eq!(edges(fit((1920, 1080), (1920, 1080))), (0, 0, 1920, 1080));
        assert_eq!(edges(fit((1920, 1080), (1000, 1000))), (0, 218, 1000, 781));
        assert_eq!(edges(fit((5000, 1), (1, 1))), (0, 0, 1, 1));
    }

    fn frame(status: Status, language: Language, scale: f32) -> Frame {
        Frame {
            name: "Dimenshare".into(),
            network: Some(Network {
                address: [192, 168, 1, 20].into(),
                prefix: 24,
            }),
            firewall: None,
            status,
            language,
            editing: None,
            help: false,
            hover: None,
            focus: None,
            scale,
        }
    }

    #[test]
    fn home_draws_in_every_state() {
        let (_window, mut renderer) = HiddenWindow::renderer((960, 600));
        for language in [Language::Thai, Language::English] {
            let mut last = capture(&renderer);
            for status in [
                Status::Starting,
                Status::Ready,
                Status::Connecting("iPad".into()),
                Status::Problem(Problem::NoNetwork),
            ] {
                renderer.draw_home(&frame(status, language, 1.0)).unwrap();
                let now = capture(&renderer);
                assert!(now != last, "each state must look different");
                last = now;
            }
            renderer.show_black().unwrap();
        }
    }

    fn controls(language: Language, scale: f32) -> Controls {
        Controls {
            device: "iPad (34)".into(),
            language,
            hover: None,
            pinned: false,
            full_screen: false,
            opacity: 1.0,
            scale,
        }
    }

    #[test]
    fn controls_cover_only_a_part_of_the_picture() {
        let size = (640, 480);
        let (_window, mut renderer) = HiddenWindow::renderer(size);
        let mut decoder = Decoder::new(renderer.device()).unwrap();
        let (data, _) = annexb::pictures(COLOURS)[0];
        let picture = &decoder.decode(data, Duration::ZERO).unwrap()[0];
        let mut with = |controls: Option<&Controls>| {
            renderer.draw_picture(picture).unwrap();
            if let Some(controls) = controls {
                renderer.draw_controls(controls).unwrap();
            }
            capture(&renderer)
        };

        let plain = with(None);
        let mut shown = controls(Language::Thai, 1.0);
        let covered = with(Some(&shown));
        let below = (100 * size.0) as usize;
        assert!(covered[..below] != plain[..below]);
        assert!(covered[below..] == plain[below..]);

        shown.opacity = 0.0;
        assert!(with(Some(&shown)) == plain, "invisible, but changes pixels");
    }

    /// Prints how long it takes until a picture is ready for the monitor, including the
    /// work of the graphics card.
    #[test]
    #[ignore = "a measurement, not a test; needs an H.264 file in DIMENSHARE_CLIP"]
    fn measure() {
        let clip = std::fs::read(std::env::var_os("DIMENSHARE_CLIP").unwrap()).unwrap();
        let (_window, mut renderer) = HiddenWindow::renderer((1920, 1080));
        let mut decoder = Decoder::new(renderer.device()).unwrap();
        // SAFETY: only asks the device for an object that it always has.
        let context = unsafe { renderer.device.GetImmediateContext() }.unwrap();
        let layout = D3D11_QUERY_DESC {
            Query: D3D11_QUERY_EVENT,
            MiscFlags: 0,
        };
        let mut done = None;
        // SAFETY: both references are valid during the call.
        unsafe { renderer.device.CreateQuery(&layout, Some(&mut done)) }.unwrap();
        let done = done.unwrap();

        let mut times = Vec::new();
        for (data, _) in annexb::pictures(&clip) {
            // As at 60 pictures per second, when the graphics card idles in between.
            std::thread::sleep(Duration::from_millis(10));
            let start = std::time::Instant::now();
            let picture = decoder.decode(data, Duration::ZERO).unwrap().pop().unwrap();
            renderer.draw_picture(&picture).unwrap();
            // SAFETY: this kind of query answers with a BOOL, which has four bytes.
            unsafe {
                context.End(&done);
                let mut finished = windows::core::BOOL(0);
                while !finished.as_bool() {
                    let target = (&raw mut finished).cast();
                    let _ = context.GetData(&done, Some(target), 4, 0);
                }
            }
            times.push(start.elapsed());
            renderer.present().unwrap();
        }
        println!("first {:.1?}", times[0]);
        times.sort_unstable();
        let at = |share: f64| times[(times.len() as f64 * share) as usize];
        println!(
            "{} pictures: median {:.2?}, 99% {:.2?}, worst {:.2?}",
            times.len(),
            at(0.5),
            at(0.99),
            times[times.len() - 1]
        );
    }

    /// Writes pictures of every screen to the folder in DIMENSHARE_SHOTS.
    #[test]
    #[ignore = "for looking at, not a test; needs a folder in DIMENSHARE_SHOTS"]
    fn screenshots() {
        let folder = std::path::PathBuf::from(std::env::var_os("DIMENSHARE_SHOTS").unwrap());
        let save = |renderer: &Renderer, name: &str| {
            let (width, height) = renderer.size;
            let mut file = format!("P6 {width} {height} 255\n").into_bytes();
            file.extend(capture(renderer).into_flattened());
            std::fs::write(folder.join(format!("{name}.ppm")), file).unwrap();
        };
        let (_window, mut renderer) = HiddenWindow::renderer((1440, 900));
        let long = "Somchai's iPad Pro 13 นิ้ว ห้องนั่งเล่น ชั้นสอง ฝั่งซ้าย";
        for language in [Language::Thai, Language::English] {
            let code = language.code();
            let ready = frame(Status::Ready, language, 1.5);
            let with = |change: &dyn Fn(&mut Frame)| {
                let mut frame = ready.clone();
                change(&mut frame);
                frame
            };
            for (name, frame) in [
                ("ready", ready.clone()),
                (
                    "typing",
                    with(&|frame| {
                        frame.editing = Some("ทีวีห้องนั่งเล่น".into());
                        frame.focus = Some(Button::Save);
                    }),
                ),
                (
                    "long-typing",
                    with(&|frame| frame.editing = Some(long.into())),
                ),
                (
                    "long-name",
                    with(&|frame| {
                        frame.name = long.into();
                        frame.hover = Some(Button::Rename);
                        frame.focus = Some(Button::Help);
                    }),
                ),
                (
                    "help",
                    with(&|frame| {
                        frame.help = true;
                        frame.hover = Some(Button::Back);
                    }),
                ),
                ("starting", with(&|frame| frame.status = Status::Starting)),
                (
                    "connecting",
                    with(&|frame| frame.status = Status::Connecting(long.into())),
                ),
                (
                    "port",
                    with(&|frame| frame.status = Status::Problem(Problem::PortInUse(7000))),
                ),
                (
                    "network",
                    with(&|frame| frame.status = Status::Problem(Problem::NoNetwork)),
                ),
                (
                    "firewall",
                    with(&|frame| frame.status = Status::Problem(Problem::Firewall)),
                ),
                (
                    "firewall-locked",
                    with(&|frame| frame.status = Status::Problem(Problem::FirewallLocked)),
                ),
                (
                    "help-firewall",
                    with(&|frame| {
                        frame.help = true;
                        frame.firewall = Some("Norton 360".into());
                    }),
                ),
            ] {
                renderer.draw_home(&frame).unwrap();
                save(&renderer, &format!("{name}-{code}"));
            }
            renderer.draw_paused(&ready).unwrap();
            renderer.draw_controls(&controls(language, 1.5)).unwrap();
            save(&renderer, &format!("paused-{code}"));
        }

        let mut decoder = Decoder::new(renderer.device()).unwrap();
        let (data, _) = annexb::pictures(COLOURS)[0];
        let picture = &decoder.decode(data, Duration::ZERO).unwrap()[0];
        for (name, width, hover, pinned) in [
            ("plain", 1440, None, false),
            ("pinned", 1440, Some(Control::FullScreen), true),
            ("stop", 700, Some(Control::Stop), false),
            ("narrow", 450, Some(Control::Pin), false),
        ] {
            renderer.resize((width, 900)).unwrap();
            renderer.draw_picture(picture).unwrap();
            let mut controls = controls(Language::Thai, 1.5);
            controls.hover = hover;
            controls.pinned = pinned;
            renderer.draw_controls(&controls).unwrap();
            save(&renderer, &format!("controls-{name}"));
        }
    }
}
