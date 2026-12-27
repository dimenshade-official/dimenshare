//! The buttons over a mirrored picture. They appear when the mouse moves and fade away
//! when it rests.

use windows::core::Result;

use crate::home::Language;
use crate::pen::{
    Align, BLACK, DEEP_RED, DEEP_VIOLET, Icon, LIFTED, Pen, RED, Rect, Style, TEXT, WHITE,
};

/// Something to click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Pin,
    Minimise,
    FullScreen,
    Stop,
}

/// Everything needed to draw the buttons once.
#[derive(Debug, Clone)]
pub struct Controls {
    /// Name of the mirrored device.
    pub(crate) device: String,
    pub(crate) language: Language,
    pub(crate) hover: Option<Control>,
    /// The window stays above all others.
    pub(crate) pinned: bool,
    pub(crate) full_screen: bool,
    /// From 0 to 1.
    pub(crate) opacity: f32,
    /// Pixels per unit.
    pub(crate) scale: f32,
}

/// Distance from the window's edges. More than the width of the edges that resize it.
const MARGIN: f32 = 14.0;
const HEIGHT: f32 = 44.0;
/// Makes the ends of a button half circles.
const ROUND: f32 = HEIGHT / 2.0;
const STOP_WIDTH: f32 = 116.0;
/// Smallest window that has room for all buttons.
pub(crate) const MIN_WINDOW: (f32, f32) = (300.0, 200.0);

/// Where the buttons are in a window of this width.
pub(crate) fn buttons(width: f32) -> [(Control, Rect); 4] {
    let (top, bottom) = (MARGIN, MARGIN + HEIGHT);
    let stop = Rect(width - MARGIN - STOP_WIDTH, top, width - MARGIN, bottom);
    let small = |from_right: f32| {
        let right = stop.0 - 8.0 - HEIGHT * from_right;
        Rect(right - HEIGHT, top, right, bottom)
    };
    [
        (Control::Pin, small(2.0)),
        (Control::Minimise, small(1.0)),
        (Control::FullScreen, small(0.0)),
        (Control::Stop, stop),
    ]
}

pub(crate) fn control_at(point: (f32, f32), width: f32) -> Option<Control> {
    buttons(width)
        .into_iter()
        .find_map(|(control, area)| area.contains(point).then_some(control))
}

