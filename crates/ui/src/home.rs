//! The screen shown while nothing is mirrored. A drawing of an iPad on the left shows
//! where to tap, and its numbers match the steps on the right.
//!
//! Clicks and keys are in `window`.

use std::net::Ipv4Addr;

use windows::core::Result;

use crate::pen::{
    AMBER, Align, BLACK, CARD, DEEP_VIOLET, DUSK, EDGE, GREEN, Icon, LIFTED, Pen, QUIET, RAISED,
    RED, Rect, Style, TEXT, VIOLET, WHITE,
};

/// Size of the window's content, before scaling for the monitor.
pub(crate) const SIZE: (f32, f32) = (960.0, 600.0);

/// Language of the window's texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// Thai.
    Thai,
    /// English.
    English,
}

impl Language {
    /// The code to store in settings.
    pub fn code(self) -> &'static str {
        match self {
            Self::Thai => "th",
            Self::English => "en",
        }
    }

    /// Understands `th`, `en`, and longer forms such as `th-TH`.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.get(..2)?.to_ascii_lowercase().as_str() {
            "th" => Some(Self::Thai),
            "en" => Some(Self::English),
            _ => None,
        }
    }

    pub(crate) fn other(self) -> Self {
        match self {
            Self::Thai => Self::English,
            Self::English => Self::Thai,
        }
    }

    fn pick<T>(self, thai: T, english: T) -> T {
        match self {
            Self::Thai => thai,
            Self::English => english,
        }
    }
}

/// What the receiver is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not on the network yet.
    Starting,
    /// Devices can see the receiver.
    Ready,
    /// The named device has connected and will send pictures.
    Connecting(String),
    /// Something the user should know about.
    Problem(Problem),
}

/// Why it does not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Another program uses the TCP port.
    PortInUse(u16),
    /// No network adapter to advertise on.
    NoNetwork,
    /// Windows Firewall blocks devices, and the program can change that.
    Firewall,
    /// Windows Firewall blocks everything, and only the user can change that.
    FirewallLocked,
    /// The network part failed for another reason.
    Network(String),
    /// Pictures arrive but cannot be shown.
    Video(String),
}

/// This PC's place in the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    /// Its address.
    pub address: Ipv4Addr,
    /// How many bits at the start are the same for every device on the network.
    pub prefix: u8,
}

impl Network {
    /// How the address of every device on this network begins, such as `192.168.1.`.
    fn beginning(self) -> String {
        self.address
            .octets()
            .iter()
            .take(usize::from(self.prefix / 8).min(3))
            .map(|part| format!("{part}."))
            .collect()
    }
}

/// Something to click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Button {
    Language,
    Rename,
    Save,
    Cancel,
    Help,
    Back,
    Allow,
    Skip,
}

/// Everything needed to draw the home screen once.
#[derive(Debug, Clone)]
pub struct Frame {
    pub(crate) name: String,
    pub(crate) network: Option<Network>,
    /// A firewall besides the one in Windows.
    pub(crate) firewall: Option<String>,
    pub(crate) status: Status,
    pub(crate) language: Language,
    /// The new name while the user types it.
    pub(crate) editing: Option<String>,
    /// Shows what to do if the iPad does not list the name.
    pub(crate) help: bool,
    pub(crate) hover: Option<Button>,
    /// The button that the keyboard would press.
    pub(crate) focus: Option<Button>,
    /// Pixels per unit of [`SIZE`].
    pub(crate) scale: f32,
}

#[derive(PartialEq, Eq)]
enum View {
    Steps,
    Help,
    Problem,
}

const LEFT: f32 = 448.0;
const RIGHT: f32 = SIZE.0 - 48.0;
/// Where the texts of numbered steps begin.
const INDENT: f32 = LEFT + 46.0;

