//! Another machine's screen over a stream of its own ([`crate::BytesKind::Screen`]): what the two sides say about it, how its H.264 pictures
//! travel, how many may be on their way ([`ScreenPace`]), and what state the viewer is in ([`ScreenSightState`]).
//!
//! Nothing here needs a display, a camera or a clock: every bound is checked on untrusted bytes from the line, and times are handed in.
//!
//! A picture is H.264. Most say only what changed since the one before, so none may be left out once it is made: when the line is slow, fewer
//! are made ([`ScreenPace`]), and what is seen is late by one way there and not by a queue.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

use crate::Hand;
use crate::hands::ControlState;

/// Minimum and maximum display dimensions accepted from the line, in pixels.
pub const MIN_SIDE: i64 = 160;
pub const MAX_SIDE: i64 = 5_120;
/// Maximum number of displays accepted in one [`ScreenWord::Displays`] message.
pub const MAX_DISPLAYS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ScreenSize {
    pub width: i64,
    pub height: i64,
}

impl ScreenSize {
    pub const fn new(width: i64, height: i64) -> Self {
        Self { width, height }
    }

    /// Clamped to what a real display can be, in pixels.
    pub fn bounded(self) -> Self {
        Self {
            width: self.width.clamp(MIN_SIDE, MAX_SIDE),
            height: self.height.clamp(MIN_SIDE, MAX_SIDE),
        }
    }

    /// As much of `room` as something of this shape can fill, never larger than it is itself. Even numbers: H.264 has no others.
    pub fn fitted(self, room: Self) -> Self {
        if self.width <= 0 || self.height <= 0 {
            return Self::new(2, 2);
        }
        let scale = 1.0_f64
            .min(room.width as f64 / self.width as f64)
            .min(room.height as f64 / self.height as f64);
        let even = |side: i64| {
            let scaled = (side as f64 * scale / 2.0).round() as i64 * 2;
            scaled.max(2)
        };
        Self::new(even(self.width), even(self.height))
    }

    /// Pixel count using saturating multiplication.
    pub fn pixels(self) -> i64 {
        self.width.max(0).saturating_mul(self.height.max(0))
    }
}

/// What a device wants to see, as `what` of a stream of the kind [`crate::BytesKind::Screen`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenOpening {
    /// The most pixels it can show.
    pub room: ScreenSize,
    /// One of [`DisplayInfo::id`]; `None`: the main one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: i64,
    /// "Studio Display".
    pub name: String,
    /// In points, as its computer counts them.
    pub size: ScreenSize,
}

impl DisplayInfo {
    /// Deduplicated and capped at [`MAX_DISPLAYS`].
    pub fn bounded_list(list: Vec<Self>) -> Vec<Self> {
        let mut seen = Vec::with_capacity(list.len().min(MAX_DISPLAYS));
        let mut out = Vec::with_capacity(list.len().min(MAX_DISPLAYS));
        for display in list {
            if out.len() >= MAX_DISPLAYS {
                break;
            }
            if !seen.contains(&display.id) {
                seen.push(display.id);
                out.push(display);
            }
        }
        out
    }
}

/// Why there is nothing to see now. The stream stays, and pictures come once there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenAway {
    /// Behind the log-in window. Aere can't see that, nor type a password there.
    Locked,
    /// The system hasn't allowed Aere to see the screen. Only somebody at that computer can.
    NotAllowedThere,
    /// No display is connected, or it is switched off.
    NoDisplay,
    /// The picture was lost; that computer tries again. Also what a newer Aere may say.
    Broken,
}

impl<'de> Deserialize<'de> for ScreenAway {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "locked" => Self::Locked,
            "notAllowedThere" => Self::NotAllowedThere,
            "noDisplay" => Self::NoDisplay,
            _ => Self::Broken,
        })
    }
}

