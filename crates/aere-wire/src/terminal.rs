//! A terminal of one machine on another one. The shell belongs to the machine it runs on: it goes on when the device sleeps or loses its line,
//! and the device takes it up again where it was. What the shell writes is numbered by its bytes, so nothing is missed and nothing comes twice.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::Id;

/// One terminal, as lists show it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Terminal {
    pub id: Id,
    /// The program in front, "zsh" or "npm".
    pub name: String,
    /// "~/code/app": where it was opened.
    pub folder: String,
    /// The chat it was opened from, and the project that is of (one nobody has written in yet has no chat).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Id>,
    /// Seconds since 1970.
    pub began: f64,
    /// Something else than its shell runs in it.
    pub is_busy: bool,
}

impl Terminal {
    /// No more than a page can show.
    pub const MOST: usize = 200;

    /// What another machine lists: each once, and not too many.
    pub fn list(said: Vec<Self>) -> Vec<Self> {
        let mut known = HashSet::new();
        said.into_iter()
            .take(Self::MOST)
            .filter(|one| known.insert(one.id))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalSize {
    pub columns: i64,
    pub rows: i64,
}

impl TerminalSize {
    pub fn new(columns: u16, rows: u16) -> Self {
        Self {
            columns: columns.into(),
            rows: rows.into(),
        }
    }

    /// Columns and rows that a program can work with, whatever the other machine says.
    pub fn bounded(self) -> (u16, u16) {
        let within =
            |count: i64, least, most| u16::try_from(count.clamp(least, most)).unwrap_or_default();
        (within(self.columns, 10, 1_000), within(self.rows, 3, 500))
    }
}

/// ([`crate::BytesMessage::Open`]'s `what`) Which one, or a new one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOpening {
    /// Made by the device, so that one asked for twice is opened once.
    pub terminal: Id,
    /// A new one starts in the folder that this chat works in, or else in this project's. Neither: in the person's home.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Id>,
    /// It is to be there already.
    pub is_known: bool,
    pub size: TerminalSize,
    /// The device has everything up to here on screen. `None`: nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub have: Option<i64>,
}

/// What travels beside the bytes ([`crate::BytesMessage::Word`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalWord {
    /// From the device: its window has this size, and the person works there now. To it: another one's has, so lines break as there.
    Size {
        #[serde(rename = "_0")]
        size: TerminalSize,
    },
    /// From the device: the person closed it, and what runs in it ends.
    Close {},
    /// To the device: the bytes that follow begin here. Where that isn't what it has, it begins with an empty screen, and with `modes` first.
    /// Up to `live` it was written before: a program that asked its terminal something in there waits for no answer any more.
    From {
        #[serde(rename = "_0")]
        place: i64,
        modes: String,
        live: i64,
    },
    /// To the device: whether it is the one in use. When several look at a terminal, only that one answers what a program asks it.
    InUse {
        #[serde(rename = "_0")]
        is_in_use: bool,
    },
    /// To the device: its shell ended by itself.
    Ended {
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
    },
}

/// The switches a program sets in a terminal that a screen drawn from the middle would miss: the second screen that editors use, a hidden
/// cursor, the mouse, marked pastes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalModes {
    switches: BTreeMap<u32, bool>,
    place: Place,
    numbers: Vec<u32>,
}

/// Of `ESC [ ? 1 ; 2 h`, which may come in parts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Place {
    #[default]
    Text,
    Escape,
    Bracket,
    Numbers,
}

const ESCAPE: u8 = 0x1B;

impl TerminalModes {
    const KEPT: [u32; 12] = [
        1, 7, 25, 47, 1_000, 1_002, 1_003, 1_004, 1_006, 1_047, 1_049, 2_004,
    ];
    const MOST_NUMBERS: usize = 16;

    pub fn read(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.place = match (self.place, byte) {
                (Place::Text, ESCAPE)
                | (Place::Escape | Place::Bracket | Place::Numbers, ESCAPE) => Place::Escape,
                (Place::Escape, b'[') => Place::Bracket,
                (Place::Escape, b'c') => {
                    // Everything as at the start.
                    self.switches.clear();
                    Place::Text
                }
                (Place::Bracket, b'?') => {
                    self.numbers.clear();
                    self.numbers.push(0);
                    Place::Numbers
                }
                (Place::Numbers, b'0'..=b'9') => {
                    if let Some(number) = self.numbers.last_mut() {
                        *number = (*number * 10 + u32::from(byte - b'0')).min(100_000);
                    }
                    Place::Numbers
                }
                (Place::Numbers, b';') if self.numbers.len() < Self::MOST_NUMBERS => {
                    self.numbers.push(0);
                    Place::Numbers
                }
                (Place::Numbers, b'h' | b'l') => {
                    let kept = self.numbers.drain(..);
                    let kept = kept.filter(|number| Self::KEPT.contains(number));
                    self.switches
                        .extend(kept.map(|number| (number, byte == b'h')));
                    Place::Text
                }
                _ => Place::Text,
            };
        }
    }

    /// What puts an empty screen in the state the terminal was in.
    pub fn text(&self) -> String {
        let all = self.switches.iter();
        all.map(|(number, is_on)| format!("\u{1B}[?{number}{}", if *is_on { 'h' } else { 'l' }))
            .collect()
    }
}