const ALL: Rect = Rect(0.0, 0.0, SIZE.0, SIZE.1);
const IPAD: Rect = Rect(50.0, 92.0, 350.0, 508.0);
const LANGUAGE: Rect = Rect(RIGHT - 88.0, 26.0, RIGHT, 60.0);
const DOT: Rect = Rect(LEFT, 98.0, LEFT + 14.0, 112.0);
const HEADLINE: Rect = Rect(LEFT + 28.0, 78.0, RIGHT, 132.0);
const DETAIL: Rect = Rect(LEFT + 28.0, 130.0, RIGHT, 158.0);
const EXPLANATION: Rect = Rect(LEFT + 28.0, 140.0, RIGHT, 420.0);
const NAME: Rect = Rect(INDENT, 390.0, RIGHT, 446.0);
const SAVE: Rect = Rect(INDENT, 458.0, INDENT + 112.0, 496.0);
const CANCEL: Rect = Rect(SAVE.2 + 10.0, SAVE.1, SAVE.2 + 110.0, SAVE.3);
const FOOT: Rect = Rect(LEFT, 530.0, LEFT + 184.0, 568.0);
const BACK: Rect = Rect(LEFT, 530.0, LEFT + 120.0, 568.0);
const ALLOW: Rect = Rect(LEFT + 28.0, 346.0, LEFT + 168.0, 388.0);
const SKIP: Rect = Rect(ALLOW.2 + 10.0, ALLOW.1, ALLOW.2 + 150.0, ALLOW.3);
/// Where [`SKIP`] is if there is nothing to allow.
const SKIP_ALONE: Rect = Rect(ALLOW.0, ALLOW.1, ALLOW.0 + 140.0, ALLOW.3);
const ADDRESS: Rect = Rect(INDENT, 232.0, RIGHT, 284.0);

impl Frame {
    fn view(&self) -> View {
        match self.status {
            Status::Problem(_) => View::Problem,
            _ if self.help => View::Help,
            _ => View::Steps,
        }
    }

    /// The buttons that work now, in the order in which Tab goes through them.
    pub(crate) fn buttons(&self) -> Vec<(Button, Rect)> {
        if self.editing.is_some() {
            return vec![(Button::Save, SAVE), (Button::Cancel, CANCEL)];
        }
        let mut buttons = match self.view() {
            View::Steps => vec![(Button::Rename, NAME), (Button::Help, FOOT)],
            View::Help => vec![(Button::Back, BACK)],
            View::Problem => match self.status {
                Status::Problem(Problem::Firewall) => {
                    vec![(Button::Allow, ALLOW), (Button::Skip, SKIP)]
                }
                Status::Problem(Problem::FirewallLocked) => vec![(Button::Skip, SKIP_ALONE)],
                _ => vec![],
            },
        };
        buttons.push((Button::Language, LANGUAGE));
        buttons
    }

    pub(crate) fn button_at(&self, point: (f32, f32)) -> Option<Button> {
        self.buttons()
            .into_iter()
            .find_map(|(button, area)| area.contains(point).then_some(button))
    }

    pub(crate) fn draw(&self, pen: Pen) -> Result<()> {
        pen.clear(BLACK);
        pen.shade(ALL, DUSK, BLACK)?;
        pen.grid(IPAD.middle(), 380.0)?;
        pen.glow(IPAD.middle(), 340.0, VIOLET, 0.3)?;
        pen.logo((IPAD.0, LANGUAGE.1), LANGUAGE.3 - LANGUAGE.1)?;
        match self.view() {
            View::Help => self.draw_wifi_settings(pen)?,
            _ => self.draw_control_center(pen)?,
        }

        let language = pen.language;
        if self.editing.is_none() {
            let other = language.pick("English", "ไทย");
            self.draw_button(pen, Button::Language, LANGUAGE, other, false)?;
        }
        match self.view() {
            View::Steps => self.draw_steps(pen)?,
            View::Help => self.draw_help(pen)?,
            View::Problem => {
                let (headline, detail) = self.status.describe(language);
                draw_light(pen, RED)?;
                pen.headline(HEADLINE, headline)?;
                pen.text(EXPLANATION, &detail, Style(18.0, 400, QUIET), Align::Top)?;
                for (button, area) in self.buttons() {
                    let text = match button {
                        Button::Allow => language.pick("อนุญาต", "Allow"),
                        Button::Skip => language.pick("ข้ามไปก่อน", "Not now"),
                        _ => continue,
                    };
                    self.draw_button(pen, button, area, text, button == Button::Allow)?;
                }
            }
        }

        let focused = self
            .buttons()
            .into_iter()
            .find(|(button, _)| self.focus == Some(*button));
        if let Some((_, area)) = focused {
            let area = area.grown(4.0);
            let round = if self.focus == Some(Button::Rename) {
                18.0
            } else {
                (area.3 - area.1) / 2.0
            };
            pen.outline(area, round, WHITE, 2.0)?;
        }
        Ok(())
    }

