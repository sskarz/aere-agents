//! What a project is besides its name: the folders it works in, none or
//! several, and its icon (a stamp, or a picture the person chose).

use serde::{Deserialize, Serialize};

/// The longest name a project may have, in characters.
pub const MAX_PROJECT_NAME: usize = 80;
/// The most folders one project may have.
pub const MAX_PROJECT_FOLDERS: usize = 32;
/// The largest picture a project's icon may be, before base64: clients make it small themselves.
pub const MAX_ICON_BYTES: usize = 1024 * 1024;

/// What kind of picture `bytes` are, whatever the file is called: how its name ends. No SVG: that is a program's text more than a picture.
pub fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    let starts = |with: &[u8]| bytes.starts_with(with);
    match () {
        () if starts(b"\x89PNG\r\n\x1a\n") => Some("png"),
        () if starts(b"\xff\xd8\xff") => Some("jpg"),
        () if starts(b"GIF8") => Some("gif"),
        () if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => Some("webp"),
        () => None,
    }
}

/// Characters that show nothing: they turn the direction of what follows, or
/// say something only a program reads. The two joiners are left (U+200C and
/// U+200D): some languages and emoji need them.
pub fn unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// A project's name as it is kept: one line that can be read, not too long, never empty.
pub fn project_name(said: &str) -> String {
    let one_line: String = said
        .chars()
        .filter(|c| !unseen(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let name: String = one_line.trim().chars().take(MAX_PROJECT_NAME).collect();
    let name = name.trim_end();
    if name.is_empty() {
        "Untitled project".to_owned()
    } else {
        name.to_owned()
    }
}

/// A folder a project works in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkFolder {
    pub path: String,
    /// Every thread gets its own copy of it (git only), or they all work
    /// right in it.
    #[serde(default)]
    pub own_copy: bool,
    /// It has saved versions (git), so there can be copies.
    #[serde(default)]
    pub is_git: bool,
}

impl WorkFolder {
    pub fn name(&self) -> &str {
        folder_name(&self.path)
    }
}

/// The last part of a path, of either kind of computer.
pub fn folder_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

/// A folder the person picks for a project. No `own_copy`: a copy each where
/// there can be copies.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PickedFolder {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_copy: Option<bool>,
}

/// A folder of the engine's computer, as the person may pick it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FoundFolder {
    pub path: String,
    /// Only one that is looked at by itself (`Request::LookAtFolder`) says
    /// so.
    #[serde(default)]
    pub is_git: bool,
    /// The same: it is one, but this Mac has no git before Apple's developer
    /// tools are there, so there can't be copies yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_tools: bool,
    /// The same: when something in it changed last, as far as the folder itself and git's list of its files say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at_ms: Option<i64>,
}

/// The shapes of a stamp. One that an older version doesn't know is a star.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum StampShape {
    Rocket,
    Leaf,
    Bolt,
    Heart,
    Flag,
    Book,
    Pencil,
    Flask,
    Globe,
    Moon,
    Spiral,
    #[default]
    #[serde(other)]
    Star,
}

impl StampShape {
    /// In the order they are offered.
    pub const ALL: [Self; 12] = [
        Self::Star,
        Self::Rocket,
        Self::Leaf,
        Self::Bolt,
        Self::Heart,
        Self::Flag,
        Self::Book,
        Self::Pencil,
        Self::Flask,
        Self::Globe,
        Self::Moon,
        Self::Spiral,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Star => "star",
            Self::Rocket => "rocket",
            Self::Leaf => "leaf",
            Self::Bolt => "bolt",
            Self::Heart => "heart",
            Self::Flag => "flag",
            Self::Book => "book",
            Self::Pencil => "pencil",
            Self::Flask => "flask",
            Self::Globe => "globe",
            Self::Moon => "moon",
            Self::Spiral => "spiral",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Star => "Star",
            Self::Rocket => "Rocket",
            Self::Leaf => "Leaf",
            Self::Bolt => "Bolt",
            Self::Heart => "Heart",
            Self::Flag => "Flag",
            Self::Book => "Book",
            Self::Pencil => "Pencil",
            Self::Flask => "Flask",
            Self::Globe => "Globe",
            Self::Moon => "Moon",
            Self::Spiral => "Spiral",
        }
    }
}

