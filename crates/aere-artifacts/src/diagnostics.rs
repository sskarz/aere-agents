//! Purely factual save-time checks: what `design.json` dropped, frames that overlap,
//! links to pages that aren't there, HTML files unused as frames, and a colour-scheme hint.

use std::collections::BTreeSet;

use crate::design::{Design, Files, broken_link_targets, is_page};
use crate::payload::Kind;
use crate::words::line;

const MAX_SCAN_FILE: usize = 200_000;
const MAX_SCAN_TOTAL: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub page: Option<String>,
    pub files: Vec<String>,
    pub origin: Option<(i64, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub dropped_keys: Vec<String>,
    pub overlaps: Vec<Overlap>,
    pub broken_links: Vec<String>,
    pub unreferenced_html: Vec<String>,
    pub missing_color_scheme: bool,
}

impl Diagnostics {
    pub(crate) fn of(
        kind: Kind,
        files: &Files,
        design: Option<&Design>,
        dropped_keys: Vec<String>,
    ) -> Self {
        let mut broken_links = Vec::new();
        for file in files.keys().filter(|name| is_page(name)) {
            for target in broken_link_targets(files, file) {
                let entry = format!("{file} -> {}", line(&target, 200));
                if !broken_links.contains(&entry) {
                    broken_links.push(entry);
                    if broken_links.len() >= 20 {
                        break;
                    }
                }
            }
            if broken_links.len() >= 20 {
                break;
            }
        }
        let mut unreferenced_html = Vec::new();
        let mut overlaps = Vec::new();
        if kind.is_design() {
            if let Some(design) = design {
                let referenced: BTreeSet<&str> = design
                    .frames
                    .iter()
                    .map(|frame| frame.file.as_str())
                    .collect();
                unreferenced_html = files
                    .keys()
                    .filter(|name| is_page(name) && !referenced.contains(name.as_str()))
                    .cloned()
                    .collect();
                overlaps = design
                    .overlapping_frames()
                    .into_iter()
                    .map(|one| Overlap {
                        page: one.page,
                        files: one.files,
                        origin: one.x.zip(one.y).map(|(x, y)| (x as i64, y as i64)),
                    })
                    .collect();
            }
        }
        let missing_color_scheme = missing_color_scheme(files, design);
        Self {
            dropped_keys,
            overlaps,
            broken_links,
            unreferenced_html,
            missing_color_scheme,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.dropped_keys.is_empty()
            && self.overlaps.is_empty()
            && self.broken_links.is_empty()
            && self.unreferenced_html.is_empty()
            && !self.missing_color_scheme
    }

    /// A terse factual note for the agent, with a leading space, or empty when nothing was found.
    pub fn note(&self, widthless: &[String]) -> String {
        let mut out = widths(widthless);
        if !self.dropped_keys.is_empty() {
            let shown = self.dropped_keys.iter().take(12);
            let shown: Vec<_> = shown.map(|key| line(key, 80)).collect();
            out += " Dropped unrecognized keys in design.json: ";
            out += &shown.join(", ");
            if self.dropped_keys.len() > 12 {
                out += &format!(" and {} more", self.dropped_keys.len() - 12);
            }
            out.push('.');
        }
        for overlap in self.overlaps.iter().take(6) {
            let place = overlap.page.as_deref().map_or_else(
                || "on canvas".to_owned(),
                |page| format!("on {}", line(page, 80)),
            );
            let files: Vec<_> = overlap.files.iter().map(|file| line(file, 120)).collect();
            let at = overlap
                .origin
                .map_or_else(String::new, |(x, y)| format!(" at ({x},{y})"));
            out += &format!(
                " Overlapping frames {place}: {} overlap{at}.",
                files.join(", ")
            );
        }
        if self.overlaps.len() > 6 {
            out += &format!(
                " ({} more overlapping frame groups.)",
                self.overlaps.len() - 6
            );
        }
        if !self.broken_links.is_empty() {
            let shown = self.broken_links.iter().take(10);
            let shown: Vec<_> = shown.cloned().collect();
            out += &format!(" Broken links: {}.", shown.join(", "));
            if self.broken_links.len() > 10 {
                out += &format!(" ({} more)", self.broken_links.len() - 10);
            }
        }
        if !self.unreferenced_html.is_empty() {
            let shown = self.unreferenced_html.iter().take(12);
            let shown: Vec<_> = shown.map(|file| line(file, 120)).collect();
            out += &format!(" Unreferenced HTML files: {}.", shown.join(", "));
            if self.unreferenced_html.len() > 12 {
                out += &format!(" ({} more)", self.unreferenced_html.len() - 12);
            }
        }
        if self.missing_color_scheme {
            out += " No prefers-color-scheme or theme/appearance dial/attribute detected alongside hardcoded colors.";
        }
        out
    }
}

/// How wide the frames are that nobody gave a width.
pub fn widths(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let shown = names.iter().take(12);
    let shown: Vec<_> = shown.map(|name| line(name, 120)).collect();
    let more = match names.len().saturating_sub(12) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!(
        " Shown 1280 wide, as neither design.json nor the page's viewport gives a width: {}{more}.",
        shown.join(", ")
    )
}

fn missing_color_scheme(files: &Files, design: Option<&Design>) -> bool {
    if let Some(design) = design
        && design.dials.iter().any(|dial| {
            let hay = format!("{} {}", dial.id, dial.name).to_lowercase();
            ["theme", "appearance", "mode", "dark", "light", "scheme"]
                .iter()
                .any(|word| hay.contains(word))
        })
    {
        return false;
    }
    let mut has_hardcoded = false;
    let mut scanned = 0usize;
    for path in files.keys() {
        if scanned >= MAX_SCAN_TOTAL {
            break;
        }
        let low_path = path.to_ascii_lowercase();
        let is_html = low_path.ends_with(".html") || low_path.ends_with(".htm");
        let is_css = low_path.ends_with(".css");
        let is_js = low_path.ends_with(".js");
        if !(is_html || is_css || is_js) {
            continue;
        }
        let Some(data) = files.get(path) else {
            continue;
        };
        let take = data.len().min(MAX_SCAN_FILE).min(MAX_SCAN_TOTAL - scanned);
        scanned += take;
        let text = String::from_utf8_lossy(&data[..take]).to_lowercase();
        if text.contains("prefers-color-scheme")
            || text.contains("aere-artifact://kit/notebook.css")
            || text.contains("data-theme")
            || text.contains("data-appearance")
            || text.contains("data-mode")
            || text.contains("data-scheme")
            || text.contains("data-color-scheme")
            || contains_color_scheme_property(&text)
        {
            return false;
        }
        if !has_hardcoded && (is_css || is_html) && has_color(&text) {
            has_hardcoded = true;
        }
    }
    has_hardcoded
}

fn contains_color_scheme_property(lower: &str) -> bool {
    for (at, _) in lower.match_indices("color-scheme") {
        let rest = lower[at + "color-scheme".len()..].trim_start();
        if let Some(value) = rest.strip_prefix(':') {
            let value = value.trim_start();
            let value: String = value
                .chars()
                .take(32)
                .take_while(|c| !matches!(c, ';' | '}' | '\n' | '"' | '\''))
                .collect();
            if value.contains("dark") && value.contains("light") {
                return true;
            }
        }
    }
    false
}

fn has_color(lower: &str) -> bool {
    for (at, _) in lower.match_indices('#') {
        let rest = &lower[at + 1..];
        let run = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_hexdigit())
            .count();
        let next = rest.as_bytes().get(run).copied();
        let is_word =
            next.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if matches!(run, 3 | 4 | 6 | 8) && !is_word {
            return true;
        }
    }
    ["rgb(", "rgba(", "hsl(", "hsla(", "oklch(", "oklab("]
        .iter()
        .any(|word| lower.contains(word))
}