    fn draw_steps(&self, pen: Pen) -> Result<()> {
        let (headline, detail) = self.status.describe(pen.language);
        let ready = self.status == Status::Ready;
        draw_light(pen, if ready { GREEN } else { AMBER })?;
        pen.headline(HEADLINE, headline)?;
        pen.text(DETAIL, &detail, Style(16.0, 400, QUIET), Align::Left)?;

        let steps = pen.language.pick(
            [
                ("ต่อ Wi-Fi วงเดียวกัน", "iPad กับคอมต้องต่อเราเตอร์ตัวเดียวกัน"),
                ("แตะ การสะท้อนหน้าจอ", "ปัดลงจากมุมขวาบนของ iPad ก็จะเจอ"),
                ("แตะชื่อนี้", "คลิกที่ชื่อถ้าอยากเปลี่ยน"),
            ],
            [
                (
                    "Join the same Wi-Fi",
                    "The iPad and this PC need the same router",
                ),
                (
                    "Tap Screen Mirroring",
                    "Swipe down from the iPad's top right corner",
                ),
                ("Tap this name", "Click it here to change it"),
            ],
        );
        for (index, step) in steps.into_iter().enumerate() {
            draw_step(pen, index, 188.0 + 66.0 * index as f32, step)?;
        }
        self.draw_name(pen)?;
        if self.editing.is_some() {
            let texts = pen.language.pick(["บันทึก", "ยกเลิก"], ["Save", "Cancel"]);
            self.draw_button(pen, Button::Save, SAVE, texts[0], true)?;
            self.draw_button(pen, Button::Cancel, CANCEL, texts[1], false)?;
        } else {
            let text = pen.language.pick("เชื่อมต่อไม่ได้?", "Cannot connect?");
            self.draw_button(pen, Button::Help, FOOT, "", false)?;
            let sign = Rect(FOOT.0 + 14.0, FOOT.1, FOOT.0 + 42.0, FOOT.3);
            pen.icon(sign, Icon::Help, 16.0, VIOLET)?;
            let label = Rect(sign.2 + 4.0, FOOT.1, FOOT.2 - 8.0, FOOT.3);
            pen.text(label, text, Style(15.0, 400, TEXT), Align::Left)?;
        }
        Ok(())
    }

