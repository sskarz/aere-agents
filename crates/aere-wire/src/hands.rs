//! A pointer and keys on another computer's screen, from the device that looks at it: words on the stream its pictures come on
//! ([`crate::screen`]). They need a yes of their own there ([`crate::ScreenGrant::Control`]), asked for at every one of them.
//!
//! - [`HandsSender`] (on the device) sends them, never more than the line takes: on a slow one the pointer jumps, and nothing comes late.
//! - [`HandsRule`] (on that computer) validates what they mean, tracks what is held down, and lets go of it when the device is gone.
//!
//! Nothing here needs a display or a clock: every coordinate, key, length, and rate is bounded, and times are handed in.

use std::collections::VecDeque;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::screen::ScreenSize;

/// A place on the display it sees, from `(0, 0)` at the top left to `(1, 1)`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenPoint {
    pub x: f64,
    pub y: f64,
}

impl ScreenPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenButton {
    Left,
    Right,
    Middle,
}

impl ScreenButton {
    pub const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Middle];
}

/// Modifier key bitmask matching `RemoteModifiers` in aere-browser.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ScreenModifiers(pub u64);

impl ScreenModifiers {
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(1);
    pub const CONTROL: Self = Self(2);
    pub const OPTION: Self = Self(4);
    pub const COMMAND: Self = Self(8);
    pub const CAPS_LOCK: Self = Self(16);
    pub const FUNCTION: Self = Self(32);
    pub const ALL: Self = Self(
        Self::SHIFT.0
            | Self::CONTROL.0
            | Self::OPTION.0
            | Self::COMMAND.0
            | Self::CAPS_LOCK.0
            | Self::FUNCTION.0,
    );

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl Serialize for ScreenModifiers {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for ScreenModifiers {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Untrusted senders may pass negative or huge values; keep raw bits clamped via HandsRule::heed.
        let value = i64::deserialize(deserializer)?;
        Ok(Self(u64::from_ne_bytes(value.to_ne_bytes())))
    }
}

/// One pointer, keyboard, or clipboard action from the viewing device, matching `RemoteHand`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hand {
    Move {
        #[serde(rename = "_0")]
        point: ScreenPoint,
    },
    /// `count`: 2 for the second press of a double click.
    Button {
        #[serde(rename = "_0")]
        button: ScreenButton,
        #[serde(rename = "isDown")]
        is_down: bool,
        count: i64,
        at: ScreenPoint,
    },
    /// In points; up and left are positive, as a macOS event has it.
    Scroll { x: f64, y: f64 },
    /// A key of a Mac's keyboard by its virtual key code (`0..128`).
    Key {
        #[serde(rename = "_0")]
        code: i64,
        #[serde(rename = "isDown")]
        is_down: bool,
    },
    /// What is held from now on.
    Modifiers {
        #[serde(rename = "_0")]
        modifiers: ScreenModifiers,
    },
    /// Written by a phone's keyboard or by voice.
    Text {
        #[serde(rename = "_0")]
        text: String,
    },
    /// The key that writes this on that computer's keyboard, once, with what is held: ⌘ and "c".
    Letter {
        #[serde(rename = "_0")]
        letter: String,
    },
    /// Copy what is selected there, and send it here ([`crate::ScreenWord::Copied`]).
    Copy {},
    /// What this device's clipboard has, for that computer's, and pasted there. In parts ([`ScreenClip`]).
    /// `yields`: unless something was copied there since the device came, which is newer.
    Paste {
        #[serde(rename = "_0")]
        part: String,
        #[serde(rename = "isLast")]
        is_last: bool,
        yields: bool,
    },
}

/// What is typed or pasted may be a password.
impl fmt::Debug for Hand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Move { point } => f.debug_struct("Move").field("point", point).finish(),
            Self::Button {
                button,
                is_down,
                count,
                at,
            } => f
                .debug_struct("Button")
                .field("button", button)
                .field("is_down", is_down)
                .field("count", count)
                .field("at", at)
                .finish(),
            Self::Scroll { x, y } => f
                .debug_struct("Scroll")
                .field("x", x)
                .field("y", y)
                .finish(),
            Self::Key { code, is_down } => f
                .debug_struct("Key")
                .field("code", code)
                .field("is_down", is_down)
                .finish(),
            Self::Modifiers { modifiers } => f
                .debug_struct("Modifiers")
                .field("raw", &modifiers.0)
                .finish(),
            Self::Text { text } => write!(f, "Text({} bytes)", text.len()),
            Self::Letter { letter } => write!(f, "Letter({} bytes)", letter.len()),
            Self::Copy {} => f.write_str("Copy"),
            Self::Paste {
                part,
                is_last,
                yields,
            } => write!(
                f,
                "Paste({} bytes, is_last={is_last}, yields={yields})",
                part.len()
            ),
        }
    }
}