impl Controls {
    fn describe(&self, control: Control) -> &'static str {
        let thai = self.language == Language::Thai;
        match (control, thai) {
            (Control::Pin, true) if self.pinned => "เลิกปักหมุด",
            (Control::Pin, false) if self.pinned => "Unpin",
            (Control::Pin, true) => "อยู่เหนือหน้าต่างอื่นเสมอ",
            (Control::Pin, false) => "Keep above other windows",
            (Control::Minimise, true) => "ย่อหน้าต่าง",
            (Control::Minimise, false) => "Minimise",
            (Control::FullScreen, true) if self.full_screen => "ออกจากเต็มจอ (Esc)",
            (Control::FullScreen, false) if self.full_screen => "Leave full screen (Esc)",
            (Control::FullScreen, true) => "เต็มจอ (ดับเบิลคลิก)",
            (Control::FullScreen, false) => "Full screen (double-click)",
            (Control::Stop, true) => "หยุดฉาย",
            (Control::Stop, false) => "Stop",
        }
    }

    /// Draws them into a window of this width.
    pub(crate) fn draw(&self, pen: Pen, width: f32) -> Result<()> {
        let pen = pen.faded(self.opacity);
        let buttons = buttons(width);
        let (first, last_small, stop) = (buttons[0].1, buttons[2].1, buttons[3].1);

        plate(pen, Rect(first.0, first.1, last_small.2, first.3), ROUND)?;
        plate(pen, stop, ROUND)?;
        for (control, area) in buttons {
            match control {
                Control::Stop => self.draw_stop(pen, area)?,
                _ => self.draw_small(pen, control, area)?,
            }
        }
        self.draw_device(pen, first)?;
        let hovered = buttons
            .into_iter()
            .find(|(control, _)| self.hover == Some(*control) && *control != Control::Stop);
        if let Some((control, area)) = hovered {
            self.draw_hint(pen, control, area, width)?;
        }
        Ok(())
    }

    /// The button that stops mirroring, which has a label.
    fn draw_stop(&self, pen: Pen, area: Rect) -> Result<()> {
        let mut square_colour = RED;
        if self.hover == Some(Control::Stop) {
            pen.fill(area, ROUND, DEEP_RED)?;
            square_colour = WHITE;
        }
        let square = Rect::around((area.0 + 25.0, area.middle().1), 12.0);
        pen.fill(square, 3.0, square_colour)?;
        let label = Rect(area.0 + 40.0, area.1, area.2 - 6.0, area.3);
        let text = self.describe(Control::Stop);
        pen.text(label, text, Style(15.0, 600, TEXT), Align::Left)
    }

    /// One of the buttons that only have an icon.
    fn draw_small(&self, pen: Pen, control: Control, area: Rect) -> Result<()> {
        let icon = match control {
            Control::Pin if self.pinned => Icon::Unpin,
            Control::Pin => Icon::Pin,
            Control::Minimise => Icon::Minimise,
            Control::FullScreen if self.full_screen => Icon::Window,
            Control::FullScreen => Icon::FullScreen,
            Control::Stop => return Ok(()),
        };
        let back = if control == Control::Pin && self.pinned {
            Some(DEEP_VIOLET)
        } else {
            (self.hover == Some(control)).then_some(LIFTED)
        };
        if let Some(back) = back {
            pen.fill(area.grown(-4.0), ROUND - 4.0, back)?;
        }
        pen.icon(area, icon, 16.0, TEXT)
    }

    /// The device's name left of the first button, if there is room for a useful part of it.
    fn draw_device(&self, pen: Pen, first: Rect) -> Result<()> {
        let room = first.0 - 10.0 - MARGIN;
        if room <= 120.0 {
            return Ok(());
        }
        let needed = pen.width(&self.device, 15.0, 600)? + 38.0;
        let tag = Rect(MARGIN, first.1, MARGIN + needed.min(room), first.3);
        plate(pen, tag, ROUND)?;
        let label = Rect(tag.0 + 18.0, tag.1, tag.2 - 18.0, tag.3);
        pen.text(label, &self.device, Style(15.0, 600, TEXT), Align::Left)
    }

    /// What the button under the mouse does.
    fn draw_hint(&self, pen: Pen, control: Control, area: Rect, width: f32) -> Result<()> {
        let text = self.describe(control);
        let needed = pen.width(text, 14.0, 400)? + 24.0;
        let left = (area.middle().0 - needed / 2.0)
            .min(width - MARGIN - needed)
            .max(6.0);
        let tip = Rect(left, area.3 + 8.0, left + needed, area.3 + 40.0);
        plate(pen, tip, 16.0)?;
        pen.text(tip, text, Style(14.0, 400, TEXT), Align::Centre)
    }
}

/// Dark glass with a thin bright edge, to stand out from any picture.
fn plate(pen: Pen, area: Rect, round: f32) -> Result<()> {
    pen.faded(0.82).fill(area, round, BLACK)?;
    pen.faded(0.22).outline(area, round, WHITE, 1.0)
}

/// What a window says while the device sends no picture.
pub(crate) fn draw_paused(pen: Pen, (width, height): (f32, f32)) -> Result<()> {
    let (title, detail) = match pen.language {
        Language::Thai => ("ภาพหยุดชั่วคราว", "จะกลับมาเองเมื่ออุปกรณ์ส่งภาพอีกครั้ง"),
        Language::English => ("Paused", "Continues when the device sends pictures again"),
    };
    let middle = height / 2.0;
    let line = |top, bottom| Rect(16.0, middle + top, width - 16.0, middle + bottom);
    pen.text(
        line(-40.0, 0.0),
        title,
        Style(26.0, 600, TEXT),
        Align::Centre,
    )?;
    let quiet = Style(16.0, 400, crate::pen::QUIET);
    pen.text(line(4.0, 32.0), detail, quiet, Align::Centre)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_was_clicked() {
        for width in [MIN_WINDOW.0, 1300.0] {
            for (control, area) in buttons(width) {
                assert!(area.0 >= MARGIN, "{control:?} is cut off at {width}");
                assert_eq!(control_at(area.middle(), width), Some(control));
            }
            assert_eq!(control_at((width / 2.0, 150.0), width), None);
        }
    }
}