    fn draw_help(&self, pen: Pen) -> Result<()> {
        let language = pen.language;
        let title = language.pick("เชื่อมต่อไม่ได้?", "Cannot connect?");
        let place = Rect(LEFT, HEADLINE.1, RIGHT, HEADLINE.3);
        pen.headline(place, title)?;

        let firewall = self.firewall.as_deref();
        let firewall = firewall.unwrap_or(language.pick("โปรแกรมป้องกันไวรัส", "Antivirus software"));
        let firewall = language.pick(
            format!("{firewall} อาจบล็อก Dimenshare อยู่"),
            format!("{firewall} may be blocking Dimenshare"),
        );
        let steps = language.pick(
            [
                ("ดูที่อยู่ IP ของ iPad", "การตั้งค่า > Wi-Fi แล้วแตะ ⓘ เลขต้องขึ้นต้นด้วย"),
                (
                    "ถ้าเป็นเลขอื่น ให้เปลี่ยน Wi-Fi",
                    "ใช้เราเตอร์ตัวเดียวกับคอม ไม่ใช่ Wi-Fi สำหรับแขก",
                ),
                ("ถ้าตรงแล้ว ปิดแล้วเปิด Wi-Fi ใหม่", "ถ้า iPad เปิด VPN อยู่ ให้ปิดก่อน"),
                ("ถ้าเห็นชื่อแต่ต่อไม่ได้ ดูไฟร์วอลล์", firewall.as_str()),
            ],
            [
                (
                    "Look up the iPad's IP address",
                    "Settings > Wi-Fi, tap ⓘ. It has to begin with",
                ),
                (
                    "If it differs, change the Wi-Fi",
                    "Use this PC's router, and not its guest network",
                ),
                (
                    "If it matches, turn Wi-Fi off and on",
                    "Turn off the iPad's VPN first, if it uses one",
                ),
                (
                    "If only connecting fails, check the firewall",
                    firewall.as_str(),
                ),
            ],
        );
        for (index, (step, top)) in steps
            .into_iter()
            .zip([164.0, 306.0, 372.0, 438.0])
            .enumerate()
        {
            draw_step(pen, index, top, step)?;
        }

        pen.fill(ADDRESS, 14.0, CARD)?;
        pen.outline(ADDRESS, 14.0, VIOLET, 1.5)?;
        let inside = Rect(ADDRESS.0 + 20.0, ADDRESS.1, ADDRESS.2 - 20.0, ADDRESS.3);
        if let Some(network) = self.network {
            let beginning = network.beginning();
            pen.text(inside, &beginning, Style(24.0, 600, TEXT), Align::Left)?;
            let own = network.address;
            let own = language.pick(format!("คอมนี้คือ {own}"), format!("This PC is {own}"));
            pen.text(inside, &own, Style(14.0, 400, QUIET), Align::Right)?;
        } else {
            let none = language.pick("คอมนี้ยังไม่ได้ต่อเครือข่าย", "This PC has no network yet");
            pen.text(inside, none, Style(16.0, 600, TEXT), Align::Left)?;
        }

        self.draw_button(pen, Button::Back, BACK, "", false)?;
        let sign = Rect(BACK.0 + 14.0, BACK.1, BACK.0 + 42.0, BACK.3);
        pen.icon(sign, Icon::Back, 14.0, VIOLET)?;
        let label = Rect(sign.2 + 4.0, BACK.1, BACK.2 - 8.0, BACK.3);
        let text = language.pick("กลับ", "Back");
        pen.text(label, text, Style(15.0, 400, TEXT), Align::Left)
    }

    fn draw_button(
        &self,
        pen: Pen,
        button: Button,
        area: Rect,
        text: &str,
        main: bool,
    ) -> Result<()> {
        let hover = self.hover == Some(button);
        let round = (area.3 - area.1) / 2.0;
        let (back, edge) = match (main, hover) {
            (true, false) => (DEEP_VIOLET, DEEP_VIOLET),
            (true, true) => (VIOLET, VIOLET),
            (false, false) => (CARD, EDGE),
            (false, true) => (LIFTED, QUIET),
        };
        pen.fill(area, round, back)?;
        pen.outline(area, round, edge, 1.0)?;
        let weight = if main { 600 } else { 400 };
        pen.text(area, text, Style(15.0, weight, TEXT), Align::Centre)
    }

    /// The name in a violet frame, like its entry in the drawing. Click it to rename.
    fn draw_name(&self, pen: Pen) -> Result<()> {
        let hover = self.hover == Some(Button::Rename);
        pen.fill(NAME, 14.0, if hover { RAISED } else { CARD })?;
        pen.outline(NAME, 14.0, VIOLET, 1.5)?;
        draw_monitor(pen, (NAME.0 + 20.0, NAME.1 + 14.0), 1.0)?;

        let style = Style(20.0, 600, TEXT);
        let area = Rect(NAME.0 + 68.0, NAME.1, NAME.2 - 52.0, NAME.3);
        let Some(typed) = &self.editing else {
            let sign = Rect(NAME.2 - 48.0, NAME.1, NAME.2 - 8.0, NAME.3);
            pen.icon(sign, Icon::Edit, 16.0, if hover { TEXT } else { QUIET })?;
            return pen.text(area, &self.name, style, Align::Left);
        };
        // While typing, the end is what matters if the name is too long.
        let area = Rect(area.0, area.1, NAME.2 - 20.0, area.3);
        let width = pen.width(typed, style.0, style.1)?;
        let room = area.2 - area.0;
        let align = if width > room {
            Align::Right
        } else {
            Align::Left
        };
        pen.text(area, typed, style, align)?;
        let caret = area.0 + width.min(room) + 1.0;
        let caret = Rect(caret, area.1 + 16.0, caret + 2.0, area.3 - 16.0);
        pen.fill(caret, 0.0, VIOLET)?;
        pen.outline(NAME, 14.0, VIOLET, 3.0)
    }

