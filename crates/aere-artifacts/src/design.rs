//! A design: frames, each an HTML page of its own, on one canvas. Its `design.json` says where they stand, and holds the person's notes and
//! lines and the agent's dials. The canvas that draws it (`assets/canvas`, the same files as in Aere's Mac and iPhone apps) reads the file by
//! the same rules; both are held to `assets/canvas/design-cases.json`. Slides are a design too, whose frames are all alike and stand in their
//! order.
//!
//! An agent writes `design.json`, so nothing in it is trusted: [`Design::read`] keeps only what can be drawn, and never fails.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use icu_properties::props::GeneralCategory;
use serde_json::{Map, Value};

use crate::words::{category, is_unseen};

/// The main file of a design.
pub const DESIGN_FILE: &str = "design.json";
const GAP: f64 = 96.0;
/// As wide as a page is that doesn't say.
pub(crate) const WIDE: f64 = 1_280.0;
/// How wide and high every slide is.
pub const SLIDE: (f64, f64) = (1_280.0, 720.0);

const FRAMES: usize = 40;
const PAGES: usize = 24;
const COVERS: usize = 24;
const NOTES: usize = 100;
const LINES: usize = 400;
const POINTS: usize = 4_000;
const DIALS: usize = 24;
const OPTIONS: usize = 12;
const NAME: usize = 60;
const WORDS: usize = 2_000;
/// Of a `design.json`. A longer one says nothing.
pub(crate) const BYTES: usize = 4_000_000;
const SIDE: f64 = 20_000.0;
const PLACE: f64 = 200_000.0;

/// The files of a design, by name.
pub(crate) type Files = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub id: String,
    pub name: String,
    /// The page in it: "page.html", "screens/pay.html".
    pub file: String,
    pub width: f64,
    pub x: f64,
    pub y: f64,
    /// `None`: as tall as its page.
    pub height: Option<f64>,
    /// Optional tab/page this frame belongs to (e.g. "Mac", "iPhone", "Rust").
    pub page: Option<String>,
    /// Optional states/surfaces this frame covers (e.g. `["Duo open", "Duo cover"]`).
    pub covers: Vec<String>,
    /// Its page isn't there yet, and nobody gave it a width: `design.json` goes on without one, so that the page can still say it.
    pub(crate) awaits_width: bool,
    /// Nobody gave it a place, and it stands beside one that awaits its width: `design.json` goes on without one, so that they don't overlap.
    pub(crate) awaits_place: bool,
}

/// A group of two or more frames whose bounding boxes overlap on the same page/canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameOverlap {
    pub page: Option<String>,
    pub files: Vec<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub text: String,
}

/// A stroke of the pen.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub id: String,
    /// x, y, x, y…
    pub points: Vec<f64>,
}

