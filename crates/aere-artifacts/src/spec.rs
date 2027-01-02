//! Optional per-project, per-kind artifact specs and their static coverage checks.
//! Domain-agnostic: reads `design.json`, safe HTML/Markdown markers, and reports facts.

use std::collections::{BTreeMap, HashSet};

// simplicity:allow json_value_domain — reads untrusted project spec JSON markers
use serde_json::Value;

use crate::design::{DESIGN_FILE, Design, DialKind, Files};
use crate::payload::Kind;
use crate::words::line;

pub const MAX_ITEMS: usize = 32;
pub const MAX_NAME: usize = 80;
pub const MAX_FILE: usize = 64 * 1_024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SpecKind {
    Design,
    Doc,
    Slides,
    Page,
    Diagram,
}

impl SpecKind {
    pub const ALL: [Self; 5] = [
        Self::Design,
        Self::Doc,
        Self::Slides,
        Self::Page,
        Self::Diagram,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::Doc => "doc",
            Self::Slides => "slides",
            Self::Page => "page",
            Self::Diagram => "diagram",
        }
    }

    fn from_kind(kind: Kind) -> Option<Self> {
        Some(match kind {
            Kind::Design => Self::Design,
            Kind::Doc => Self::Doc,
            Kind::Slides => Self::Slides,
            Kind::Page => Self::Page,
            Kind::Diagram => Self::Diagram,
            Kind::Image | Kind::Video => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SpecMode {
    #[default]
    Factual,
    RequireOverride,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KindSpec {
    pub base: Option<String>,
    pub mode: SpecMode,
    pub surfaces: Vec<String>,
    pub modes: Vec<String>,
    pub states: Vec<String>,
    pub sections: Vec<String>,
}

impl KindSpec {
    fn parse(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let base = object
            .get("base")
            .and_then(Value::as_str)
            .and_then(clean_handle);
        let mode = match object.get("mode").and_then(Value::as_str) {
            Some("require_override") => SpecMode::RequireOverride,
            Some(_) | None => SpecMode::Factual,
        };
        let list = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_array)
                .map(|items| clean_list(items.iter().filter_map(Value::as_str)))
                .unwrap_or_default()
        };
        let spec = Self {
            base,
            mode,
            surfaces: list("surfaces"),
            modes: list("modes"),
            states: list("states"),
            sections: list("sections"),
        };
        (!spec.is_empty()).then_some(spec)
    }

    pub fn is_empty(&self) -> bool {
        self.base.is_none()
            && self.mode == SpecMode::Factual
            && self.surfaces.is_empty()
            && self.modes.is_empty()
            && self.states.is_empty()
            && self.sections.is_empty()
    }

    pub fn has_checklist(&self) -> bool {
        !(self.surfaces.is_empty()
            && self.modes.is_empty()
            && self.states.is_empty()
            && self.sections.is_empty())
    }

    pub fn total_items(&self) -> usize {
        self.surfaces.len() + self.modes.len() + self.states.len() + self.sections.len()
    }

    pub fn summary_parts(&self) -> Vec<String> {
        let mut parts = Vec::new();
        for (name, count) in [
            ("surface", self.surfaces.len()),
            ("mode", self.modes.len()),
            ("state", self.states.len()),
            ("section", self.sections.len()),
        ] {
            if count > 0 {
                parts.push(format!(
                    "{count} {name}{}",
                    if count == 1 { "" } else { "s" }
                ));
            }
        }
        parts
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectSpec {
    pub specs: BTreeMap<String, KindSpec>,
}

impl ProjectSpec {
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() > MAX_FILE {
            return None;
        }
        let value: Value = serde_json::from_slice(data).ok()?;
        let object = value.as_object()?;
        let mut specs = BTreeMap::new();
        for kind in SpecKind::ALL {
            if let Some(raw) = object.get(kind.name())
                && let Some(spec) = KindSpec::parse(raw)
            {
                specs.insert(kind.name().to_owned(), spec);
            }
        }
        Some(Self { specs })
    }

    pub fn spec(&self, kind: Kind) -> Option<&KindSpec> {
        let kind = SpecKind::from_kind(kind)?;
        self.specs.get(kind.name())
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    pub fn has_require_override(&self) -> bool {
        self.specs
            .values()
            .any(|spec| spec.mode == SpecMode::RequireOverride)
    }

    /// Terse 1–2 line factual header for `list_artifacts`.
    pub fn summary_line(&self, pinned: &[String]) -> Option<String> {
        let mut lines = Vec::new();
        if !pinned.is_empty() {
            let label = if pinned.len() == 1 {
                "Pinned base"
            } else {
                "Pinned bases"
            };
            let shown: Vec<_> = pinned.iter().take(5).map(|one| line(one, 40)).collect();
            lines.push(format!("{label}: {}", shown.join(", ")));
        }
        if !self.is_empty() {
            let mut parts = Vec::new();
            for kind in SpecKind::ALL {
                let Some(spec) = self.specs.get(kind.name()) else {
                    continue;
                };
                let mut detail = spec.summary_parts();
                if let Some(base) = &spec.base {
                    detail.insert(0, format!("base {base}"));
                }
                if spec.mode == SpecMode::RequireOverride {
                    detail.push("require_override".into());
                }
                if !detail.is_empty() {
                    parts.push(format!("{}: {}", kind.name(), detail.join(", ")));
                }
            }
            if !parts.is_empty() {
                lines.push(format!("Project spec — {}", parts.join(" · ")));
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

fn clean_handle(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix(['a', 'A']).unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number: u32 = digits.parse().ok()?;
    (number > 0).then(|| format!("a{number}"))
}

fn clean_item(raw: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in raw.chars() {
        if crate::words::is_unseen(c) || c == '\t' {
            gap = true;
            continue;
        }
        if c.is_whitespace() {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push(' ');
        }
        gap = false;
        out.push(c);
    }
    line(&out, MAX_NAME)
}

fn clean_list<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in items {
        let cleaned = clean_item(raw);
        if cleaned.is_empty() {
            continue;
        }
        if !seen.insert(cleaned.to_lowercase()) {
            continue;
        }
        out.push(cleaned);
        if out.len() >= MAX_ITEMS {
            break;
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageItem {
    pub group: &'static str,
    pub name: String,
    pub matched: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage {
    pub kind: Kind,
    pub mode: SpecMode,
    pub base: Option<String>,
    pub items: Vec<CoverageItem>,
}

impl Coverage {
    pub fn evaluate(
        spec: &KindSpec,
        kind: Kind,
        files: &std::collections::BTreeMap<String, Vec<u8>>,
    ) -> Self {
        let mut items = Vec::new();
        if spec.has_checklist() {
            let signals = Signals::extract(files, kind);
            let mut add = |group: &'static str, names: &[String]| {
                for name in names {
                    items.push(CoverageItem {
                        group,
                        name: name.clone(),
                        matched: signals.matches(name, group),
                    });
                }
            };
            add("surfaces", &spec.surfaces);
            add("modes", &spec.modes);
            add("states", &spec.states);
            add("sections", &spec.sections);
        }
        Self {
            kind,
            mode: spec.mode,
            base: spec.base.clone(),
            items,
        }
    }

    pub fn matched(&self) -> usize {
        self.items.iter().filter(|item| item.matched).count()
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }

    pub fn is_complete(&self) -> bool {
        self.total() == 0 || self.matched() >= self.total()
    }

    fn group_items(&self, group: &str) -> Vec<&CoverageItem> {
        self.items
            .iter()
            .filter(|item| item.group == group)
            .collect()
    }

    /// Terse factual coverage summary appended to MCP save results.
    pub fn factual_line(&self, based_on_handle: Option<&str>, pinned_base: Option<&str>) -> String {
        let mut clauses = Vec::new();
        for group in ["surfaces", "modes", "states", "sections"] {
            let items = self.group_items(group);
            if items.is_empty() {
                continue;
            }
            let hit: Vec<_> = items
                .iter()
                .filter(|item| item.matched)
                .map(|item| line(&item.name, MAX_NAME))
                .collect();
            let miss: Vec<_> = items
                .iter()
                .filter(|item| !item.matched)
                .map(|item| line(&item.name, MAX_NAME))
                .collect();
            let mut part = format!("{}/{} {group}", hit.len(), items.len());
            if !hit.is_empty() {
                let shown = hit.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
                let more = if hit.len() > 8 { ", …" } else { "" };
                part += &format!(" matched ({shown}{more})");
            }
            if !miss.is_empty() {
                let shown = miss.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
                let more = if miss.len() > 8 { ", …" } else { "" };
                part += &format!("; not detected: {shown}{more}");
            }
            clauses.push(part);
        }
        let body = if clauses.is_empty() {
            String::new()
        } else {
            format!(
                "Spec coverage ({}): {}.",
                self.kind.name(),
                clauses.join(". ")
            )
        };
        let base_note = if based_on_handle.is_none() {
            match (&self.base, pinned_base) {
                (Some(base), _) => Some(format!("Spec base: {base} (not based_on).")),
                (None, Some(pinned)) => Some(format!("Pinned base: {pinned} (not based_on).")),
                (None, None) => None,
            }
        } else {
            None
        };
        [Some(body).filter(|body| !body.is_empty()), base_note]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn refusal_text(&self) -> String {
        let mut missing_parts = Vec::new();
        for group in ["surfaces", "modes", "states", "sections"] {
            let miss: Vec<_> = self
                .group_items(group)
                .into_iter()
                .filter(|item| !item.matched)
                .map(|item| line(&item.name, MAX_NAME))
                .take(12)
                .collect();
            if !miss.is_empty() {
                missing_parts.push(format!("{group}: {}", miss.join(", ")));
            }
        }
        let missing = self.total().saturating_sub(self.matched());
        format!(
            "Project spec ({}, require_override) is missing {missing}/{} items — {}. Add them or pass skip_spec_reason to save intentionally anyway.",
            self.kind.name(),
            self.total(),
            missing_parts.join("; ")
        )
    }
}

fn normalize(raw: &str) -> String {
    let mut out = String::new();
    let mut gap = true;
    for c in raw.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
            gap = false;
        } else if !gap {
            out.push(' ');
            gap = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

struct Signals {
    covers: Vec<String>,
    frame_meta: Vec<String>,
    dials: Vec<String>,
    data_surfaces: Vec<String>,
    data_modes: Vec<String>,
    data_states: Vec<String>,
    color_schemes: Vec<String>,
    controls: Vec<String>,
    headings: Vec<String>,
}

impl Signals {
    fn matches(&self, target: &str, group: &str) -> bool {
        let needle = normalize(target);
        if needle.is_empty() {
            return true;
        }
        let pools: Vec<&[String]> = match group {
            "surfaces" => vec![
                &self.covers,
                &self.frame_meta,
                &self.data_surfaces,
                &self.controls,
            ],
            "modes" => vec![
                &self.covers,
                &self.dials,
                &self.data_modes,
                &self.color_schemes,
                &self.controls,
                &self.frame_meta,
            ],
            "states" => vec![
                &self.covers,
                &self.dials,
                &self.data_states,
                &self.controls,
                &self.frame_meta,
            ],
            "sections" => vec![&self.headings, &self.covers, &self.frame_meta],
            _other => vec![
                &self.covers,
                &self.frame_meta,
                &self.dials,
                &self.data_surfaces,
                &self.data_modes,
                &self.data_states,
                &self.color_schemes,
                &self.controls,
                &self.headings,
            ],
        };
        let padded_needle = format!(" {needle} ");
        pools.iter().any(|pool| {
            pool.iter().any(|candidate| {
                !candidate.is_empty()
                    && (candidate == &needle || format!(" {candidate} ").contains(&padded_needle))
            })
        })
    }

    fn extract(files: &Files, kind: Kind) -> Self {
        let mut signals = Self {
            covers: Vec::new(),
            frame_meta: Vec::new(),
            dials: Vec::new(),
            data_surfaces: Vec::new(),
            data_modes: Vec::new(),
            data_states: Vec::new(),
            color_schemes: Vec::new(),
            controls: Vec::new(),
            headings: Vec::new(),
        };
        if let Some(data) = files.get(DESIGN_FILE) {
            let design = Design::read(data);
            for frame in &design.frames {
                for cover in &frame.covers {
                    signals.covers.push(normalize(cover));
                }
                signals.frame_meta.push(normalize(&frame.name));
                if let Some(page) = &frame.page {
                    signals.frame_meta.push(normalize(page));
                }
                let stem = frame
                    .file
                    .rsplit('/')
                    .next()
                    .unwrap_or(&frame.file)
                    .rsplit_once('.')
                    .map_or(frame.file.as_str(), |(stem, _)| stem);
                signals.frame_meta.push(normalize(stem));
            }
            for dial in &design.dials {
                signals.dials.push(normalize(&dial.id));
                signals.dials.push(normalize(&dial.name));
                if let DialKind::Choice { options, .. } | DialKind::Color { options, .. } =
                    &dial.kind
                {
                    for option in options {
                        signals.dials.push(normalize(option));
                    }
                }
            }
        }
        let mut scanned = 0usize;
        for path in files.keys() {
            if scanned >= 1_000_000 {
                break;
            }
            let Some(data) = files.get(path) else {
                continue;
            };
            let low = path.to_lowercase();
            let is_html = low.ends_with(".html") || low.ends_with(".htm");
            let is_css = low.ends_with(".css");
            let is_js = low.ends_with(".js");
            let is_md = low.ends_with(".md")
                || low.ends_with(".markdown")
                || (kind == Kind::Doc && low.ends_with(".txt"));
            if !(is_html || is_css || is_js || is_md) {
                continue;
            }
            let take = data.len().min(200_000).min(1_000_000 - scanned);
            scanned += take;
            let text = String::from_utf8_lossy(&data[..take]);
            if is_md {
                extract_markdown(&text, &mut signals.headings);
            }
            if is_html || is_css || is_js {
                extract_color_schemes(&text.to_lowercase(), &mut signals.color_schemes);
            }
            if is_html {
                extract_html(&text, &mut signals);
            }
        }
        signals
    }
}

fn extract_markdown(text: &str, headings: &mut Vec<String>) {
    let mut fence: Option<(char, usize)> = None;
    for raw_line in text.split('\n') {
        let line = raw_line
            .trim_start_matches([' ', '\t'])
            .trim_end_matches('\r');
        if let Some(first) = line.chars().next().filter(|c| *c == '`' || *c == '~') {
            let count = line.chars().take_while(|c| *c == first).count();
            if count >= 3 {
                match fence {
                    Some((current, length)) if current == first && count >= length => fence = None,
                    None => {
                        fence = Some((first, count));
                        let info = line[count..].trim().to_lowercase();
                        if info == "mermaid" {
                            headings.push("mermaid".into());
                        }
                    }
                    Some(_) => {}
                }
                continue;
            }
        }
        if fence.is_some() {
            continue;
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) {
            let rest = &line[hashes..];
            if rest.starts_with([' ', '\t']) {
                let title = rest.trim().trim_matches(['#', ' ']);
                let cleaned = normalize(title);
                if !cleaned.is_empty() {
                    headings.push(cleaned);
                }
            }
        }
    }
}

fn extract_color_schemes(lower: &str, out: &mut Vec<String>) {
    for (at, _) in lower.match_indices("prefers-color-scheme") {
        let tail: String = lower[at + "prefers-color-scheme".len()..]
            .chars()
            .take(24)
            .collect();
        if tail.contains("dark") {
            out.push("dark".into());
        }
        if tail.contains("light") {
            out.push("light".into());
        }
    }
    for (at, _) in lower.match_indices("color-scheme") {
        let rest = lower[at + "color-scheme".len()..].trim_start();
        if let Some(value) = rest.strip_prefix(':') {
            let value: String = value
                .chars()
                .take(32)
                .take_while(|c| !matches!(c, ';' | '}' | '\n' | '"' | '\''))
                .collect();
            if value.contains("dark") {
                out.push("dark".into());
            }
            if value.contains("light") {
                out.push("light".into());
            }
        }
    }
}

fn extract_html(text: &str, signals: &mut Signals) {
    let lower = text.to_lowercase();
    let collect = |name: &str, target: &mut Vec<String>| {
        let key = format!("{name}=");
        let bytes = lower.as_bytes();
        let mut from = 0usize;
        while let Some(at) = lower[from..].find(&key).map(|at| from + at) {
            from = at + key.len();
            if at > 0 {
                let prev = bytes[at - 1];
                if !prev.is_ascii_whitespace() && prev != b'<' {
                    continue;
                }
            }
            let rest = &lower[from..];
            let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else {
                continue;
            };
            let after_quote = &rest[quote.len_utf8()..];
            let Some(end) = after_quote.find(quote) else {
                break;
            };
            let value = normalize(&after_quote[..end]);
            if !value.is_empty() {
                target.push(value);
            }
            from += quote.len_utf8() + end + 1;
        }
    };
    collect("data-surface", &mut signals.data_surfaces);
    collect("data-state", &mut signals.data_states);
    collect("data-mode", &mut signals.data_modes);
    collect("data-theme", &mut signals.data_modes);
    collect("data-appearance", &mut signals.data_modes);
    collect("data-scheme", &mut signals.data_modes);
    collect("data-color-scheme", &mut signals.data_modes);
    collect_labels(&lower, "<button", "</button", &mut signals.controls);
    let mut from = 0usize;
    while let Some(at) = lower[from..].find("role=").map(|at| from + at) {
        from = at + 5;
        if at > 0 {
            let prev = lower.as_bytes()[at - 1];
            if !prev.is_ascii_whitespace() && prev != b'<' {
                continue;
            }
        }
        let rest = &lower[from..];
        let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        let after = &rest[quote.len_utf8()..];
        let Some(end) = after.find(quote) else { break };
        let value = after[..end].trim();
        if value == "tab"
            && let Some(close) = after[end + 1..].find('>')
        {
            let start = end + 1 + close + 1;
            let chunk: String = after[start..].chars().take(160).collect();
            let text = chunk.split('<').next().unwrap_or_default();
            let label = normalize(&strip_tags(text));
            if !label.is_empty() {
                signals.controls.push(label);
            }
        }
        from += quote.len_utf8() + end + 1;
    }
}

fn collect_labels(lower: &str, open: &str, close: &str, target: &mut Vec<String>) {
    let mut from = 0usize;
    while let Some(start) = lower[from..].find(open).map(|at| from + at) {
        let tag_end = match lower[start + open.len()..].find('>') {
            Some(offset) => start + open.len() + offset + 1,
            None => break,
        };
        let Some(close_at) = lower[tag_end..].find(close).map(|at| tag_end + at) else {
            break;
        };
        let chunk: String = lower[tag_end..close_at].chars().take(240).collect();
        let label = normalize(&strip_tags(&chunk));
        if !label.is_empty() {
            target.push(label);
        }
        from = close_at + close.len();
    }
}

fn strip_tags(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in text.chars() {
        if c == '<' {
            inside = true;
        } else if c == '>' {
            inside = false;
            out.push(' ');
        } else if !inside {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> Files {
        list.iter()
            .map(|(name, data)| ((*name).to_owned(), data.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn a_spec_reads_and_cleans_its_items() {
        let raw = br#"{
            "design": {"base":"A13","mode":"require_override","surfaces":["Duo open","duo  open",""],"states":["Empty"]},
            "doc": {"sections":["Pricing"]},
            "nope": {"surfaces":["ignored"]}
        }"#;
        let spec = ProjectSpec::parse(raw).unwrap();
        let design = spec.spec(Kind::Design).unwrap();
        assert_eq!(design.base.as_deref(), Some("a13"));
        assert_eq!(design.mode, SpecMode::RequireOverride);
        assert_eq!(design.surfaces, ["Duo open"]);
        assert_eq!(design.states, ["Empty"]);
        assert!(spec.has_require_override());
        assert!(spec.spec(Kind::Image).is_none());
        assert!(ProjectSpec::parse(b"not json").is_none());
    }

    #[test]
    fn coverage_matches_safe_markers_and_reports_missing() {
        let spec = KindSpec {
            base: None,
            mode: SpecMode::RequireOverride,
            surfaces: vec!["Duo cover".into(), "Settings".into()],
            modes: vec!["Dark".into()],
            states: vec!["Empty".into()],
            sections: vec![],
        };
        let page = files(&[(
            "index.html",
            r#"<section data-surface="Duo cover"><button>Settings</button>
               <style>@media (prefers-color-scheme: dark) { body { background: #111; } }</style></section>"#,
        )]);
        let coverage = Coverage::evaluate(&spec, Kind::Page, &page);
        assert_eq!(coverage.matched(), 3);
        assert_eq!(coverage.total(), 4);
        assert!(!coverage.is_complete());
        assert!(coverage.refusal_text().contains("states: Empty"));
        assert!(
            coverage
                .factual_line(None, None)
                .contains("2/2 surfaces matched")
        );
        let md = files(&[("doc.md", "# Title\n\n## Pricing\n```\n## Ignored\n```\n")]);
        let doc = KindSpec {
            sections: vec!["Pricing".into(), "Ignored".into()],
            ..KindSpec::default()
        };
        let coverage = Coverage::evaluate(&doc, Kind::Doc, &md);
        assert!(coverage.items[0].matched);
        assert!(!coverage.items[1].matched);
    }
}