    /// An iPad with Control Center and the list of receivers open.
    fn draw_control_center(&self, pen: Pen) -> Result<()> {
        draw_ipad(pen)?;
        const TILE: f32 = 46.0;
        let tile = |column: usize, row: usize| {
            let (x, y) = (
                78.0 + 54.0 * column as f32,
                130.0 + 54.0 * row as f32, // below the corner that the finger starts from
            );
            Rect(x, y, x + TILE, y + TILE)
        };
        for column in 0..4 {
            for row in 0..2 {
                pen.fill(tile(column, row), 13.0, RAISED)?;
            }
        }
        let wifi = tile(0, 0);
        pen.icon(wifi, Icon::Wifi, 22.0, TEXT)?;
        let mirroring = tile(3, 0);
        pen.fill(mirroring, 13.0, WHITE)?;
        draw_mirroring_sign(pen, mirroring.middle())?;
        // Swipe down from the corner.
        pen.icon(Rect(296.0, 112.0, 336.0, 172.0), Icon::Down, 26.0, VIOLET)?;

        let list = Rect(74.0, 252.0, 326.0, 420.0);
        pen.fill(list, 20.0, RAISED)?;
        let title = pen.language.pick("การสะท้อนหน้าจอ", "Screen Mirroring");
        let line = Rect(list.0, list.1 + 10.0, list.2, list.1 + 38.0);
        pen.text(line, title, Style(14.0, 600, TEXT), Align::Centre)?;
        let row = Rect(list.0 + 12.0, list.1 + 46.0, list.2 - 12.0, list.1 + 98.0);
        pen.fill(row, 13.0, CARD)?;
        let listed = matches!(self.status, Status::Ready | Status::Connecting(_));
        if listed {
            pen.outline(row, 13.0, VIOLET, 1.5)?;
            draw_monitor(pen, (row.0 + 14.0, row.1 + 14.0), 0.85)?;
            let name = Rect(row.0 + 52.0, row.1, row.2 - 12.0, row.3);
            pen.text(name, &self.name, Style(15.0, 600, TEXT), Align::Left)?;
        } else {
            // Nothing in the list yet.
            pen.fill(
                Rect(row.0 + 16.0, row.1 + 21.0, row.0 + 130.0, row.1 + 31.0),
                5.0,
                LIFTED,
            )?;
        }
        let other = Rect(row.0 + 16.0, row.3 + 24.0, row.0 + 110.0, row.3 + 34.0);
        pen.fill(other, 5.0, LIFTED)?;

        draw_number(pen, (wifi.0 + 2.0, wifi.1 + 2.0), 0)?;
        draw_number(pen, (mirroring.0 + 2.0, mirroring.1 + 2.0), 1)?;
        if listed {
            draw_number(pen, (row.0 + 2.0, row.1 + 2.0), 2)?;
        }
        Ok(())
    }