/// Something the agent made adjustable in this design.
#[derive(Clone, Debug, PartialEq)]
pub struct Dial {
    pub id: String,
    pub name: String,
    pub kind: DialKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DialKind {
    Color {
        value: String,
        options: Vec<String>,
    },
    Range {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        unit: String,
    },
    Switch(bool),
    Choice {
        value: String,
        options: Vec<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Design {
    /// Its frames are slides: all alike, one after the other. Whether they are is the artifact's kind, whatever a file says.
    pub is_slides: bool,
    /// Optional ordered canvas page tabs (e.g. `["Mac", "iPhone", "Rust"]`). Empty for legacy single-canvas designs and slides.
    pub pages: Vec<String>,
    pub frames: Vec<Frame>,
    pub notes: Vec<Note>,
    pub lines: Vec<Line>,
    pub dials: Vec<Dial>,
}

/// What the person changed on the canvas: the whole `design.json`, and the pages that changed (`None`: gone).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drawn {
    pub design: Vec<u8>,
    pub files: BTreeMap<String, Option<Vec<u8>>>,
}

/// One frame, note, line or dial as `design.json` says it, in that order.
type Fields = Vec<(&'static str, Value)>;
type Item = Map<String, Value>;

/// What a `design.json` says. Nothing, if it isn't one.
fn raw(data: &[u8]) -> Item {
    if data.len() > BYTES {
        return Item::new();
    }
    serde_json::from_slice(data).unwrap_or_default()
}

impl Design {
    /// True when the design defines at least two canvas page tabs.
    pub fn shows_page_tabs(&self) -> bool {
        !self.is_slides && self.pages.len() >= 2
    }

    /// Unrecognized keys in `design.json` ignored while parsing, sorted and deduplicated.
    pub fn dropped_keys(data: &[u8]) -> Vec<String> {
        let root = raw(data);
        if root.is_empty() {
            return Vec::new();
        }
        let known = |keys: &[&str], key: &str| keys.contains(&key);
        const TOP: [&str; 6] = ["slides", "pages", "frames", "notes", "lines", "dials"];
        const FRAME: [&str; 9] = [
            "id", "name", "file", "width", "height", "x", "y", "page", "covers",
        ];
        const NOTE: [&str; 6] = ["id", "x", "y", "width", "height", "text"];
        const LINE: [&str; 2] = ["id", "points"];
        const DIAL: [&str; 9] = [
            "id", "name", "kind", "value", "options", "min", "max", "step", "unit",
        ];
        let mut dropped = BTreeSet::new();
        for key in root.keys() {
            if !known(&TOP, key) {
                dropped.insert(key.clone());
            }
        }
        let collect = |name: &str, keys: &[&str], out: &mut BTreeSet<String>| {
            for item in items(root.get(name), FRAMES) {
                for key in item.keys() {
                    if !known(keys, key) {
                        out.insert(format!("{name}.{key}"));
                    }
                }
            }
        };
        collect("frames", &FRAME, &mut dropped);
        collect("notes", &NOTE, &mut dropped);
        collect("lines", &LINE, &mut dropped);
        collect("dials", &DIAL, &mut dropped);
        dropped.into_iter().collect()
    }

    /// Groups of frames on the same page/canvas whose bounding boxes overlap (empty for slides).
    /// Frames without an explicit height use 800 as their fallback height.
    pub fn overlapping_frames(&self) -> Vec<FrameOverlap> {
        if self.is_slides || self.frames.len() < 2 {
            return Vec::new();
        }
        let groups: Vec<(Option<String>, Vec<&Frame>)> = if self.shows_page_tabs() {
            self.pages
                .iter()
                .map(|tab| {
                    let frames = self
                        .frames_on(Some(tab))
                        .into_iter()
                        .filter(|frame| !frame.awaits_place)
                        .collect();
                    (Some(tab.clone()), frames)
                })
                .collect()
        } else {
            vec![(
                None,
                self.frames
                    .iter()
                    .filter(|frame| !frame.awaits_place)
                    .collect(),
            )]
        };
        let intersects = |a: &Frame, b: &Frame| {
            let (ah, bh) = (a.height.unwrap_or(800.0), b.height.unwrap_or(800.0));
            a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + ah && b.y < a.y + bh
        };
        let mut found = Vec::new();
        for (page, group) in groups.into_iter().filter(|(_, group)| group.len() >= 2) {
            let mut visited = vec![false; group.len()];
            for start in 0..group.len() {
                if visited[start] {
                    continue;
                }
                let mut stack = vec![start];
                visited[start] = true;
                let mut component: Vec<&Frame> = Vec::new();
                while let Some(index) = stack.pop() {
                    let current = group[index];
                    component.push(current);
                    for other in 0..group.len() {
                        if !visited[other] && intersects(current, group[other]) {
                            visited[other] = true;
                            stack.push(other);
                        }
                    }
                }
                if component.len() < 2 {
                    continue;
                }
                let mut files: Vec<String> =
                    component.iter().map(|frame| frame.file.clone()).collect();
                files.sort();
                let first = component[0];
                let same_origin = component
                    .iter()
                    .all(|frame| frame.x == first.x && frame.y == first.y);
                found.push(FrameOverlap {
                    page: page.clone(),
                    files,
                    x: same_origin.then_some(first.x),
                    y: same_origin.then_some(first.y),
                });
            }
        }
        found
    }

    /// Frames belonging to `page`, or all frames when the design has fewer than two page tabs or `page` is `None`.
    /// On the first tab, legacy unassigned frames and frames whose page exceeded the tab cap remain accessible.
    pub fn frames_on<'a>(&'a self, page: Option<&str>) -> Vec<&'a Frame> {
        match (self.shows_page_tabs(), page) {
            (true, Some(page)) => {
                let is_first = self.pages.first().map(String::as_str) == Some(page);
                self.frames
                    .iter()
                    .filter(|frame| match frame.page.as_deref() {
                        Some(p) if p == page => true,
                        None => is_first,
                        Some(p) => is_first && !self.pages.iter().any(|known| known == p),
                    })
                    .collect()
            }
            _ => self.frames.iter().collect(),
        }
    }

    // Reading.

    pub fn read(data: &[u8]) -> Self {
        Self::from_raw(&raw(data), None)
    }

    pub(crate) fn of(files: &Files) -> Self {
        files
            .get(DESIGN_FILE)
            .map_or_else(Self::default, |data| Self::read(data))
    }

    /// As an agent hands them over: a frame that `design.json` gives no width is as wide as its page says it is made for, and pages without a
    /// `design.json` are its frames. And the pages whose width neither says.
    pub(crate) fn handed_over(files: &Files) -> (Self, Vec<String>) {
        let raw = files.get(DESIGN_FILE).map(|data| raw(data));
        let mut design = Self::from_raw(raw.as_ref().unwrap_or(&Item::new()), Some(files));
        if raw.is_none() {
            design.add_pages(files);
        }
        let items = items(raw.as_ref().and_then(|raw| raw.get("frames")), FRAMES);
        // (A page listed twice is one frame, the first.)
        let mut given = HashMap::new();
        for item in items {
            if let Some(file) = text(item, "file") {
                let has_width = number(item, "width", 40.0, SIDE).is_some();
                given.entry(file).or_insert(has_width);
            }
        }
        let files_of = design.frames.iter().map(|frame| &frame.file);
        let widthless = files_of
            .filter(|file| given.get(file.as_str()) != Some(&true))
            .filter(|file| files.get(*file).and_then(|page| width_of(page)).is_none());
        let widthless = widthless.cloned().collect();
        (design, widthless)
    }

    /// Whether `data` is a `design.json`: what isn't reads as an empty design.
    pub(crate) fn is_one(data: &[u8]) -> bool {
        data.len() <= BYTES && serde_json::from_slice::<Item>(data).is_ok()
    }

    fn from_raw(raw: &Item, pages: Option<&Files>) -> Self {
        let mut design = Self {
            is_slides: raw.get("slides") == Some(&Value::Bool(true)),
            ..Self::default()
        };
        let mut taken = HashSet::new();
        let mut files = HashSet::new();
        let mut parsed_pages: Vec<String> = Vec::new();
        if let Some(Value::Array(raw_pages)) = raw.get("pages") {
            for item in raw_pages.iter().take(PAGES) {
                let name = line(item.as_str(), NAME);
                if !name.is_empty() && !parsed_pages.contains(&name) {
                    parsed_pages.push(name);
                }
            }
        }
        let mut right = 0.0;
        for item in items(raw.get("frames"), FRAMES) {
            let Some(file) = text(item, "file").filter(|file| is_page(file)) else {
                continue;
            };
            if !files.insert(file) {
                continue;
            }
            let plain = plain_name(file);
            let id = free(
                &given_id(item).unwrap_or_else(|| id_from(plain)),
                &mut taken,
            );
            let page = || width_of(pages?.get(file)?);
            let given = number(item, "width", 40.0, SIDE);
            let width = whole(given.or_else(page).unwrap_or(WIDE));
            let height = item
                .get("height")
                .filter(|given| !given.is_null())
                .map(|_| whole(number(item, "height", 40.0, SIDE).unwrap_or(800.0)));
            let x = whole(number(item, "x", -PLACE, PLACE).unwrap_or(right));
            let y = whole(number(item, "y", -PLACE, PLACE).unwrap_or(0.0));
            right = f64::max(right, x + width + GAP);
            let awaits_place = number(item, "x", -PLACE, PLACE).is_none()
                && design.frames.iter().any(|frame| frame.awaits_width);
            let raw_page = line(text(item, "page"), NAME);
            let frame_page = (!raw_page.is_empty()).then_some(raw_page);
            if let Some(ref name) = frame_page
                && !parsed_pages.contains(name)
                && parsed_pages.len() < PAGES
            {
                parsed_pages.push(name.clone());
            }
            let mut covers: Vec<String> = Vec::new();
            if let Some(Value::Array(raw_covers)) = item.get("covers") {
                for cover in raw_covers.iter().take(COVERS) {
                    let label = line(cover.as_str(), NAME);
                    if !label.is_empty() && !covers.contains(&label) {
                        covers.push(label);
                    }
                }
            }
            design.frames.push(Frame {
                id,
                name: or(line(text(item, "name"), NAME), plain),
                file: file.to_owned(),
                width,
                x,
                y,
                height,
                page: frame_page,
                covers,
                awaits_width: given.is_none()
                    && pages.is_some_and(|pages| !pages.contains_key(file)),
                awaits_place,
            });
        }
        if !design.is_slides {
            design.pages = parsed_pages;
        }
        design.line_up();
        // (Slides have no notes and no lines.)
        let beside = |name| raw.get(name).filter(|_| !design.is_slides);
        for item in items(beside("notes"), NOTES) {
            let at = |key| whole(number(item, key, -PLACE, PLACE).unwrap_or(0.0));
            design.notes.push(Note {
                id: free(&given_id(item).unwrap_or_else(|| "note".into()), &mut taken),
                x: at("x"),
                y: at("y"),
                width: whole(number(item, "width", 80.0, 2_000.0).unwrap_or(240.0)),
                height: whole(number(item, "height", 60.0, 2_000.0).unwrap_or(180.0)),
                text: cut(text(item, "text").unwrap_or_default(), WORDS).to_owned(),
            });
        }
        for item in items(beside("lines"), LINES) {
            let Some(Value::Array(given)) = item.get("points") else {
                continue;
            };
            let points: Option<Vec<f64>> = given
                .iter()
                .take(POINTS)
                .map(|point| point.as_f64().filter(|at| at.abs() <= PLACE))
                .collect();
            let Some(points) = points.filter(|all| all.len() >= 4 && all.len() % 2 == 0) else {
                continue;
            };
            let id = free(&given_id(item).unwrap_or_else(|| "line".into()), &mut taken);
            design.lines.push(Line { id, points });
        }
        let mut names = HashSet::new();
        for item in items(raw.get("dials"), DIALS) {
            let Some(id) = given_id(item).filter(|id| !names.contains(id)) else {
                continue;
            };
            let Some(kind) = dial(item) else {
                continue;
            };
            names.insert(id.clone());
            design.dials.push(Dial {
                name: or(line(text(item, "name"), NAME), &id),
                id,
                kind,
            });
        }
        design
    }

    /// The width of the last frame that has one: a page that comes alone and says none is as wide.
    pub(crate) fn last_width(&self) -> Option<f64> {
        let mut known = self.frames.iter().filter(|frame| !frame.awaits_width);
        known.next_back().map(|frame| frame.width)
    }

    /// The design in `files`, and which of its frames still wait for their page to know their width.
    pub(crate) fn waiting(files: &Files, is_slides: bool) -> Self {
        let raw = raw(files.get(DESIGN_FILE).map_or(&[], Vec::as_slice));
        let design = Self::from_raw(&raw, Some(files));
        match is_slides || design.is_slides {
            true => Self::of_kind(files, is_slides),
            false => design,
        }
    }

    /// What `files` hold, as what the artifact is.
    pub(crate) fn of_kind(files: &Files, is_slides: bool) -> Self {
        let mut design = Self::of(files);
        if design.is_slides != is_slides {
            design.is_slides = is_slides;
            // (Slides have less, and stand elsewhere.)
            design = Self::read(&design.write());
        }
        design
    }

    /// Slides stand in their order.
    fn line_up(&mut self) {
        if !self.is_slides {
            return;
        }
        let mut x = 0.0;
        for frame in &mut self.frames {
            (frame.width, frame.height) = (SLIDE.0, Some(SLIDE.1));
            (frame.x, frame.y) = (x, 0.0);
            x += SLIDE.0 + GAP;
        }
    }

    // Writing.

    /// As the canvas writes it: one thing to a line.
    pub fn write(&self) -> Vec<u8> {
        let part = |(name, items): (&str, Vec<Fields>)| {
            if items.is_empty() {
                return format!("  \"{name}\": []");
            }
            let items: Vec<_> = items
                .iter()
                .map(|fields| {
                    let fields: Vec<_> = fields
                        .iter()
                        .map(|(key, value)| format!("\"{key}\":{value}"))
                        .collect();
                    format!("    {{{}}}", fields.join(","))
                })
                .collect();
            format!("  \"{name}\": [\n{}\n  ]", items.join(",\n"))
        };
        let slides = self.is_slides.then(|| "  \"slides\": true".to_owned());
        let pages = (!self.is_slides && !self.pages.is_empty()).then(|| {
            let list = serde_json::to_string(&self.pages).unwrap_or_else(|_| "[]".to_owned());
            format!("  \"pages\": {list}")
        });
        let parts = (self.fields().into_iter())
            .filter(|(name, items)| *name == "frames" || !items.is_empty())
            .map(part);
        let parts: Vec<_> = slides.into_iter().chain(pages).chain(parts).collect();
        format!("{{\n{}\n}}\n", parts.join(",\n")).into_bytes()
    }

    fn fields(&self) -> [(&'static str, Vec<Fields>); 4] {
        let frame = |frame: &Frame| {
            let mut fields = vec![
                ("id", Value::from(frame.id.as_str())),
                ("name", frame.name.as_str().into()),
                ("file", frame.file.as_str().into()),
            ];
            if self.is_slides {
                return fields;
            }
            if !frame.awaits_width {
                fields.push(("width", written(frame.width)));
            }
            if !frame.awaits_place {
                fields.push(("x", written(frame.x)));
            }
            fields.push(("y", written(frame.y)));
            fields.extend(frame.height.map(|height| ("height", written(height))));
            fields.extend(
                frame
                    .page
                    .as_deref()
                    .map(|page| ("page", Value::from(page))),
            );
            if !frame.covers.is_empty() {
                let covers = frame.covers.iter().cloned().map(Value::from).collect();
                fields.push(("covers", Value::Array(covers)));
            }
            fields
        };
        let note = |note: &Note| {
            vec![
                ("id", Value::from(note.id.as_str())),
                ("x", written(note.x)),
                ("y", written(note.y)),
                ("width", written(note.width)),
                ("height", written(note.height)),
                ("text", note.text.as_str().into()),
            ]
        };
        let line = |line: &Line| {
            let points = line.points.iter().map(|at| written(*at)).collect();
            vec![
                ("id", Value::from(line.id.as_str())),
                ("points", Value::Array(points)),
            ]
        };
        let dial = |dial: &Dial| {
            let mut fields = vec![
                ("id", Value::from(dial.id.as_str())),
                ("name", dial.name.as_str().into()),
            ];
            match &dial.kind {
                DialKind::Color { value, options } => fields.extend([
                    ("kind", "color".into()),
                    ("options", options.clone().into()),
                    ("value", value.as_str().into()),
                ]),
                DialKind::Range {
                    value,
                    min,
                    max,
                    step,
                    unit,
                } => fields.extend([
                    ("kind", "range".into()),
                    ("min", written(*min)),
                    ("max", written(*max)),
                    ("step", written(*step)),
                    ("unit", unit.as_str().into()),
                    ("value", written(*value)),
                ]),
                DialKind::Switch(is_on) => {
                    fields.extend([("kind", "switch".into()), ("value", (*is_on).into())]);
                }
                DialKind::Choice { value, options } => fields.extend([
                    ("kind", "choice".into()),
                    ("options", options.clone().into()),
                    ("value", value.as_str().into()),
                ]),
            }
            fields
        };
        [
            ("frames", self.frames.iter().map(frame).collect()),
            ("notes", self.notes.iter().map(note).collect()),
            ("lines", self.lines.iter().map(line).collect()),
            ("dials", self.dials.iter().map(dial).collect()),
        ]
    }

    // Changing.

    /// The files of a design, or of slides, made of one page.
    pub(crate) fn of_page(page: Vec<u8>, is_slides: bool) -> Files {
        let file = if is_slides {
            "slide-1.html"
        } else {
            "page.html"
        };
        let mut design = Self {
            is_slides,
            ..Self::default()
        };
        design.add(file, width_of(&page).unwrap_or(WIDE));
        BTreeMap::from([
            (DESIGN_FILE.to_owned(), design.write()),
            (file.to_owned(), page),
        ])
    }

    /// A frame for `file`, to the right of the others. False: it has one, there is no room, or it isn't a page.
    /// On tabbed designs, new frames land on the first tab unless assigned explicitly with [`Self::add_on`].
    pub fn add(&mut self, file: &str, width: f64) -> bool {
        self.add_on(file, width, None)
    }

    /// Like [`Self::add`], placing the new frame on `page` when the design has 2+ tabs.
    /// Returns `false` if `page` names a tab that does not exist on a tabbed design.
    pub fn add_on(&mut self, file: &str, width: f64, page: Option<&str>) -> bool {
        if !is_page(file)
            || self.frames.len() >= FRAMES
            || self.frames.iter().any(|frame| frame.file == file)
        {
            return false;
        }
        let assigned_page = if self.shows_page_tabs() {
            match page {
                Some(name) if self.pages.iter().any(|known| known == name) => Some(name.to_owned()),
                Some(_) => return false,
                None => self.pages.first().cloned(),
            }
        } else {
            None
        };
        let mut taken: HashSet<String> = self.ids().map(str::to_owned).collect();
        let plain = plain_name(file);
        let mut letters = plain.chars();
        let first = letters.next().map(char::to_uppercase);
        let ends = self.frames.iter().map(|frame| frame.x + frame.width + GAP);
        self.frames.push(Frame {
            id: free(&id_from(plain), &mut taken),
            name: first.into_iter().flatten().chain(letters).collect(),
            file: file.to_owned(),
            width,
            x: ends.reduce(f64::max).unwrap_or(0.0),
            y: (self.frames.iter().map(|frame| frame.y))
                .reduce(f64::min)
                .unwrap_or(0.0),
            height: None,
            page: assigned_page,
            covers: Vec::new(),
            awaits_width: false,
            awaits_place: self.frames.iter().any(|frame| frame.awaits_width),
        });
        self.line_up();
        true
    }

    /// Pages that came without a `design.json`: side by side, the one people begin with first (slide 2 before slide 10), each as wide as it says it is
    /// made for.
    pub(crate) fn add_pages(&mut self, files: &Files) {
        const STARTS: [&str; 5] = ["index", "home", "start", "main", "welcome"];
        let rank = |file: &str| {
            let name = file.split('.').next().unwrap_or_default().to_lowercase();
            STARTS
                .iter()
                .position(|start| *start == name)
                .unwrap_or(STARTS.len())
        };
        let mut pages: Vec<_> = files.keys().filter(|file| !file.contains('/')).collect();
        pages.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| by_number(a, b)));
        for file in pages {
            self.add(file, width_of(&files[file]).unwrap_or(WIDE));
        }
    }