impl Hand {
    pub const MAX_TEXT: usize = 2_000;
    /// As much of a text as a word is sure to take as it travels ([`Self::weight`]).
    pub const PART: usize = 4_000;

    /// How much of a wire word a character takes once JSON-escaped.
    pub fn char_weight(ch: char) -> usize {
        if (ch as u32) < 0x20 || ch == '"' || ch == '\\' {
            6
        } else {
            ch.len_utf8()
        }
    }

    pub fn weight(&self) -> usize {
        match self {
            Self::Text { text } | Self::Paste { part: text, .. } => {
                text.chars().map(Self::char_weight).sum()
            }
            _ => 0,
        }
    }

    /// Split `text` into as many [`Hand::Text`] items as needed without cutting a character.
    pub fn texts(text: &str) -> Vec<Self> {
        let mut parts = Vec::new();
        let mut part = String::new();
        let mut count = 0;
        let mut weight = 0;
        for grapheme in text.graphemes(true) {
            let more: usize = grapheme.chars().map(Self::char_weight).sum();
            // A grapheme with a thousand combining marks is dropped.
            if more > Self::PART {
                continue;
            }
            if count == Self::MAX_TEXT || weight + more > Self::PART {
                parts.push(Self::Text {
                    text: std::mem::take(&mut part),
                });
                count = 0;
                weight = 0;
            }
            part.push_str(grapheme);
            count += 1;
            weight += more;
        }
        if !part.is_empty() {
            parts.push(Self::Text { text: part });
        }
        parts
    }
}

/// Nobody's hands are as fast as a program.
#[derive(Clone, Debug)]
pub struct HandsBudget {
    left: f64,
    at: Option<f64>,
}

impl Default for HandsBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl HandsBudget {
    pub const MOST: f64 = 600.0;
    pub const IN_A_SECOND: f64 = 300.0;

    pub fn new() -> Self {
        Self {
            left: Self::MOST,
            at: None,
        }
    }

    /// Returns `false` when the sender exceeds the budget.
    pub fn takes(&mut self, hand: &Hand, now: f64) -> bool {
        let elapsed = (now - self.at.unwrap_or(now)).max(0.0);
        self.left = (self.left + elapsed * Self::IN_A_SECOND).min(Self::MOST);
        self.at = Some(now);
        // What is written takes a key for every few letters; a clipboard is only put down.
        let cost = match hand {
            Hand::Paste { .. } => 4.0,
            _ => 1.0 + hand.weight() as f64 / 40.0,
        };
        if self.left < cost {
            return false;
        }
        self.left -= cost;
        true
    }
}

/// Text from one clipboard to the other, only when the person says so. Longer than a word takes: in parts.
#[derive(Clone, Default)]
pub struct ScreenClip {
    text: String,
    is_too_long: bool,
}

impl ScreenClip {
    /// Bytes of UTF-8. A clipboard may have a whole book.
    pub const MOST: usize = 200_000;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.is_too_long = false;
    }

    /// `None`: empty, or longer than [`Self::MOST`].
    pub fn parts(text: &str) -> Option<Vec<String>> {
        if text.is_empty() || text.len() > Self::MOST {
            return None;
        }
        let mut parts = Vec::new();
        let mut now = String::new();
        let mut bytes = 0;
        for ch in text.chars() {
            let size = Hand::char_weight(ch);
            if bytes + size > Hand::PART {
                parts.push(std::mem::take(&mut now));
                bytes = 0;
            }
            now.push(ch);
            bytes += size;
        }
        parts.push(now);
        Some(parts)
    }

    /// Returns the full text once its last part arrives.
    pub fn take(&mut self, part: &str, is_last: bool) -> Option<String> {
        if self.is_too_long || self.text.len().saturating_add(part.len()) > Self::MOST {
            self.text.clear();
            self.is_too_long = true;
        } else {
            self.text.push_str(part);
        }
        if !is_last {
            return None;
        }
        let out = std::mem::take(&mut self.text);
        self.is_too_long = false;
        (!out.is_empty()).then_some(out)
    }
}

/// Whether what this device does with the pointer and keys arrives there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlState {
    /// It only looks.
    #[default]
    Off,
    On,
    /// The system hasn't allowed Aere to press for somebody. Only a person at that computer can.
    NotAllowedThere,
}

impl<'de> Deserialize<'de> for ControlState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "on" => Self::On,
            "notAllowedThere" => Self::NotAllowedThere,
            _ => Self::Off,
        })
    }
}

/// Coalesces pointer moves, scrolls, and modifier changes while up to 3 words are in flight.
#[derive(Debug, Default)]
pub struct HandsSender {
    waiting: VecDeque<Hand>,
    under_way: usize,
}

