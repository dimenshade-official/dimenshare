//! Shapes, text and icons, drawn with Direct2D.

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F, D2D1_GRADIENT_STOP};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
    D2D1_COLOR_SPACE_SRGB, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_EXTEND_MODE_CLAMP,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    D2D1_ROUNDED_RECT, ID2D1Brush, ID2D1DeviceContext, ID2D1GradientStopCollection1,
    ID2D1LinearGradientBrush, ID2D1RadialGradientBrush, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

use crate::home::Language;

pub(crate) const BLACK: u32 = 0x000000;
/// Black with some red in it, where the light falls.
pub(crate) const EMBER: u32 = 0x1F0508;
pub(crate) const CARD: u32 = 0x151012;
pub(crate) const RAISED: u32 = 0x211A1C;
pub(crate) const LIFTED: u32 = 0x352A2D;
/// Outlines of cards and buttons.
pub(crate) const EDGE: u32 = 0x3A2F32;
pub(crate) const WHITE: u32 = 0xFFFFFF;
pub(crate) const TEXT: u32 = 0xFAFAFA;
pub(crate) const QUIET: u32 = 0xA9A3A5;
pub(crate) const RED: u32 = 0xEF233C;
/// Behind white text, which is easier to read on it than on [`RED`].
pub(crate) const DEEP_RED: u32 = 0xD91E36;
pub(crate) const GREEN: u32 = 0x34D399;
pub(crate) const AMBER: u32 = 0xFBBF24;

/// Left, top, right, bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect(pub f32, pub f32, pub f32, pub f32);

impl Rect {
    pub fn contains(self, (x, y): (f32, f32)) -> bool {
        (self.0..self.2).contains(&x) && (self.1..self.3).contains(&y)
    }

    /// Larger by `by` on every side, or smaller if it is negative.
    pub fn grown(self, by: f32) -> Self {
        Self(self.0 - by, self.1 - by, self.2 + by, self.3 + by)
    }

    /// A square around a point.
    pub fn around((x, y): (f32, f32), size: f32) -> Self {
        Self(x, y, x, y).grown(size / 2.0)
    }

    pub fn middle(self) -> (f32, f32) {
        ((self.0 + self.2) / 2.0, (self.1 + self.3) / 2.0)
    }
}

/// Pictures from the icon font that comes with Windows 10 and 11.
#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Wifi,
    Down,
    Edit,
    Help,
    Back,
    Check,
    Info,
    Pin,
    Unpin,
    Minimise,
    FullScreen,
    Window,
}

impl Icon {
    fn glyph(self) -> &'static str {
        match self {
            Self::Wifi => "\u{E701}",
            Self::Down => "\u{E74B}",
            Self::Edit => "\u{E70F}",
            Self::Help => "\u{E897}",
            Self::Back => "\u{E72B}",
            Self::Check => "\u{E73E}",
            Self::Info => "\u{E946}",
            Self::Pin => "\u{E718}",
            Self::Unpin => "\u{E77A}",
            Self::Minimise => "\u{E921}",
            Self::FullScreen => "\u{E740}",
            Self::Window => "\u{E73F}",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Align {
    /// At the left, in the middle of the height.
    Left,
    /// At the left, from the top down, on several lines if needed.
    Top,
    Centre,
    Right,
}

/// Size, weight and colour of a text.
#[derive(Clone, Copy)]
pub(crate) struct Style(pub f32, pub i32, pub u32);

#[derive(Clone, Copy)]
pub(crate) struct Pen<'a> {
    pub canvas: &'a ID2D1DeviceContext,
    pub fonts: &'a IDWriteFactory,
    pub language: Language,
    /// 0 draws nothing, 1 covers what is below.
    pub opacity: f32,
}

impl Pen<'_> {
    /// The same pen, but more transparent.
    pub fn faded(self, opacity: f32) -> Self {
        Self {
            opacity: self.opacity * opacity,
            ..self
        }
    }

    /// Paints over everything.
    pub fn clear(&self, rgb: u32) {
        // SAFETY: plain method call.
        unsafe { self.canvas.Clear(Some(&colour(rgb, 1.0))) };
    }