    /// Whether each frame has its page in `files`; else the file of the first that has none.
    pub(crate) fn missing<'a>(&'a self, files: &Files) -> Option<&'a str> {
        (self.frames.iter())
            .map(|frame| frame.file.as_str())
            .find(|file| !files.contains_key(*file))
    }

    /// `files` (the newest version's) with the person's change in them. `base` is the `design.json` that the canvas was showing: where another
    /// one was saved since, both stay, thing by thing, and where both changed the same the person's counts.
    pub(crate) fn applying(drawn: &Drawn, base: Option<&[u8]>, mut files: Files) -> Files {
        for (name, data) in drawn.files.iter().filter(|(name, _)| is_page(name)) {
            match data {
                Some(data) => files.insert(name.clone(), data.clone()),
                None => files.remove(name),
            };
        }
        let mut design = Self::read(&drawn.design);
        if let (Some(base), Some(theirs)) = (base, files.get(DESIGN_FILE))
            && theirs != base
        {
            let (old, new) = (Self::read(base), Self::read(theirs));
            let written = (drawn.files.iter())
                .filter(|(_, data)| data.is_some())
                .map(|(name, _)| name.as_str())
                .collect();
            design = Self::merged(&old, &design, new.clone(), &written);
            // (Somebody else took its page away: a frame that was only moved here goes too.)
            let has = |design: &Self, file: &str| design.frames.iter().any(|one| one.file == file);
            design.frames.retain(|frame| {
                files.contains_key(&frame.file) || !has(&old, &frame.file) || has(&new, &frame.file)
            });
        }
        // (One that has no page yet stays: its agent is still drawing it.)
        design.frames.retain(|frame| {
            files.contains_key(&frame.file) || drawn.files.get(&frame.file) != Some(&None)
        });
        design.wait_as(&Self::waiting(&files, false));
        files.insert(DESIGN_FILE.to_owned(), design.write());
        files
    }

    /// The canvas writes a width and a place for every frame. Those that nobody gave, as in `stored`, still wait for their page.
    fn wait_as(&mut self, stored: &Self) {
        let places = |design: &Self| Vec::from_iter(design.frames.iter().map(|frame| frame.x));
        let shown = places(self);
        // (A pen's line was drawn where the frames stand.)
        let is_drawn_on = !self.lines.is_empty();
        for frame in &mut self.frames {
            if let Some(was) = stored.frames.iter().find(|was| was.file == frame.file) {
                // (A size they picked is a width and a height.)
                let is_size = (was.width, was.height) == (frame.width, frame.height);
                frame.awaits_width = was.awaits_width && is_size;
                frame.awaits_place = was.awaits_place && was.x == frame.x && !is_drawn_on;
            }
        }
        // (One it stands beside was moved: it stays where the person sees it.)
        if places(&Self::read(&self.write())) != shown {
            for frame in &mut self.frames {
                frame.awaits_place = false;
            }
        }
    }

    /// `written`: the pages the person changed. A frame that somebody else took away meanwhile stays with such a page.
    fn merged(base: &Self, mine: &Self, mut theirs: Self, written: &BTreeSet<&str>) -> Self {
        fn by_id(items: Vec<Fields>) -> Vec<(String, Item)> {
            let id = |item: &Item| text(item, "id").unwrap_or_default().to_owned();
            (items.into_iter())
                .map(|fields| {
                    fields
                        .into_iter()
                        .map(|(key, value)| (key.to_owned(), value))
                        .collect()
                })
                .map(|item: Item| (id(&item), item))
                .collect()
        }
        let find = |all: &[(String, Item)], id: &str| {
            let found = all.iter().find(|(one, _)| one == id);
            found.map(|(_, item)| item.clone())
        };
        theirs.set_apart(mine, base);
        let mut raw = Item::new();
        for (((name, new), (_, old)), (_, own)) in (theirs.fields().into_iter())
            .zip(base.fields())
            .zip(mine.fields())
        {
            let (before, ours, after) = (by_id(old), by_id(own), by_id(new));
            let both = |id: &str| -> Option<Item> {
                let was = find(&before, id);
                let Some(mine) = find(&ours, id) else {
                    // (Gone: the person deleted it.)
                    return if was.is_none() {
                        find(&after, id)
                    } else {
                        None
                    };
                };
                let Some(mut result) = find(&after, id) else {
                    // The agent deleted it, and the person didn't touch it.
                    let is_written = text(&mine, "file").is_some_and(|file| written.contains(file));
                    return (Some(&mine) != was.as_ref() || is_written).then_some(mine);
                };
                let was = was.unwrap_or_default();
                let keys: BTreeSet<&String> = mine.keys().chain(was.keys()).collect();
                for key in keys {
                    if mine.get(key) != was.get(key) {
                        match mine.get(key) {
                            Some(value) => result.insert(key.clone(), value.clone()),
                            None => result.remove(key),
                        };
                    }
                }
                Some(result)
            };
            let own = ours.iter().filter(|(id, _)| find(&after, id).is_none());
            let all = (after.iter().chain(own))
                .filter_map(|(id, _)| both(id).map(Value::Object))
                .collect();
            raw.insert(name.to_owned(), Value::Array(all));
        }
        // (Which of the two they are doesn't change: that is the artifact's kind.)
        raw.insert("slides".to_owned(), mine.is_slides.into());
        if !mine.is_slides {
            let chosen_pages = if mine.pages != base.pages {
                &mine.pages
            } else {
                &theirs.pages
            };
            if !chosen_pages.is_empty() {
                raw.insert("pages".to_owned(), chosen_pages.clone().into());
            }
        }
        let mut result = Self::from_raw(&raw, None);
        if mine.is_slides {
            result.sort(base, mine, &theirs);
        }
        result
    }

    /// Slides in the person's order if they moved any, else in the other's. One that only the other has comes after the slide it stood after.
    fn sort(&mut self, base: &Self, mine: &Self, theirs: &Self) {
        let ids =
            |of: &Self| -> Vec<String> { of.frames.iter().map(|one| one.id.clone()).collect() };
        let (old, own, new) = (ids(base), ids(mine), ids(theirs));
        let of_both = |all: &[String], other: &[String]| -> Vec<String> {
            all.iter()
                .filter(|id| other.contains(id))
                .cloned()
                .collect()
        };
        let is_moved = of_both(&own, &old) != of_both(&old, &own);
        let (mut order, other) = if is_moved { (own, new) } else { (new, own) };
        for (at, id) in other.iter().enumerate() {
            if !order.contains(id) {
                let before = at
                    .checked_sub(1)
                    .and_then(|at| order.iter().position(|one| *one == other[at]));
                order.insert(before.map_or(0, |at| at + 1), id.clone());
            }
        }
        (self.frames).sort_by_key(|frame| {
            order
                .iter()
                .position(|id| *id == frame.id)
                .unwrap_or(usize::MAX)
        });
        self.line_up();
    }

    /// Both added something since `base` and called it the same ("note"): these are two things, and this one's gets another id.
    fn set_apart(&mut self, mine: &Self, base: &Self) {
        let known: HashSet<&str> = base.ids().collect();
        let mut taken: HashSet<String> = (base.ids().chain(mine.ids()).chain(self.ids()))
            .map(str::to_owned)
            .collect();
        let is_new = |id: &str| !known.contains(id);
        for frame in self.frames.iter_mut().filter(|frame| is_new(&frame.id)) {
            if (mine.frames.iter()).any(|own| own.id == frame.id && own.file != frame.file) {
                frame.id = free(&frame.id, &mut taken);
            }
        }
        for note in self.notes.iter_mut().filter(|note| is_new(&note.id)) {
            if (mine.notes.iter())
                .any(|own| own.id == note.id && (own.x, own.y) != (note.x, note.y))
            {
                note.id = free(&note.id, &mut taken);
            }
        }
        for line in self.lines.iter_mut().filter(|line| is_new(&line.id)) {
            if (mine.lines.iter()).any(|own| own.id == line.id && own.points != line.points) {
                line.id = free(&line.id, &mut taken);
            }
        }
    }

    fn ids(&self) -> impl Iterator<Item = &str> {
        let frames = self.frames.iter().map(|frame| frame.id.as_str());
        let notes = self.notes.iter().map(|note| note.id.as_str());
        let lines = self.lines.iter().map(|line| line.id.as_str());
        frames.chain(notes).chain(lines)
    }

    // Dials on a page.

    /// What the dials do to a page: custom properties (`var(--round)`), and for switches and choices an attribute on `<html>`
    /// (`html[data-card="off"]`). Three times `:root`, so that a page's own defaults don't win.
    fn dialled(&self) -> (String, BTreeMap<String, String>) {
        let mut styles = Vec::new();
        let mut attributes = BTreeMap::new();
        for dial in &self.dials {
            let name = format!("data-{}", dial.id.to_ascii_lowercase());
            match &dial.kind {
                DialKind::Color { value, .. } => styles.push(format!("--{}:{value}", dial.id)),
                DialKind::Range { value, unit, .. } => {
                    styles.push(format!("--{}:{}{unit}", dial.id, written(*value)));
                }
                DialKind::Switch(is_on) => {
                    attributes.insert(name, if *is_on { "on" } else { "off" }.to_owned());
                }
                DialKind::Choice { value, .. } => {
                    attributes.insert(name, value.clone());
                }
            }
        }
        let css = if styles.is_empty() {
            String::new()
        } else {
            format!(":root:root:root{{{}}}", styles.join(";"))
        };
        (css, attributes)
    }

    /// The same as HTML that goes before a page's own (after its doctype). An `<html>` tag that comes later only adds the attributes that
    /// aren't there yet, so these count. "" without dials.
    pub(crate) fn dialled_html(&self) -> String {
        let (css, attributes) = self.dialled();
        let mut html = String::new();
        if !attributes.is_empty() {
            html += "<html";
            // (Letters, digits, space, "._-": see `dial`.)
            for (name, value) in attributes {
                html += &format!(" {name}=\"{value}\"");
            }
            html += ">";
        }
        if !css.is_empty() {
            html += &format!("<style data-aere-own>{css}</style>");
        }
        html
    }
}