fn deserialize_displays<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<DisplayInfo>, D::Error> {
    struct BoundedDisplays;

    impl<'de> serde::de::Visitor<'de> for BoundedDisplays {
        type Value = Vec<DisplayInfo>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {MAX_DISPLAYS} display descriptors")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(display) = seq.next_element::<DisplayInfo>()? {
                if out.len() >= MAX_DISPLAYS {
                    return Err(serde::de::Error::invalid_length(out.len() + 1, &self));
                }
                out.push(display);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_seq(BoundedDisplays)
}

/// Words beside the pictures on a screen stream, matching `RemoteScreenWord` in aere-browser.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenWord {
    /// To that computer: another size to fill.
    Room {
        #[serde(rename = "_0")]
        size: ScreenSize,
    },
    /// To that computer: another display.
    Show {
        #[serde(rename = "_0")]
        display: i64,
    },
    /// To that computer: what came can't be drawn. A whole picture, please.
    Again {},
    /// To that computer: what the device does with its pointer and keys.
    Hands {
        #[serde(rename = "_0")]
        hands: Vec<Hand>,
    },
    /// To the device: which displays there are, and which one it sees.
    Displays {
        #[serde(rename = "_0", deserialize_with = "deserialize_displays")]
        displays: Vec<DisplayInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shown: Option<i64>,
    },
    /// To the device: nothing to see, or (`None`) there is again.
    Away {
        #[serde(rename = "_0", default, skip_serializing_if = "Option::is_none")]
        why: Option<ScreenAway>,
    },
    /// To the device: whether what it does arrives.
    Control {
        #[serde(rename = "_0")]
        state: ControlState,
    },
    /// To the device, which asked for it ([`Hand::Copy`]): what was selected, in parts. Empty: nothing was.
    Copied {
        #[serde(rename = "_0")]
        part: String,
        #[serde(rename = "isLast")]
        is_last: bool,
    },
    /// To the device: somebody at that computer pressed Stop. It ends the stream.
    Stopped {},
}

/// Clipboard parts and typed hands may contain passwords.
impl fmt::Debug for ScreenWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Room { size } => f.debug_struct("Room").field("size", size).finish(),
            Self::Show { display } => f.debug_struct("Show").field("display", display).finish(),
            Self::Again {} => f.write_str("Again"),
            Self::Hands { hands } => write!(f, "Hands({})", hands.len()),
            Self::Displays { displays, shown } => f
                .debug_struct("Displays")
                .field("count", &displays.len())
                .field("shown", shown)
                .finish(),
            Self::Away { why } => f.debug_struct("Away").field("why", why).finish(),
            Self::Control { state } => f.debug_struct("Control").field("state", state).finish(),
            Self::Copied { part, is_last } => {
                write!(f, "Copied({} bytes, is_last={is_last})", part.len())
            }
            Self::Stopped {} => f.write_str("Stopped"),
        }
    }
}

/// One H.264 picture.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    /// It needs none before it.
    pub is_whole: bool,
    pub size: ScreenSize,
    /// H.264's NAL units, without lengths or start codes. A whole one has its SPS and PPS first.
    pub units: Vec<Vec<u8>>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Picture")
            .field("is_whole", &self.is_whole)
            .field("size", &self.size)
            .field("units", &self.units.len())
            .finish()
    }
}

impl Picture {
    pub const MAX_BYTES: usize = 12 * 1024 * 1024;
    /// An encoder makes a handful.
    pub const MAX_UNITS: usize = 256;
    pub const HEAD_BYTES: usize = 9;