    pub fn fill(&self, area: Rect, radius: f32, rgb: u32) -> Result<()> {
        let brush = self.brush(rgb)?;
        // SAFETY: plain method call with valid arguments.
        unsafe {
            self.canvas
                .FillRoundedRectangle(&rounded(area, radius), &brush);
        }
        Ok(())
    }

    /// Fills an area with a colour that turns into another one towards its bottom.
    pub fn shade(&self, area: Rect, top: u32, bottom: u32) -> Result<()> {
        let brush = self.downwards(area, top, bottom)?;
        // SAFETY: plain method call with valid arguments.
        unsafe { self.canvas.FillRectangle(&rectangle(area), &brush) };
        Ok(())
    }

    /// Light that gets weaker with the distance from `middle`.
    pub fn glow(&self, middle: (f32, f32), radius: f32, rgb: u32, strength: f32) -> Result<()> {
        let brush = self.light(middle, radius, rgb, strength)?;
        let area = rectangle(Rect::around(middle, radius * 2.0));
        // SAFETY: plain method call with valid arguments.
        unsafe { self.canvas.FillRectangle(&area, &brush) };
        Ok(())
    }

    /// Fine crossing lines that vanish with the distance from `middle`.
    pub fn grid(&self, middle: (f32, f32), radius: f32) -> Result<()> {
        const GAP: f32 = 40.0;
        let brush = self.light(middle, radius, WHITE, 0.1)?;
        let Rect(left, top, right, bottom) = Rect::around(middle, radius * 2.0);
        let across = (0..).map(|n| (n as f32 + 0.5) * GAP);
        let down = across.clone();
        let columns = across
            .take_while(|x| *x < right)
            .map(|x| Rect(x, top, x + 1.0, bottom));
        let rows = down
            .take_while(|y| *y < bottom)
            .map(|y| Rect(left, y, right, y + 1.0));
        for line in columns.chain(rows) {
            // SAFETY: plain method call with valid arguments.
            unsafe { self.canvas.FillRectangle(&rectangle(line), &brush) };
        }
        Ok(())
    }

    /// A line along the inside of `area`.
    pub fn outline(&self, area: Rect, radius: f32, rgb: u32, width: f32) -> Result<()> {
        let brush = self.brush(rgb)?;
        let half = width / 2.0;
        let line = rounded(area.grown(-half), radius - half);
        // SAFETY: plain method call with valid arguments.
        unsafe {
            self.canvas.DrawRoundedRectangle(&line, &brush, width, None);
        }
        Ok(())
    }

    pub fn icon(&self, area: Rect, icon: Icon, size: f32, rgb: u32) -> Result<()> {
        let format = self.format_with(w!("Segoe MDL2 Assets"), size, 400)?;
        self.write(
            area,
            icon.glyph(),
            &format,
            &self.brush(rgb)?.into(),
            Align::Centre,
        )
    }

    /// A line of large text at the left, white at the top and grey at the bottom.
    pub fn headline(&self, area: Rect, text: &str) -> Result<()> {
        const SIZE: f32 = 32.0;
        let middle = area.middle().1;
        let line = Rect(area.0, middle - SIZE / 2.0, area.2, middle + SIZE / 2.0);
        let brush = self.downwards(line, WHITE, 0x97_8F92)?;
        self.write(
            area,
            text,
            &self.format(SIZE, 700)?,
            &brush.into(),
            Align::Left,
        )
    }

    pub fn text(&self, area: Rect, text: &str, style: Style, align: Align) -> Result<()> {
        let Style(size, weight, rgb) = style;
        self.write(
            area,
            text,
            &self.format(size, weight)?,
            &self.brush(rgb)?.into(),
            align,
        )
    }