    /// An iPad that shows the details of its Wi-Fi network.
    fn draw_wifi_settings(&self, pen: Pen) -> Result<()> {
        draw_ipad(pen)?;
        let title = Rect(74.0, 122.0, 326.0, 152.0);
        pen.text(title, "Wi-Fi", Style(17.0, 600, TEXT), Align::Centre)?;

        let network = Rect(74.0, 164.0, 326.0, 212.0);
        pen.fill(network, 14.0, RAISED)?;
        let sign = |left: f32| Rect(left, network.1, left + 28.0, network.3);
        pen.icon(sign(network.0 + 10.0), Icon::Check, 15.0, TEXT)?;
        pen.fill(
            Rect(
                network.0 + 46.0,
                network.1 + 19.0,
                network.0 + 140.0,
                network.1 + 29.0,
            ),
            5.0,
            LIFTED,
        )?;
        pen.icon(sign(network.2 - 70.0), Icon::Wifi, 16.0, TEXT)?;
        pen.icon(sign(network.2 - 38.0), Icon::Info, 18.0, VIOLET)?;

        let details = Rect(74.0, 232.0, 326.0, 420.0);
        pen.fill(details, 14.0, RAISED)?;
        let row = Rect(details.0 + 8.0, 282.0, details.2 - 8.0, 330.0);
        pen.fill(row, 11.0, CARD)?;
        pen.outline(row, 11.0, VIOLET, 1.5)?;
        let inside = Rect(row.0 + 14.0, row.1, row.2 - 12.0, row.3);
        let label = pen.language.pick("ที่อยู่ IP", "IP Address");
        pen.text(inside, label, Style(13.0, 400, TEXT), Align::Left)?;
        let beginning = self.network.map(Network::beginning).unwrap_or_default();
        let value = format!("{beginning}xx");
        pen.text(inside, &value, Style(14.0, 600, TEXT), Align::Right)?;
        for (top, width) in [(254.0, 70.0), (350.0, 100.0), (388.0, 80.0)] {
            let left = Rect(details.0 + 22.0, top, details.0 + 22.0 + width, top + 10.0);
            let right = Rect(details.2 - 80.0, top, details.2 - 20.0, top + 10.0);
            pen.fill(left, 5.0, LIFTED)?;
            pen.fill(right, 5.0, LIFTED)?;
        }
        draw_number(pen, (row.0 + 2.0, row.1 + 2.0), 0)
    }
}

/// A small light before the headline, which says how things are going.
fn draw_light(pen: Pen, rgb: u32) -> Result<()> {
    pen.glow(DOT.middle(), 22.0, rgb, 0.5)?;
    pen.fill(DOT.grown(-1.0), 6.0, rgb)
}

/// The number of a step, here and in the drawing.
fn draw_number(pen: Pen, middle: (f32, f32), index: usize) -> Result<()> {
    let circle = Rect::around(middle, 26.0);
    // The dark rim sets it off from what is behind.
    pen.fill(circle.grown(2.5), 15.5, BLACK)?;
    pen.fill(circle, 13.0, DEEP_VIOLET)?;
    let digit = (index + 1).to_string();
    pen.text(circle, &digit, Style(14.0, 700, WHITE), Align::Centre)
}

fn draw_step(pen: Pen, index: usize, top: f32, (title, detail): (&str, &str)) -> Result<()> {
    draw_number(pen, (LEFT + 14.0, top + 14.0), index)?;
    let line = Rect(INDENT, top, RIGHT, top + 28.0);
    pen.text(line, title, Style(18.0, 600, TEXT), Align::Left)?;
    let line = Rect(INDENT, top + 28.0, RIGHT, top + 54.0);
    pen.text(line, detail, Style(15.0, 400, QUIET), Align::Left)
}

fn draw_ipad(pen: Pen) -> Result<()> {
    pen.fill(IPAD, 30.0, BLACK)?;
    pen.outline(IPAD, 30.0, 0x69_5F7A, 2.0)?;
    pen.fill(IPAD.grown(-9.0), 21.0, CARD)?;
    pen.fill(Rect(160.0, 486.0, 240.0, 490.0), 2.0, QUIET)
}