impl HandsSender {
    /// Words under way at a time.
    pub const MOST: usize = 3;
    const MAX_BATCH: usize = 64;
    const MAX_BATCH_WEIGHT: usize = 6_000;

    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a hand action and return any batches ready to send immediately.
    pub fn push(&mut self, hand: Hand) -> Vec<Vec<Hand>> {
        match (self.waiting.back_mut(), &hand) {
            (Some(Hand::Move { point }), Hand::Move { point: next }) => *point = *next,
            (
                Some(Hand::Scroll { x, y }),
                Hand::Scroll {
                    x: more_x,
                    y: more_y,
                },
            ) => {
                *x += *more_x;
                *y += *more_y;
            }
            (Some(Hand::Modifiers { modifiers }), Hand::Modifiers { modifiers: next }) => {
                *modifiers = *next;
            }
            _ => self.waiting.push_back(hand),
        }
        self.drain()
    }

    /// One word is through there; return any newly unblocked batches.
    pub fn took(&mut self) -> Vec<Vec<Hand>> {
        self.under_way = self.under_way.saturating_sub(1);
        self.drain()
    }

    /// The stream is another one, or none: what was on its way is nobody's.
    pub fn start_over(&mut self) {
        self.waiting.clear();
        self.under_way = 0;
    }

    fn drain(&mut self) -> Vec<Vec<Hand>> {
        let mut out = Vec::new();
        while self.under_way < Self::MOST && !self.waiting.is_empty() {
            let mut part = Vec::new();
            let mut bytes = 0;
            while let Some(next) = self.waiting.front() {
                if part.len() >= Self::MAX_BATCH {
                    break;
                }
                let size = next.weight();
                if !part.is_empty() && bytes + size >= Self::MAX_BATCH_WEIGHT {
                    break;
                }
                bytes += size;
                if let Some(hand) = self.waiting.pop_front() {
                    part.push(hand);
                }
            }
            self.under_way += 1;
            out.push(part);
        }
        out
    }
}

/// Validated action to perform on the host, in points of the display from its top left.
#[derive(Clone, PartialEq)]
pub enum HandAct {
    /// `held`: dragging with that button down.
    Move {
        point: ScreenPoint,
        held: Option<ScreenButton>,
    },
    Button {
        button: ScreenButton,
        is_down: bool,
        count: i64,
        at: ScreenPoint,
    },
    Scroll {
        x: i64,
        y: i64,
    },
    Key {
        code: u16,
        is_down: bool,
    },
    Modifiers(ScreenModifiers),
    Text(String),
    Letter(String),
    Copy,
    Paste {
        text: String,
        yields: bool,
    },
}

impl fmt::Debug for HandAct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Move { point, held } => f
                .debug_struct("Move")
                .field("point", point)
                .field("held", held)
                .finish(),
            Self::Button {
                button,
                is_down,
                count,
                at,
            } => f
                .debug_struct("Button")
                .field("button", button)
                .field("is_down", is_down)
                .field("count", count)
                .field("at", at)
                .finish(),
            Self::Scroll { x, y } => f
                .debug_struct("Scroll")
                .field("x", x)
                .field("y", y)
                .finish(),
            Self::Key { code, is_down } => f
                .debug_struct("Key")
                .field("code", code)
                .field("is_down", is_down)
                .finish(),
            Self::Modifiers(modifiers) => f
                .debug_struct("Modifiers")
                .field("raw", &modifiers.0)
                .finish(),
            Self::Text(text) => write!(f, "Text({} bytes)", text.len()),
            Self::Letter(letter) => write!(f, "Letter({} bytes)", letter.len()),
            Self::Copy => f.write_str("Copy"),
            Self::Paste { text, yields } => {
                write!(f, "Paste({} bytes, yields={yields})", text.len())
            }
        }
    }
}

/// What a device holds down on the host right now (saved so the next start releases it after a crash).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandsHeld {
    #[serde(default)]
    pub buttons: Vec<ScreenButton>,
    #[serde(default)]
    pub modifiers: ScreenModifiers,
    /// Virtual key codes currently held down via [`Hand::Key`] (including modifier keys sent as key events).
    #[serde(default)]
    pub keys: Vec<u16>,
}

impl HandsHeld {
    pub fn is_empty(&self) -> bool {
        self.buttons.is_empty() && self.modifiers.is_empty() && self.keys.is_empty()
    }
}

/// The other side may say anything: numbers that are none, a button that is let go twice, a key that stays down for ever.
#[derive(Clone, Default)]
pub struct HandsRule {
    modifiers: ScreenModifiers,
    buttons: Vec<ScreenButton>,
    keys: Vec<u16>,
    place: ScreenPoint,
    clip: ScreenClip,
}

impl Default for ScreenPoint {
    fn default() -> Self {
        Self::new(0.0, 0.0)
    }
}

impl HandsRule {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn modifiers(&self) -> ScreenModifiers {
        self.modifiers
    }