    fn write(
        &self,
        area: Rect,
        text: &str,
        format: &IDWriteTextFormat,
        brush: &ID2D1Brush,
        align: Align,
    ) -> Result<()> {
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: plain method calls with valid arguments.
        unsafe {
            format.SetTextAlignment(match align {
                Align::Left | Align::Top => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Centre => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            if !matches!(align, Align::Top) {
                // One line. If it is too long, it ends in an ellipsis.
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                if !matches!(align, Align::Right) {
                    let ellipsis = self.fonts.CreateEllipsisTrimmingSign(format)?;
                    format.SetTrimming(&trimming, &ellipsis)?;
                }
            }
            format.SetParagraphAlignment(match align {
                Align::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                _ => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            })?;
            self.canvas.DrawText(
                &text,
                format,
                &rectangle(area),
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        Ok(())
    }

    /// Width of a single line, including spaces at its end.
    pub fn width(&self, text: &str, size: f32, weight: i32) -> Result<f32> {
        let format = self.format(size, weight)?;
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut measured = Default::default();
        // SAFETY: plain method calls with valid arguments.
        unsafe {
            self.fonts
                .CreateTextLayout(&text, &format, f32::MAX, f32::MAX)?
                .GetMetrics(&mut measured)?;
        }
        Ok(measured.widthIncludingTrailingWhitespace)
    }

    fn brush(&self, rgb: u32) -> Result<ID2D1SolidColorBrush> {
        // SAFETY: plain method call with a valid colour.
        unsafe {
            self.canvas
                .CreateSolidColorBrush(&colour(rgb, self.opacity), None)
        }
    }

    /// Goes from one colour to another between the top and the bottom of an area.
    fn downwards(&self, area: Rect, top: u32, bottom: u32) -> Result<ID2D1LinearGradientBrush> {
        let mut place = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES::default();
        place.startPoint.y = area.1;
        place.endPoint.y = area.3;
        let stops = self.stops(colour(top, self.opacity), colour(bottom, self.opacity))?;
        // SAFETY: plain method call with valid arguments.
        unsafe { self.canvas.CreateLinearGradientBrush(&place, None, &stops) }
    }

    /// Goes from a colour in the middle to nothing at the radius.
    fn light(
        &self,
        middle: (f32, f32),
        radius: f32,
        rgb: u32,
        strength: f32,
    ) -> Result<ID2D1RadialGradientBrush> {
        let mut place = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            radiusX: radius,
            radiusY: radius,
            ..Default::default()
        };
        (place.center.x, place.center.y) = middle;
        let stops = self.stops(colour(rgb, self.opacity * strength), colour(rgb, 0.0))?;
        // SAFETY: plain method call with valid arguments.
        unsafe { self.canvas.CreateRadialGradientBrush(&place, None, &stops) }
    }

    fn stops(&self, from: D2D1_COLOR_F, to: D2D1_COLOR_F) -> Result<ID2D1GradientStopCollection1> {
        let stop = |position, color| D2D1_GRADIENT_STOP { position, color };
        // SAFETY: plain method call with valid arguments.
        unsafe {
            self.canvas.CreateGradientStopCollection(
                &[stop(0.0, from), stop(1.0, to)],
                D2D1_COLOR_SPACE_SRGB,
                D2D1_COLOR_SPACE_SRGB,
                D2D1_BUFFER_PRECISION_8BPC_UNORM,
                D2D1_EXTEND_MODE_CLAMP,
                D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
            )
        }
    }

    fn format(&self, size: f32, weight: i32) -> Result<IDWriteTextFormat> {
        // Leelawadee UI is the Thai companion of Segoe UI. Characters that a font lacks
        // come from others automatically.
        let font = match self.language {
            Language::Thai => w!("Leelawadee UI"),
            Language::English => w!("Segoe UI"),
        };
        self.format_with(font, size, weight)
    }

    fn format_with(&self, font: PCWSTR, size: f32, weight: i32) -> Result<IDWriteTextFormat> {
        let locale = HSTRING::from(match self.language {
            Language::Thai => "th-TH",
            Language::English => "en-US",
        });
        // SAFETY: plain method call with valid arguments.
        unsafe {
            self.fonts.CreateTextFormat(
                font,
                None,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &locale,
            )
        }
    }
}

fn colour(rgb: u32, opacity: f32) -> D2D1_COLOR_F {
    let part = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F {
        r: part(16),
        g: part(8),
        b: part(0),
        a: opacity,
    }
}

fn rectangle(Rect(left, top, right, bottom): Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn rounded(area: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rectangle(area),
        radiusX: radius,
        radiusY: radius,
    }
}