    /// As it travels: how long the rest is (4 bytes), whole or not (1), width and height (2 each), then each unit behind its length (4).
    /// Returns `None` if the encoded payload exceeds [`Self::MAX_BYTES`] or contains no units.
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.units.is_empty() || self.units.len() > Self::MAX_UNITS {
            return None;
        }
        let mut length: usize = 0;
        for unit in &self.units {
            if unit.is_empty() {
                return None;
            }
            length = length.checked_add(4)?.checked_add(unit.len())?;
            if length > Self::MAX_BYTES {
                return None;
            }
        }
        if self.size.width <= 0
            || self.size.height <= 0
            || self.size.width > MAX_SIDE
            || self.size.height > MAX_SIDE
        {
            return None;
        }
        let length_u32 = u32::try_from(length).ok()?;
        let width_u16 = u16::try_from(self.size.width).ok()?;
        let height_u16 = u16::try_from(self.size.height).ok()?;
        let mut out = Vec::with_capacity(Self::HEAD_BYTES + length);
        out.extend_from_slice(&length_u32.to_be_bytes());
        out.push(u8::from(self.is_whole));
        out.extend_from_slice(&width_u16.to_be_bytes());
        out.extend_from_slice(&height_u16.to_be_bytes());
        for unit in &self.units {
            let unit_len = u32::try_from(unit.len()).ok()?;
            out.extend_from_slice(&unit_len.to_be_bytes());
            out.extend_from_slice(unit);
        }
        Some(out)
    }

    /// The sequence (kind 7) and picture (kind 8) parameter sets a decoder needs before anything else; `None` where either is missing.
    pub fn parameters(&self) -> Option<(&[u8], &[u8])> {
        let sequence = self.units.iter().find(|u| Self::kind(u) == 7)?;
        let picture = self.units.iter().find(|u| Self::kind(u) == 8)?;
        Some((sequence.as_slice(), picture.as_slice()))
    }

    /// The picture itself, each non-parameter unit behind its 4-byte length.
    pub fn slices(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for unit in &self.units {
            if !matches!(Self::kind(unit), 7..=9)
                && let Ok(len) = u32::try_from(unit.len())
            {
                out.extend_from_slice(&len.to_be_bytes());
                out.extend_from_slice(unit);
            }
        }
        out
    }

    fn kind(unit: &[u8]) -> u8 {
        unit.first().copied().unwrap_or(0) & 31
    }

    /// Units behind their 4-byte big-endian lengths. `None`: malformed or too many.
    pub fn units_of(mut rest: &[u8]) -> Option<Vec<Vec<u8>>> {
        let mut units = Vec::new();
        while !rest.is_empty() {
            if rest.len() < 4 || units.len() >= Self::MAX_UNITS {
                return None;
            }
            let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            let after_len = &rest[4..];
            if length == 0 || length > after_len.len() {
                return None;
            }
            units.push(after_len[..length].to_vec());
            rest = &after_len[length..];
        }
        Some(units)
    }
}

/// Pictures out of the bytes of a stream, however they were cut on the way.
#[derive(Debug, Default)]
pub struct PictureReader {
    rest: Vec<u8>,
    /// What came is no picture: nothing after it can be read.
    is_broken: bool,
}

impl PictureReader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_broken(&self) -> bool {
        self.is_broken
    }

    pub fn take(&mut self, mut data: &[u8]) -> Vec<Picture> {
        if self.is_broken {
            return Vec::new();
        }
        let max_buffer = Picture::MAX_BYTES + Picture::HEAD_BYTES;
        let mut found = Vec::new();
        while !data.is_empty() && !self.is_broken {
            let room = max_buffer.saturating_sub(self.rest.len());
            if room == 0 {
                return self.broken(found);
            }
            let take = data.len().min(room);
            self.rest.extend_from_slice(&data[..take]);
            data = &data[take..];

            let mut offset = 0;
            while self.rest.len() - offset >= 4 {
                let head = &self.rest[offset..];
                let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
                if length == 0 || length > Picture::MAX_BYTES {
                    return self.broken(found);
                }
                let Some(end) = Picture::HEAD_BYTES.checked_add(length) else {
                    return self.broken(found);
                };
                if head.len() < end {
                    break;
                }
                let width = i64::from(u16::from_be_bytes([head[5], head[6]]));
                let height = i64::from(u16::from_be_bytes([head[7], head[8]]));
                let payload = &head[Picture::HEAD_BYTES..end];
                if width <= 0 || height <= 0 || width > MAX_SIDE || height > MAX_SIDE {
                    return self.broken(found);
                }
                let Some(units) = Picture::units_of(payload).filter(|units| !units.is_empty())
                else {
                    return self.broken(found);
                };
                found.push(Picture {
                    is_whole: head[4] == 1,
                    size: ScreenSize::new(width, height),
                    units,
                });
                offset += end;
            }
            if offset > 0 {
                self.rest.drain(..offset);
            }
            if self.rest.len() >= max_buffer {
                // Buffer is full without completing a valid frame: reject garbage without exceeding the cap.
                return self.broken(found);
            }
        }
        found
    }

    fn broken(&mut self, found: Vec<Picture>) -> Vec<Picture> {
        self.is_broken = true;
        self.rest.clear();
        found
    }
}