/// A little screen on its stand, 32 by 28 units.
fn draw_monitor(pen: Pen, (x, y): (f32, f32), size: f32) -> Result<()> {
    let part = |left: f32, top: f32, right: f32, bottom: f32| {
        Rect(
            x + left * size,
            y + top * size,
            x + right * size,
            y + bottom * size,
        )
    };
    pen.outline(part(0.0, 0.0, 32.0, 22.0), 4.0 * size, TEXT, 3.0 * size)?;
    pen.fill(part(9.0, 25.0, 23.0, 28.0), 1.5 * size, TEXT)
}

/// iOS shows Screen Mirroring as two overlapping screens.
fn draw_mirroring_sign(pen: Pen, (x, y): (f32, f32)) -> Result<()> {
    let back = Rect(x - 13.0, y - 11.0, x + 7.0, y + 4.0);
    let front = Rect(x - 7.0, y - 4.0, x + 13.0, y + 11.0);
    pen.outline(back, 4.0, BLACK, 2.0)?;
    pen.fill(front.grown(1.5), 5.5, WHITE)?;
    pen.fill(front, 4.0, BLACK)
}

impl Status {
    /// The headline and the sentence below it.
    pub(crate) fn describe(&self, language: Language) -> (&'static str, String) {
        let thai = language == Language::Thai;
        match self {
            Self::Starting => (language.pick("กำลังเริ่ม…", "Starting…"), String::new()),
            Self::Ready => (
                language.pick("พร้อมรับภาพแล้ว", "Ready to mirror"),
                language
                    .pick(
                        "ทำ 3 ขั้นนี้บน iPad หรือ iPhone",
                        "Do these three things on your iPad or iPhone",
                    )
                    .into(),
            ),
            Self::Connecting(device) => (
                language.pick("กำลังเชื่อมต่อ…", "Connecting…"),
                if thai {
                    format!("ภาพจาก {device} จะขึ้นในอีกสักครู่")
                } else {
                    format!("The picture from {device} appears in a moment")
                },
            ),
            Self::Problem(Problem::PortInUse(port)) => (
                language.pick("ยังรับการเชื่อมต่อไม่ได้", "Cannot accept connections"),
                if thai {
                    format!(
                        "มีโปรแกรมอื่นใช้พอร์ต {port} อยู่ อาจเป็นโปรแกรมรับ AirPlay ตัวอื่น\n\n\
                         ปิดโปรแกรมนั้น แล้ว Dimenshare จะลองใหม่เอง"
                    )
                } else {
                    format!(
                        "Another program uses port {port}, perhaps another AirPlay receiver.\n\n\
                         Close it, and Dimenshare tries again by itself."
                    )
                },
            ),
            Self::Problem(Problem::NoNetwork) => (
                language.pick("คอมนี้ยังไม่ได้ต่อเครือข่าย", "This PC has no network"),
                language
                    .pick(
                        "ต่อ Wi-Fi หรือเสียบสาย LAN จากเราเตอร์ตัวเดียวกับ iPad\n\n\
                         พอต่อแล้ว Dimenshare จะพร้อมใช้เอง",
                        "Connect it to Wi-Fi, or by cable to the iPad's router.\n\n\
                         Dimenshare then gets ready by itself.",
                    )
                    .into(),
            ),
            Self::Problem(Problem::Firewall) => (
                language.pick("ขออนุญาตให้ iPad ต่อเข้ามา", "Let the iPad connect"),
                language
                    .pick(
                        "ไฟร์วอลล์ของ Windows กำลังบล็อก Dimenshare อยู่ iPad จึงต่อเข้าคอมนี้ไม่ได้\n\n\
                         กดอนุญาต แล้วตอบ ใช่ เมื่อ Windows ถาม มีผลแค่โปรแกรมนี้ \
                         และแค่อุปกรณ์ในเครือข่ายเดียวกัน",
                        "Windows Firewall is blocking Dimenshare, so the iPad cannot reach this PC.\n\n\
                         Click Allow, then Yes when Windows asks. This is for Dimenshare only, \
                         and for devices on the same network.",
                    )
                    .into(),
            ),
            Self::Problem(Problem::FirewallLocked) => (
                language.pick("Windows บล็อกทุกการเชื่อมต่อ", "Windows blocks everything"),
                language
                    .pick(
                        "เปิด ความปลอดภัยของ Windows > ไฟร์วอลล์และการป้องกันเครือข่าย \
                         เลือกเครือข่ายที่ใช้อยู่ แล้วเอาเครื่องหมายที่ บล็อกการเชื่อมต่อขาเข้าทั้งหมด ออก\n\n\
                         พอเอาออกแล้ว Dimenshare จะพร้อมใช้เอง ถ้าเป็นคอมของที่ทำงาน ให้ถามฝ่าย IT",
                        "Open Windows Security > Firewall & network protection, choose the active \
                         network, and clear \"Blocks all incoming connections\".\n\n\
                         Dimenshare then gets ready by itself. On a PC from work, ask its IT.",
                    )
                    .into(),
            ),
            Self::Problem(Problem::Network(error)) => (
                language.pick("ยังรับการเชื่อมต่อไม่ได้", "Cannot accept connections"),
                format!(
                    "{}\n\n{error}",
                    language.pick(
                        "เครือข่ายมีปัญหา Dimenshare จะลองใหม่เอง",
                        "The network failed. Dimenshare tries again by itself.",
                    )
                ),
            ),
            Self::Problem(Problem::Video(error)) => (
                language.pick("แสดงภาพไม่ได้", "Cannot show the picture"),
                format!(
                    "{}\n\n{error}",
                    language.pick(
                        "หยุดการสะท้อนหน้าจอบน iPad แล้วเริ่มใหม่",
                        "Stop mirroring on the iPad, then start it again.",
                    )
                ),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn frame() -> Frame {
        Frame {
            name: "Dimenshare".into(),
            network: None,
            firewall: None,
            status: Status::Ready,
            language: Language::Thai,
            editing: None,
            help: false,
            hover: None,
            focus: None,
            scale: 1.0,
        }
    }

    #[test]
    fn only_visible_buttons_can_be_clicked() {
        let mut home = frame();
        assert_eq!(home.button_at(LANGUAGE.middle()), Some(Button::Language));
        assert_eq!(home.button_at(NAME.middle()), Some(Button::Rename));
        assert_eq!(home.button_at(BACK.middle()), Some(Button::Help));
        assert_eq!(home.button_at(HEADLINE.middle()), None);

        home.editing = Some("TV".into());
        assert_eq!(home.button_at(SAVE.middle()), Some(Button::Save));
        assert_eq!(home.button_at(NAME.middle()), None);

        home.editing = None;
        home.help = true;
        assert_eq!(home.button_at(BACK.middle()), Some(Button::Back));
        assert_eq!(home.button_at(NAME.middle()), None);

        home.status = Status::Problem(Problem::NoNetwork);
        assert_eq!(home.button_at(BACK.middle()), None);
        assert_eq!(home.button_at(ALLOW.middle()), None);

        home.status = Status::Problem(Problem::Firewall);
        assert_eq!(home.button_at(ALLOW.middle()), Some(Button::Allow));
        assert_eq!(home.button_at(SKIP.middle()), Some(Button::Skip));
        home.status = Status::Problem(Problem::FirewallLocked);
        assert_eq!(home.button_at(ALLOW.middle()), Some(Button::Skip));
    }

    #[test]
    fn knows_how_addresses_on_the_network_begin() {
        let beginning = |prefix| {
            let address = Ipv4Addr::new(192, 168, 1, 20);
            Network { address, prefix }.beginning()
        };
        assert_eq!(beginning(24), "192.168.1.");
        assert_eq!(beginning(22), "192.168.");
        assert_eq!(beginning(8), "192.");
        assert_eq!(beginning(32), "192.168.1.");
    }

    #[test]
    fn understands_language_codes() {
        assert_eq!(Language::from_code("th-TH"), Some(Language::Thai));
        assert_eq!(Language::from_code("EN"), Some(Language::English));
        assert_eq!(Language::from_code("fr"), None);
        assert_eq!(Language::from_code(""), None);
        for language in [Language::Thai, Language::English] {
            assert_eq!(Language::from_code(language.code()), Some(language));
        }
    }
}