/// The width in a page's `<meta name="viewport" content="width=390">`. `None`: it says none, or the screen's own.
pub(crate) fn width_of(page: &[u8]) -> Option<f64> {
    let head = String::from_utf8_lossy(&page[..page.len().min(8_192)]).to_ascii_lowercase();
    let tag = head.match_indices("<meta").find_map(|(at, start)| {
        let rest = &head[at + start.len()..];
        let tag = &rest[..rest.find('>')?];
        let is_it = tag.starts_with(|c: char| c.is_ascii_whitespace()) && tag.contains("viewport");
        is_it.then_some(tag)
    })?;
    let width = tag.match_indices("width").find_map(|(at, word)| {
        let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        if tag[..at].ends_with(is_part) {
            return None;
        }
        let said = tag[at + word.len()..].trim_start().strip_prefix('=')?;
        let said = said.trim_start();
        let digits = said.bytes().take(5).take_while(u8::is_ascii_digit).count();
        (digits >= 2)
            .then(|| said[..digits].parse::<f64>().ok())
            .flatten()
    })?;
    (200.0..=4_000.0).contains(&width).then_some(width)
}

/// Raw link targets in `file` that aren't among `files` (capped at 10).
pub fn broken_link_targets(files: &Files, file: &str) -> Vec<String> {
    let Some(page) = files.get(file).map(|data| String::from_utf8_lossy(data)) else {
        return Vec::new();
    };
    const MOST: usize = 10;
    let mut loose: Vec<String> = Vec::new();
    for word in ["href", "data-goes-to"] {
        for (at, _) in page.match_indices(word) {
            let rest = page[at + word.len()..].trim_start();
            let rest = rest.strip_prefix('=').map(str::trim_start);
            let Some(rest) = rest.and_then(|rest| rest.strip_prefix(['"', '\''])) else {
                continue;
            };
            let end = rest.find(['"', '\'', '#', '?', ':']);
            let Some((to, after)) = end.map(|end| rest.split_at(end)) else {
                continue;
            };
            let low = to.to_ascii_lowercase();
            if to.starts_with("//")
                || after.starts_with(':')
                || !(low.ends_with(".html") || low.ends_with(".htm"))
            {
                continue;
            }
            if !loose.iter().any(|known| known == to) && !files.contains_key(&beside(file, to)) {
                loose.push(to.to_owned());
            }
            if loose.len() == MOST {
                break;
            }
        }
    }
    loose.truncate(MOST);
    loose
}