/// How many pictures may be on their way, and how good they may be. It knows only when each was sent and when it was there.
///
/// Where one had to wait for the one before, the time between the two says what the line carries (`carries`). The quickest answer, without that,
/// is what the way itself takes. So many are under way as fill it, plus one, and each is small enough to be through quickly.
#[derive(Clone, Debug)]
pub struct ScreenPace {
    rate: f64,
    best_rate: f64,
    sent: Vec<(usize, usize, f64)>,
    total: usize,
    ways: Vec<(f64, f64)>,
    loads: Vec<(f64, f64)>,
    last_took: Option<f64>,
    changed_at: f64,
}

impl ScreenPace {
    /// Pictures in a second.
    pub const MOST: f64 = 60.0;
    pub const LEAST: f64 = 300_000.0;
    /// How long one may take on the line itself. More, and a move of the pointer is seen late.
    const STEP: f64 = 0.035;

    pub fn new(pixels: i64) -> Self {
        let best_rate = Self::best(pixels);
        Self {
            rate: best_rate.min(6_000_000.0),
            best_rate,
            sent: Vec::new(),
            total: 0,
            ways: Vec::new(),
            loads: Vec::new(),
            last_took: None,
            changed_at: 0.0,
        }
    }

    /// Text on a computer's screen looks right from about here on.
    fn best(pixels: i64) -> f64 {
        (pixels.max(0) as f64 * 5.0).clamp(3_000_000.0, 24_000_000.0)
    }