/// The inks a stamp is drawn in. `Ink` is the colour of the text.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum StampInk {
    Red,
    Blue,
    Moss,
    Ochre,
    Plum,
    #[default]
    #[serde(other)]
    Ink,
}

impl StampInk {
    /// In the order they are offered.
    pub const ALL: [Self; 6] = [
        Self::Red,
        Self::Blue,
        Self::Moss,
        Self::Ochre,
        Self::Plum,
        Self::Ink,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Blue => "blue",
            Self::Moss => "moss",
            Self::Ochre => "ochre",
            Self::Plum => "plum",
            Self::Ink => "ink",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Blue => "Blue",
            Self::Moss => "Moss",
            Self::Ochre => "Ochre",
            Self::Plum => "Plum",
            Self::Ink => "Ink",
        }
    }
}

/// A project's stamp: a small drawing in one of six inks.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Stamp {
    #[serde(default)]
    pub shape: StampShape,
    #[serde(default)]
    pub ink: StampInk,
}

impl Stamp {
    /// A new project's: a star, in the ink `n` picks.
    pub fn star(n: usize) -> Self {
        Self {
            shape: StampShape::Star,
            ink: StampInk::ALL[n % StampInk::ALL.len()],
        }
    }

    /// `stamp:star:red`, as the Mac app and the iPhone app write it.
    pub fn name(self) -> String {
        format!("stamp:{}:{}", self.shape.id(), self.ink.id())
    }

    /// The stamp with that name. What isn't known in it is a star or plain
    /// ink; what isn't a stamp's name at all is `None`.
    pub fn named(name: &str) -> Option<Self> {
        let mut parts = name.split(':');
        if parts.next() != Some("stamp") {
            return None;
        }
        let shape = parts.next().unwrap_or_default();
        let ink = parts.next().unwrap_or_default();
        Some(Self {
            shape: StampShape::ALL
                .into_iter()
                .find(|s| s.id() == shape)
                .unwrap_or_default(),
            ink: StampInk::ALL
                .into_iter()
                .find(|i| i.id() == ink)
                .unwrap_or_default(),
        })
    }
}

/// The icon the person picks for a project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NewIcon {
    Stamp {
        stamp: Stamp,
    },
    /// A small picture (PNG, JPEG, GIF or WebP) in base64, at most
    /// [`MAX_ICON_BYTES`] of it.
    Picture {
        data: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_short_line() {
        assert_eq!(project_name("  Trip\nto Japan \t"), "Trip to Japan");
        assert_eq!(project_name(" \n "), "Untitled project");
        assert_eq!(project_name(&"é".repeat(200)).chars().count(), 80);
        // Cut right after a space.
        let long = format!("{} b", "a".repeat(79));
        assert_eq!(project_name(&long), "a".repeat(79));
    }

    #[test]
    fn a_folder_is_named_by_its_last_part() {
        for (path, name) in [
            ("/Users/x/app", "app"),
            ("/Users/x/app/", "app"),
            (r"C:\code\app", "app"),
            ("/", "/"),
            ("app", "app"),
        ] {
            assert_eq!(folder_name(path), name, "{path}");
        }
    }

    #[test]
    fn stamps_keep_their_names() {
        for shape in StampShape::ALL {
            for ink in StampInk::ALL {
                let stamp = Stamp { shape, ink };
                assert_eq!(Stamp::named(&stamp.name()), Some(stamp));
                let json = serde_json::to_value(stamp).unwrap();
                assert_eq!(
                    json,
                    serde_json::json!({ "shape": shape.id(), "ink": ink.id() })
                );
                assert_eq!(serde_json::from_value::<Stamp>(json).unwrap(), stamp);
            }
        }
    }

    #[test]
    fn a_stamp_from_a_newer_version_is_a_star() {
        let plain = Stamp::default();
        assert_eq!((plain.shape, plain.ink), (StampShape::Star, StampInk::Ink));
        let newer = serde_json::json!({ "shape": "teapot", "ink": "gold" });
        assert_eq!(serde_json::from_value::<Stamp>(newer).unwrap(), plain);
        assert_eq!(Stamp::named("stamp:teapot:gold"), Some(plain));
        assert_eq!(Stamp::named("stamp"), Some(plain));
        assert_eq!(Stamp::named("picture"), None);
        assert_eq!(Stamp::named("folder"), None);
    }
}