/// What in the page `file` leads to a page that isn't there.
pub fn loose_ends(files: &Files, file: &str) -> Vec<String> {
    const CHARACTERS: usize = 200;
    broken_link_targets(files, file)
        .into_iter()
        .map(|to| {
            let to = crate::words::line(&to, CHARACTERS);
            format!("A link leads to {to}, which isn't in the design.")
        })
        .collect()
}

/// The file that `to` names in the page `file`.
fn beside(file: &str, to: &str) -> String {
    let mut parts: Vec<&str> = if to.starts_with('/') {
        Vec::new()
    } else {
        file.split('/').collect()
    };
    parts.pop();
    for part in to.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    percent_encoding::percent_decode_str(&parts.join("/"))
        .decode_utf8_lossy()
        .into_owned()
}

// What may be in it.

/// A page of the design's own: "page.html", "screens/pay.html".
pub fn is_page(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let is_hidden = |c| {
        matches!(
            category(c),
            GeneralCategory::Control | GeneralCategory::Format
        )
    };
    name.encode_utf16().count() <= 200
        && (low.ends_with(".html") || low.ends_with(".htm"))
        && !name.chars().any(|c| "\\:?#%".contains(c) || is_hidden(c))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
}

/// A colour as CSS writes it, and nothing more: it is put into a page's style.
fn is_colour(value: &str) -> bool {
    if value.len() > 60 || !value.is_ascii() {
        return false;
    }
    let low = value.to_ascii_lowercase();
    if let Some(digits) = low.strip_prefix('#') {
        return [3, 4, 6, 8].contains(&digits.len())
            && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    if let Some((name, inside)) = low.split_once('(') {
        const NAMES: [&str; 8] = ["rgb", "rgba", "hsl", "hsla", "oklch", "oklab", "lab", "lch"];
        return NAMES.contains(&name)
            && inside.strip_suffix(')').is_some_and(|inside| {
                (inside.bytes())
                    .all(|byte| byte.is_ascii_alphanumeric() || b".,%/ +-".contains(&byte))
            });
    }
    (3..=24).contains(&low.len()) && low.bytes().all(|byte| byte.is_ascii_alphabetic())
}

fn is_id(value: &str) -> bool {
    (1..=40).contains(&value.len())
        && value.starts_with(|c: char| c.is_ascii_alphabetic())
        && (value.bytes()).all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn dial(item: &Item) -> Option<DialKind> {
    let mut options: Vec<String> = match item.get("options") {
        Some(Value::Array(given)) => (given.iter())
            .filter_map(Value::as_str)
            .take(OPTIONS)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    Some(match text(item, "kind")? {
        "color" => {
            options.retain(|option| is_colour(option));
            let given = text(item, "value").filter(|value| is_colour(value));
            DialKind::Color {
                value: given.or(options.first().map(String::as_str))?.to_owned(),
                options,
            }
        }
        "range" => {
            let min = number(item, "min", -10_000.0, 10_000.0).unwrap_or(0.0);
            let max = number(item, "max", -10_000.0, 10_000.0).unwrap_or(100.0);
            if max <= min {
                return None;
            }
            let unit = text(item, "unit").filter(|unit| {
                *unit == "%"
                    || (unit.len() <= 4 && unit.bytes().all(|byte| byte.is_ascii_alphabetic()))
            });
            DialKind::Range {
                value: number(item, "value", min, max).unwrap_or(min),
                min,
                max,
                step: number(item, "step", 0.001, max - min).unwrap_or(1.0),
                unit: unit.unwrap_or_default().to_owned(),
            }
        }
        "switch" => DialKind::Switch(item.get("value") != Some(&Value::Bool(false))),
        "choice" => {
            let options: Vec<String> = (options.iter())
                .map(|option| line(Some(option), 40))
                .filter(|option| {
                    !option.is_empty()
                        && option.chars().all(|c| is_of_words(c) || " ._-".contains(c))
                })
                .collect();
            if options.len() < 2 {
                return None;
            }
            let given = text(item, "value").unwrap_or_default();
            let value = options.iter().find(|option| *option == given);
            DialKind::Choice {
                value: value.unwrap_or(&options[0]).clone(),
                options,
            }
        }
        _ => return None,
    })
}

/// A letter or a number of any writing.
fn is_of_words(c: char) -> bool {
    matches!(
        category(c),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

fn plain_name(file: &str) -> &str {
    let last = file.rsplit('/').next().unwrap_or(file);
    last.rsplit_once('.').map_or(last, |(plain, _)| plain)
}

/// "slide-2.html" before "slide-10.html".
fn by_number(a: &str, b: &str) -> Ordering {
    let (mut one, mut two) = (a, b);
    let digits = |of: &str| of.bytes().take_while(u8::is_ascii_digit).count();
    loop {
        let (first, second) = (one.chars().next(), two.chars().next());
        let (Some(first), Some(second)) = (first, second) else {
            // (As they are written, where they count the same: "1" and "01".)
            return first.cmp(&second).then_with(|| a.cmp(b));
        };
        let (left, right) = (digits(one), digits(two));
        let order = if left > 0 && right > 0 {
            let (x, y) = (
                one[..left].trim_start_matches('0'),
                two[..right].trim_start_matches('0'),
            );
            (one, two) = (&one[left..], &two[right..]);
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        } else {
            (one, two) = (&one[first.len_utf8()..], &two[second.len_utf8()..]);
            first.cmp(&second)
        };
        if order.is_ne() {
            return order;
        }
    }
}

fn id_from(plain: &str) -> String {
    let mut id = String::new();
    for c in plain.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c);
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id = id
        .trim_start_matches(|c: char| !c.is_ascii_alphabetic())
        .trim_end_matches('-');
    or(id.chars().take(30).collect(), "frame")
}

fn free(wanted: &str, taken: &mut HashSet<String>) -> String {
    let mut id = wanted.to_owned();
    let mut count = 2;
    while !taken.insert(id.clone()) {
        id = format!("{wanted}-{count}");
        count += 1;
    }
    id
}

fn or(text: String, otherwise: &str) -> String {
    if text.is_empty() {
        otherwise.to_owned()
    } else {
        text
    }
}

fn items(value: Option<&Value>, limit: usize) -> impl Iterator<Item = &Item> {
    let list = value
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    list.iter().filter_map(Value::as_object).take(limit)
}

fn text<'a>(item: &'a Item, key: &str) -> Option<&'a str> {
    item.get(key).and_then(Value::as_str)
}

fn given_id(item: &Item) -> Option<String> {
    text(item, "id").filter(|id| is_id(id)).map(str::to_owned)
}

fn number(item: &Item, key: &str, low: f64, high: f64) -> Option<f64> {
    let value = item.get(key)?.as_f64()?;
    Some(value.max(low).min(high))
}

/// As JavaScript rounds.
fn whole(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// Without a point where there is nothing after it.
fn written(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// On one line, without what doesn't show.
fn line(text: Option<&str>, limit: usize) -> String {
    let mut out = String::new();
    let mut was_unseen = false;
    for c in text.unwrap_or_default().chars() {
        let is_gone = is_unseen(c);
        if !is_gone {
            out.push(c);
        } else if !was_unseen {
            out.push(' ');
        }
        was_unseen = is_gone;
    }
    cut(out.trim(), limit).to_owned()
}

/// At most `limit` of JavaScript's characters.
fn cut(text: &str, limit: usize) -> &str {
    let mut count = 0;
    let end = text.char_indices().find(|(_, c)| {
        count += c.len_utf16();
        count > limit
    });
    end.map_or(text, |(end, _)| &text[..end])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn links_that_lead_nowhere_are_found() {
        let page = |text: &str| text.as_bytes().to_vec();
        let files = Files::from([
            (
                "in/a.html".to_owned(),
                page(
                    "<a href=\"b.html\"><a href = '../c.html#x'><a href=\"gone.html?q\"><b data-goes-to='gone.html'>\
                     <a href=\"https://x.org/y.html\"><a href=\"no.txt\"><a href=\"../../d%20e.html\">",
                ),
            ),
            ("in/b.html".to_owned(), page("")),
            ("c.html".to_owned(), page("")),
            ("d e.html".to_owned(), page("")),
        ]);
        assert_eq!(
            loose_ends(&files, "in/a.html"),
            ["A link leads to gone.html, which isn't in the design."]
        );
        assert!(loose_ends(&files, "nothing.html").is_empty());
    }

    fn cases() -> Value {
        serde_json::from_str(include_str!("../assets/canvas/design-cases.json")).unwrap()
    }

    fn list<'a>(of: &'a Value, name: &str) -> &'a Vec<Value> {
        let list = of[name].as_array().unwrap();
        assert!(!list.is_empty(), "{name}");
        list
    }

    fn read(value: &Value) -> Design {
        Design::read(value.to_string().as_bytes())
    }

    fn files(all: &[(&str, &str)]) -> Files {
        (all.iter())
            .map(|(name, data)| ((*name).to_owned(), data.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn a_design_reads_as_on_the_canvas() {
        let cases = cases();
        for case in list(&cases, "designs") {
            let lines: Vec<_> = list(case, "written")
                .iter()
                .map(|line| line.as_str().unwrap())
                .collect();
            let written = read(&case["given"]).write();
            assert_eq!(
                String::from_utf8(written.clone()).unwrap(),
                lines.join("\n"),
                "{}",
                case["name"]
            );
            // What was written reads the same.
            assert_eq!(Design::read(&written).write(), written);
        }
        for case in list(&cases, "dials") {
            let (css, attributes) = read(&json!({ "dials": case["dials"] })).dialled();
            assert_eq!(css, case["css"].as_str().unwrap(), "{}", case["name"]);
            assert_eq!(json!(attributes), case["attributes"], "{}", case["name"]);
        }
        for case in list(&cases, "merges") {
            let merged = Design::merged(
                &read(&case["base"]),
                &read(&case["mine"]),
                read(&case["theirs"]),
                &BTreeSet::new(),
            );
            assert_eq!(merged, read(&case["result"]), "{}", case["name"]);
        }
        for (kind, is_one) in [("yes", true), ("no", false)] {
            for name in list(&cases["files"], kind) {
                assert_eq!(is_page(name.as_str().unwrap()), is_one, "{name}");
            }
        }
    }

    #[test]
    fn nothing_makes_reading_fail() {
        for data in [
            "",
            "[]",
            "null",
            "{",
            "{\"frames\":{}}",
            "{\"frames\":[1,[],null]}",
        ] {
            assert_eq!(Design::read(data.as_bytes()), Design::default(), "{data}");
        }
        let long = format!(
            "{{\"frames\":[{{\"file\":\"a.html\"}}]}}{}",
            " ".repeat(BYTES)
        );
        assert_eq!(Design::read(long.as_bytes()), Design::default());
        let many: Vec<_> = (0..60)
            .map(|k| json!({"file": format!("{k}.html")}))
            .collect();
        assert_eq!(read(&json!({ "frames": many })).frames.len(), FRAMES);
    }

    #[test]
    fn pages_tabs_parse_deduplicate_clamp_and_round_trip() {
        let mut too_many: Vec<Value> = (0..30).map(|i| json!(format!("Tab {i}"))).collect();
        too_many.push(json!("Tab 0"));
        too_many.push(json!("   \u{202e}  "));
        let raw = json!({
            "pages": too_many,
            "frames": [
                {"id": "a", "name": "A", "file": "a.html", "width": 800, "x": 0, "y": 0, "page": "Tab 1"},
                {"id": "b", "name": "B", "file": "b.html", "width": 800, "x": 900, "y": 0, "page": "Tab 2"},
                {"id": "c", "name": "C", "file": "c.html", "width": 800, "x": 1800, "y": 0, "page": "Extra"},
            ]
        });
        let design = read(&raw);
        assert_eq!(design.pages.len(), PAGES);
        assert!(design.shows_page_tabs());
        assert_eq!(design.pages[0], "Tab 0");
        assert!(!design.pages.contains(&"Extra".to_owned()));
        assert_eq!(
            design
                .frames_on(Some("Tab 1"))
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        // Out-of-cap frame "c" ("Extra") remains reachable on the first tab ("Tab 0").
        assert_eq!(
            design
                .frames_on(Some("Tab 0"))
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c"]
        );
        assert_eq!(design.frames_on(None).len(), 3);

        // New frames on tabbed designs land on the first tab by default, or the specified valid tab,
        // and reject unknown tab names explicitly.
        let mut editable = read(&json!({
            "pages": ["Mac", "iPhone"],
            "frames": [{"id": "m", "file": "m.html", "page": "Mac"}]
        }));
        assert!(editable.add("default.html", 800.0));
        assert_eq!(editable.frames.last().unwrap().page.as_deref(), Some("Mac"));
        assert!(editable.add_on("ios.html", 393.0, Some("iPhone")));
        assert_eq!(
            editable.frames.last().unwrap().page.as_deref(),
            Some("iPhone")
        );
        assert!(!editable.add_on("bad.html", 800.0, Some("Nonexistent")));
        // Legacy unassigned frame stays accessible on the first tab.
        let legacy = read(&json!({
            "pages": ["Mac", "iPhone"],
            "frames": [
                {"id": "unassigned", "file": "legacy.html"},
                {"id": "ios", "file": "ios.html", "page": "iPhone"}
            ]
        }));
        assert_eq!(
            legacy
                .frames_on(Some("Mac"))
                .iter()
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            vec!["unassigned"]
        );
        assert!(
            legacy
                .frames
                .iter()
                .any(|f| f.id == "unassigned" && f.page.is_none())
        );

        // Single page does not show page tabs.
        let one = read(&json!({
            "pages": ["Only"],
            "frames": [{"id": "a", "file": "a.html", "page": "Only"}]
        }));
        assert!(!one.shows_page_tabs());
        assert_eq!(one.frames_on(Some("Other")).len(), 1);

        // Slides suppress pages.
        let slides = read(&json!({
            "slides": true,
            "pages": ["One", "Two"],
            "frames": [{"id": "s1", "file": "s1.html", "page": "One"}]
        }));
        assert!(slides.pages.is_empty());
        assert!(!slides.shows_page_tabs());

        // Round-trip write -> read preserves pages and per-frame page assignment.
        let sample = read(&json!({
            "pages": ["Mac", "iPhone", "Rust"],
            "frames": [
                {"id": "mac", "name": "Mac", "file": "mac.html", "width": 1220, "x": 0, "y": 0, "page": "Mac"},
                {"id": "ios", "name": "iPhone", "file": "ios.html", "width": 393, "x": 0, "y": 0, "page": "iPhone"},
            ]
        }));
        let written = sample.write();
        let reread = Design::read(&written);
        assert_eq!(reread.pages, vec!["Mac", "iPhone", "Rust"]);
        assert_eq!(reread.frames[0].page.as_deref(), Some("Mac"));
        assert_eq!(reread.frames[1].page.as_deref(), Some("iPhone"));

        // Merge preserves pages and frame page fields.
        let merged = Design::merged(&sample, &sample, reread, &BTreeSet::new());
        assert_eq!(merged.pages, vec!["Mac", "iPhone", "Rust"]);
        assert_eq!(merged.frames[0].page.as_deref(), Some("Mac"));
    }

    #[test]
    fn canvas_bridge_exports_mode_page_and_preserves_opaque_sandbox() {
        let parts = include_str!("../assets/canvas/canvas-parts.js");
        let canvas = include_str!("../assets/canvas/canvas.js");
        let page = include_str!("../assets/canvas/canvas-page.js");
        assert!(parts.contains("setMode: it.setMode, setPage: it.setPage"));
        assert!(canvas.contains("root.dataset.mode = it.mode;"));
        assert!(canvas.contains("const parts = only ? [only] : it.visibleFrames()"));
        assert!(canvas.contains("else if (it.design.isSlides)"));
        assert!(canvas.contains("const rest = it.design.isSlides ? 'edit' : 'interact'"));
        assert!(page.contains("sandbox', interactive ? 'allow-scripts' : 'allow-same-origin'"));
        assert!(page.contains("connect-src 'none'"));
        assert!(!page.contains("allow-scripts allow-same-origin"));
    }

    #[test]
    fn canvas_syncs_dock_on_state_draw() {
        let parts = include_str!("../assets/canvas/canvas-parts.js");
        let canvas = include_str!("../assets/canvas/canvas.js");
        assert!(parts.contains("it.syncDock = syncDock;"));
        assert!(parts.contains("dockHolds = [isSheet, isTyping];"));
        assert!(parts.contains("it.isPhone && !it.isStill && hasFrames && !isSheet && !isTyping"));
        assert!(canvas.contains("it.syncDock?.();"));
    }

    #[test]
    fn canvas_legacy_toolbar_is_gone_and_live_designs_default_to_interact() {
        let parts = include_str!("../assets/canvas/canvas-parts.js");
        let css = include_str!("../assets/canvas/canvas.css");
        let canvas = include_str!("../assets/canvas/canvas.js");
        // The old canvas toolbar must not render under the a26 floating dock in any mode.
        assert!(!parts.contains("'tools ui'"));
        assert!(!parts.contains("toolbar.hidden"));
        assert!(!parts.contains("toolbar.style.left"));
        assert!(!css.contains(".tools {"));
        assert!(!css.contains(".zz {"));
        // Leaving the still preview opens a live design in Interact, never the still preview's Edit.
        assert!(canvas.contains("const wasStill = it.isStill;"));
        assert!(
            canvas.contains(
                "else if (wasStill || !['interact', 'edit', 'comment'].includes(it.mode))"
            )
        );
    }

    #[test]
    fn pages_alone_stand_side_by_side() {
        let phone = "<META name=viewport content='initial-scale=1, width = 390'>";
        let files = files(&[
            ("pay.html", phone),
            (
                "Index.htm",
                "<meta charset=utf-8><meta name=\"viewport\" content=\"width=device-width\">",
            ),
            (
                "about.html",
                "<metaviewport width=300><meta name=viewport content=\"max-width=500,width=99999\">",
            ),
            ("in/side.html", ""),
            ("one.png", ""),
        ]);
        let mut design = Design::default();
        design.add_pages(&files);
        let found: Vec<_> = (design.frames.iter())
            .map(|frame| (frame.name.as_str(), frame.x, frame.width))
            .collect();
        let wanted = [
            ("Index", 0.0, 1280.0),
            ("About", 1376.0, 1280.0),
            ("Pay", 2752.0, 390.0),
        ];
        assert_eq!(found, wanted);
        assert!(!design.add("pay.html", 1.0) && !design.add("../x.html", 1.0));
    }

    #[test]
    fn what_both_changed_is_joined() {
        let frame = |file: &str, x: i64| json!({"file": file, "x": x, "y": 0, "width": 100});
        let base = read(&json!({"frames": [frame("a.html", 0), frame("b.html", 200)]})).write();
        // The agent took b away and drew c; the person moved both.
        let new = read(&json!({"frames": [frame("a.html", 0), frame("c.html", 400)]})).write();
        let now = files(&[
            (DESIGN_FILE, std::str::from_utf8(&new).unwrap()),
            ("a.html", "A2"),
            ("c.html", "C"),
        ]);
        let mine = read(&json!({"frames": [frame("a.html", 7), frame("b.html", 9)]})).write();
        let names = |files: &Files| -> Vec<(String, f64)> {
            (Design::of(files).frames.into_iter())
                .map(|frame| (frame.file, frame.x))
                .collect()
        };
        let mut drawn = Drawn {
            design: mine,
            files: BTreeMap::new(),
        };
        let done = Design::applying(&drawn, Some(&base), now.clone());
        assert_eq!(
            names(&done),
            [("a.html".into(), 7.0), ("c.html".into(), 400.0)]
        );
        assert_eq!(done["a.html"], b"A2");
        // They wrote in b: it stays.
        drawn.files = BTreeMap::from([
            ("b.html".into(), Some(b"B2".to_vec())),
            ("../x.html".into(), Some(b"no".to_vec())),
            (DESIGN_FILE.into(), Some(b"no".to_vec())),
        ]);
        let done = Design::applying(&drawn, Some(&base), now.clone());
        assert_eq!(names(&done).len(), 3);
        assert_eq!((done.len(), &done["b.html"][..]), (4, &b"B2"[..]));
        // They took a away.
        drawn.files = BTreeMap::from([("a.html".into(), None)]);
        let done = Design::applying(&drawn, Some(&new), now);
        assert_eq!(names(&done), [("b.html".into(), 9.0)]);
    }

    #[test]
    fn two_new_things_of_one_name_stay_two() {
        let note = |x: i64, text: &str| json!({"notes": [{"id": "note", "x": x, "text": text}]});
        let merged = Design::merged(
            &Design::default(),
            &read(&note(1, "mine")),
            read(&note(2, "theirs")),
            &BTreeSet::new(),
        );
        let found: Vec<_> = (merged.notes.iter())
            .map(|note| (note.id.as_str(), note.text.as_str()))
            .collect();
        assert_eq!(found, [("note-2", "theirs"), ("note", "mine")]);
    }

    #[test]
    fn dials_go_before_a_page() {
        let design = read(&json!({"dials": [
            {"id": "round", "kind": "range", "value": 14, "unit": "px"},
            {"id": "Card", "kind": "switch", "value": false},
        ]}));
        let html =
            "<html data-card=\"off\"><style data-aere-own>:root:root:root{--round:14px}</style>";
        assert_eq!(design.dialled_html(), html);
        assert_eq!(Design::default().dialled_html(), "");
    }

    #[test]
    fn pages_become_slides_in_their_order() {
        let pages = [
            "slide-10.html",
            "slide-2.html",
            "b1.html",
            "start.html",
            "slide-02a.html",
        ];
        let files = pages.map(|name| (name, "<p>"));
        let mut design = Design {
            is_slides: true,
            ..Design::default()
        };
        design.add_pages(&self::files(&files));
        let order: Vec<_> = design
            .frames
            .iter()
            .map(|one| (&*one.file, one.x))
            .collect();
        assert_eq!(
            order,
            [
                ("start.html", 0.),
                ("b1.html", 1_376.),
                ("slide-2.html", 2_752.),
                ("slide-02a.html", 4_128.),
                ("slide-10.html", 5_504.)
            ]
        );
        // What a file says of itself doesn't count: its artifact's kind does.
        let files = Files::from([(DESIGN_FILE.to_owned(), design.write())]);
        assert!(Design::of_kind(&files, true) == design);
        let as_frames = Design::of_kind(&files, false);
        assert!(!as_frames.is_slides && as_frames.frames.len() == 5);
        assert!(
            !String::from_utf8(as_frames.write())
                .unwrap()
                .contains("slides\"")
        );
    }
}
