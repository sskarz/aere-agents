// Changed for Aere Agents: new here.
//! The person's own files for an agent: skills, commands, helper agents and
//! the instructions for every chat.

use loft_harness::plugins::{Places, SkillAt};
use loft_protocol::{AgentExtra, ExtraKind};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// More than anybody has.
const MOST: usize = 2_000;

/// A skill, what it says it is for, and the folder it is in.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Skill {
    pub at: SkillAt,
    pub summary: String,
    pub place: PathBuf,
}

/// What isn't hidden in `folder`, in order.
fn names_in(folder: &Path) -> Vec<String> {
    let there = std::fs::read_dir(folder).into_iter().flatten();
    let names = there.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let mut names: Vec<String> = names.filter(|name| !name.starts_with('.')).collect();
    names.sort();
    names.truncate(MOST);
    names
}

/// The skills that Aere puts there itself.
const AERES: [&str; 6] = [
    "aere",
    "aere-projects",
    "aere-artifacts",
    "aere-memory",
    "aere-ssh-to-other-computers",
    aere_tools::skill::OTHER_MACHINES,
];

/// All in the folders of `places`, but Aere's own.
pub(super) fn skills(places: &Places) -> Vec<Skill> {
    let (mut found, mut seen) = (Vec::new(), BTreeSet::new());
    for place in &places.skills {
        for name in names_in(place) {
            let folder = place.join(&name);
            let file = folder.join("SKILL.md");
            if AERES.contains(&&*name) || !file.is_file() || !seen.insert(folder.clone()) {
                continue;
            }
            let (title, summary) = aere_kit::about(&file);
            found.push(Skill {
                at: SkillAt {
                    name: title.unwrap_or(name),
                    folder,
                },
                summary: summary.unwrap_or_default(),
                place: place.clone(),
            });
        }
    }
    found
}

/// Commands, helper agents, and the instructions, which are there also
/// before the person wrote any.
pub(super) fn extras(places: &Places) -> Vec<AgentExtra> {
    let mut found = Vec::new();
    for folder in &places.commands {
        found.extend(texts(folder, None, ExtraKind::Command));
    }
    for (folder, file) in &places.helpers {
        found.extend(texts(folder, *file, ExtraKind::Helper));
    }
    let file = &places.instructions;
    found.push(AgentExtra {
        kind: ExtraKind::Instructions,
        key: file.to_string_lossy().into_owned(),
        name: "Instructions".into(),
        line: first_words(&aere_kit::start_of(file)),
        is_on: None,
        file: Some(file.to_string_lossy().into_owned()),
    });
    found
}

/// The first line of a text that says something.
fn first_words(text: &str) -> String {
    let is_mark = |c: char| matches!(c, '#' | '-' | '>') || c.is_whitespace();
    let mut lines = text.lines().map(|line| line.trim_start_matches(is_mark));
    let first = lines.find(|line| !line.is_empty()).unwrap_or_default();
    aere_kit::line(first, 200)
}

/// The Markdown files in `folder`, one each. `file`: the one that is in a
/// folder of its own.
fn texts(folder: &Path, file: Option<&str>, kind: ExtraKind) -> Vec<AgentExtra> {
    let text = |name: String| {
        let own = file.map(|file| folder.join(&name).join(file));
        let own = own.filter(|own| own.is_file());
        let place = own.unwrap_or_else(|| folder.join(&name));
        if place.extension()? != "md" || !place.is_file() {
            return None;
        }
        let (title, summary) = aere_kit::about(&place);
        let plain = name.strip_suffix(".md").unwrap_or(&name);
        let path = place.to_string_lossy().into_owned();
        Some(AgentExtra {
            kind,
            key: path.clone(),
            name: match kind {
                ExtraKind::Command => format!("/{plain}"),
                _ => title.unwrap_or_else(|| plain.to_owned()),
            },
            line: summary.unwrap_or_default(),
            is_on: None,
            file: Some(path),
        })
    };
    names_in(folder).into_iter().filter_map(text).collect()
}

/// What the plugin in `folder` says of itself, and the names of its servers.
pub(super) fn plugin(folder: &Path) -> (String, BTreeSet<String>) {
    const MOST_TEXT: u64 = 1 << 20;
    let read = |path: &str| -> Option<Value> {
        use std::io::Read as _;
        let file = folder.join(path);
        // (Not a pipe, which would be waited for.)
        file.metadata().ok().filter(|about| about.is_file())?;
        let mut text = Vec::new();
        let file = std::fs::File::open(file).ok()?;
        file.take(MOST_TEXT + 1).read_to_end(&mut text).ok()?;
        let is_all = text.len() as u64 <= MOST_TEXT;
        is_all.then(|| serde_json::from_slice(&text).ok()).flatten()
    };
    let manifests: Vec<Value> = aere_kit::MANIFESTS
        .iter()
        .filter_map(|it| read(it))
        .collect();
    let mut said = manifests.iter().filter_map(|it| it["description"].as_str());
    let said = aere_kit::line(said.next().unwrap_or_default(), 1_000);
    // (In the manifest itself, in files that it names, or in the usual ones.)
    let of_manifests = manifests.iter().filter_map(|it| it.get("mcpServers"));
    let of_manifests = of_manifests.flat_map(|said| match said {
        Value::Array(all) => all.iter().collect(),
        one => vec![one],
    });
    let mut lists: Vec<Value> = [".mcp.json", "mcp.json"]
        .iter()
        .filter_map(|it| read(it))
        .collect();
    // (Each file once, and no more of them than anybody would write.)
    let mut seen = BTreeSet::new();
    for said in of_manifests.take(100) {
        let Value::String(path) = said else {
            lists.push(said.clone());
            continue;
        };
        let path = aere_servers::recipe::within(path, "");
        if let Some(path) = path.filter(|path| seen.insert(path.clone())) {
            lists.extend(read(&path));
        }
    }
    let mut servers = BTreeSet::new();
    for list in &lists {
        let all = list.get("mcpServers").unwrap_or(list);
        let all = all.as_object().into_iter().flatten();
        servers.extend(
            all.filter(|(_, one)| one.is_object())
                .map(|(name, _)| name.clone()),
        );
    }
    (said, servers)
}