    /// The pictures have another size now.
    pub fn fit(&mut self, pixels: i64) {
        self.best_rate = Self::best(pixels);
        self.rate = self.rate.min(self.best_rate);
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn best_rate(&self) -> f64 {
        self.best_rate
    }

    pub fn under_way(&self) -> usize {
        self.sent.len()
    }

    /// What the way there and back takes; `None`: nothing came back yet.
    pub fn way(&self) -> Option<f64> {
        self.ways.iter().map(|(_, took)| *took).reduce(f64::min)
    }

    /// Bits in a second; `None`: more than was asked of it. (Not the most of them: after a gap several answers come at once.)
    pub fn carries(&self) -> Option<f64> {
        if self.loads.is_empty() {
            return None;
        }
        let mut bits: Vec<f64> = self.loads.iter().map(|(_, bits)| *bits).collect();
        bits.sort_by(f64::total_cmp);
        Some(bits[bits.len() / 2])
    }

    pub fn may_go(&self) -> bool {
        let Some(way) = self.way() else {
            return self.sent.is_empty();
        };
        let each = (1.0 / Self::MOST).max(
            self.carries()
                .map_or(0.0, |carries| self.rate / Self::MOST / carries),
        );
        self.sent.len() < 12.min(1 + (way / each).ceil() as usize)
    }

    pub fn send(&mut self, bytes: usize, now: f64) {
        self.total = self.total.saturating_add(bytes);
        self.sent.push((bytes, self.total, now));
    }

    /// `under_way`: bytes that aren't there yet. Returns `true` when `rate` changed noticeably (>5%).
    pub fn took(&mut self, under_way: usize, now: f64) -> bool {
        let before = self.rate;
        let done = self.total.saturating_sub(under_way);
        while let Some(&(bytes, end, sent_at)) = self.sent.first() {
            if end > done {
                break;
            }
            self.sent.remove(0);
            self.learn(bytes, sent_at, now);
        }
        (self.rate - before).abs() > before * 0.05
    }

    fn learn(&mut self, bytes: usize, sent_at: f64, now: f64) {
        let bits = bytes as f64 * 8.0;
        let took = (now - sent_at).max(0.001);
        self.loads.retain(|(at, _)| now - *at <= 3.0);
        // It lay behind the one before. (A small one says nothing of the line: that its answer came a little late looks the same.)
        if let (Some(way), Some(last_took)) = (self.way(), self.last_took)
            && bits >= self.rate / Self::MOST / 2.0
            && sent_at <= last_took - way
        {
            self.loads
                .push((now, bits / (now - last_took).max(0.000_1)));
            if self.loads.len() > 31 {
                self.loads.remove(0);
            }
        }
        self.last_took = Some(now);
        let old = self.way();
        self.ways.retain(|(at, _)| now - *at <= 10.0);
        let line_time = self.carries().map_or(0.0, |carries| bits / carries);
        self.ways.push((now, (took - line_time).max(0.001)));
        if self.ways.len() > 600 {
            self.ways.remove(0);
        }

        if let Some(carries) = self.carries()
            && self.rate > carries * Self::STEP * Self::MOST
        {
            self.rate = (carries * Self::STEP * Self::MOST).max(Self::LEAST);
            self.changed_at = now;
        } else if now - self.changed_at > (took * 2.0).max(0.2) {
            // Not at every picture: what is under way was made at the rate before.
            if self.carries().is_none()
                && let Some(old) = old
                && took > old + 0.15
            {
                self.rate = (self.rate * 0.7).max(Self::LEAST);
            } else if took < old.unwrap_or(0.0) + 0.1 && self.rate < self.best_rate {
                let next = match self.carries() {
                    Some(carries) => (self.rate * 1.15).min(carries * Self::STEP * Self::MOST),
                    None => self.rate * 1.15,
                };
                self.rate = next.min(self.best_rate);
            } else {
                return;
            }
            self.changed_at = now;
        }
    }
}

/// Viewer-side screen state, matching `RemoteScreenSight.State`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenSightState {
    /// Nobody looks.
    #[default]
    Off,
    /// No picture yet, or not again.
    Coming,
    Live,
    Away(ScreenAway),
    /// Somebody at that computer pressed Stop, a moment ago or just now.
    Stopped,
    /// As many as may are looking already.
    Full,
}

impl ScreenSightState {
    /// What the page says in the picture's place: `(text, button_title, is_working)`.
    pub fn says(self, name: &str, is_too_soon: bool) -> (String, Option<&'static str>, bool) {
        match self {
            Self::Off | Self::Live => (String::new(), None, false),
            Self::Coming | Self::Away(ScreenAway::Broken) => (String::new(), None, true),
            Self::Away(ScreenAway::Locked) => (format!("{name} is locked."), None, false),
            Self::Away(ScreenAway::NotAllowedThere) => (
                format!(
                    "The system doesn\u{2019}t show Aere this screen yet. Allow it on {name}, in Aere\u{2019}s Settings, Your Machines."
                ),
                None,
                false,
            ),
            Self::Away(ScreenAway::NoDisplay) => {
                (format!("No display is on at {name}."), None, false)
            }
            Self::Stopped => (
                if is_too_soon {
                    format!("It was just stopped on {name}. Wait a moment.")
                } else {
                    format!("It was stopped on {name}.")
                },
                Some("Try Again"),
                false,
            ),
            Self::Full => (
                "Two other devices see this screen now.".to_owned(),
                Some("Try Again"),
                false,
            ),
        }
    }
}