    /// What stays down on that computer when nobody lets go of it.
    pub fn held(&self) -> HandsHeld {
        HandsHeld {
            buttons: self.buttons.clone(),
            modifiers: self.modifiers,
            keys: self.keys.clone(),
        }
    }

    pub fn holds_something(&self) -> bool {
        !self.buttons.is_empty() || !self.keys.is_empty() || !self.modifiers.is_empty()
    }

    /// `size`: the display's size, in points.
    pub fn heed(&mut self, hand: Hand, size: ScreenSize) -> Vec<HandAct> {
        match hand {
            Hand::Move { point } => {
                let Some(to) = Self::place(point, size) else {
                    return Vec::new();
                };
                self.place = to;
                vec![HandAct::Move {
                    point: to,
                    held: self.buttons.first().copied(),
                }]
            }
            Hand::Button {
                button,
                is_down,
                count,
                at,
            } => {
                let Some(to) = Self::place(at, size) else {
                    return Vec::new();
                };
                if self.buttons.contains(&button) == is_down {
                    return Vec::new();
                }
                self.place = to;
                if is_down {
                    self.buttons.push(button);
                } else {
                    self.buttons.retain(|held| *held != button);
                }
                vec![HandAct::Button {
                    button,
                    is_down,
                    count: count.clamp(1, 3),
                    at: to,
                }]
            }
            Hand::Scroll { x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return Vec::new();
                }
                let x = x.clamp(-4_000.0, 4_000.0).round() as i64;
                let y = y.clamp(-4_000.0, 4_000.0).round() as i64;
                if x == 0 && y == 0 {
                    Vec::new()
                } else {
                    vec![HandAct::Scroll { x, y }]
                }
            }
            Hand::Key { code, is_down } => {
                if !(0..128).contains(&code) {
                    return Vec::new();
                }
                let code = code as u16;
                if is_down {
                    if !self.keys.contains(&code) {
                        self.keys.push(code);
                    }
                } else {
                    if !self.keys.contains(&code) {
                        return Vec::new();
                    }
                    self.keys.retain(|held| *held != code);
                }
                vec![HandAct::Key { code, is_down }]
            }
            Hand::Modifiers { modifiers } => {
                let next = modifiers.intersection(ScreenModifiers::ALL);
                if next == self.modifiers {
                    return Vec::new();
                }
                self.modifiers = next;
                vec![HandAct::Modifiers(next)]
            }
            Hand::Text { text } => {
                let kept: String = text
                    .chars()
                    .take(Hand::MAX_TEXT)
                    .collect::<String>()
                    .replace("\r\n", "\n")
                    .chars()
                    .filter(|&ch| ch == '\n' || ch == '\t' || !is_control(ch))
                    .collect();
                if kept.is_empty() {
                    Vec::new()
                } else {
                    vec![HandAct::Text(kept)]
                }
            }
            Hand::Letter { letter } => {
                let one_grapheme = letter.graphemes(true).count() == 1;
                let fits = letter.len() <= 16;
                let safe = letter.chars().all(|ch| !is_control(ch));
                if one_grapheme && fits && safe {
                    vec![HandAct::Letter(letter)]
                } else {
                    Vec::new()
                }
            }
            Hand::Copy {} => vec![HandAct::Copy],
            Hand::Paste {
                part,
                is_last,
                yields,
            } => self
                .clip
                .take(&part, is_last)
                .map(|text| vec![HandAct::Paste { text, yields }])
                .unwrap_or_default(),
        }
    }

    /// The device is gone, or may not any more: nothing stays held down.
    pub fn let_go(&mut self) -> Vec<HandAct> {
        let mut acts = Vec::with_capacity(self.buttons.len() + self.keys.len() + 1);
        for button in self.buttons.drain(..) {
            acts.push(HandAct::Button {
                button,
                is_down: false,
                count: 1,
                at: self.place,
            });
        }
        for code in self.keys.drain(..) {
            acts.push(HandAct::Key {
                code,
                is_down: false,
            });
        }
        if !self.modifiers.is_empty() {
            self.modifiers = ScreenModifiers::NONE;
            acts.push(HandAct::Modifiers(ScreenModifiers::NONE));
        }
        self.clip.clear();
        acts
    }

    fn place(point: ScreenPoint, size: ScreenSize) -> Option<ScreenPoint> {
        if !point.x.is_finite() || !point.y.is_finite() || size.width <= 0 || size.height <= 0 {
            return None;
        }
        let x = point.x.clamp(0.0, 1.0) * (size.width - 1) as f64;
        let y = point.y.clamp(0.0, 1.0) * (size.height - 1) as f64;
        Some(ScreenPoint::new(x, y))
    }
}

fn is_control(ch: char) -> bool {
    ch.is_control()
}
