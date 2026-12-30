// Changed for Aere Agents: new here.
//! What an agent wants to change about its own project: a tool or a skill it
//! is to have, or other instructions and models. It hangs on the request that
//! asks the person ([`crate::RuntimeRequest::change`]), so that whoever shows
//! that shows all of what a yes would do (`docs/project-changes.md`).
//!
//! Never a key's value: a tool only names the keys it needs, and the person
//! types them on the card.
//!
//! Its JSON is the Mac app's (`AgentProjectChange`), so it can go to a phone
//! as it is.

use crate::project_models::Seat;
use serde::{Deserialize, Serialize};

/// All of a skill is on its card, so it can't be a long one.
pub const MAX_SKILL_CHARS: usize = 8_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChange {
    /// The project's name.
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<NewTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<NewSkill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<NewInstructions>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<NewModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NewTool {
    pub name: String,
    /// The command it runs, or its web address.
    pub target: String,
    /// It runs a program on the engine's computer.
    pub is_program: bool,
    /// The names of the keys it needs.
    #[serde(default)]
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewSkill {
    pub name: String,
    /// When agents use it.
    pub summary: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewInstructions {
    pub old: String,
    pub new: String,
}

/// The model that the coordinator, or new threads, use.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewModel {
    pub role: Role,
    /// Whose model it is ("codex").
    pub agent: String,
    /// `None`: the agent's own pick (Automatic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// As the card says them: "Opus 5.6", "Codex · GPT-6".
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Coordinator,
    Thread,
}

impl From<Role> for Seat {
    fn from(role: Role) -> Self {
        match role {
            Role::Coordinator => Self::Coordinator,
            Role::Thread => Self::Threads,
        }
    }
}

impl NewModel {
    pub fn title(&self) -> &'static str {
        match self.role {
            Role::Coordinator => "The coordinator uses",
            Role::Thread => "New threads use",
        }
    }
}

/// What agents may change about their project.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentsMay {
    /// The person is asked about each change.
    #[default]
    Ask,
    /// Only about tools, and about skills that run commands.
    Alone,
    Never,
}

impl AgentsMay {
    pub const ALL: [Self; 3] = [Self::Ask, Self::Alone, Self::Never];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "Ask me",
            Self::Alone => "By themselves",
            Self::Never => "Never",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Alone => "alone",
            Self::Never => "never",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|one| one.as_str() == name)
    }
}

/// Something an agent changed, as the project's settings list it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentChange {
    pub id: String,
    /// "Parcels, a tool".
    pub title: String,
    /// "Claude Code in t3".
    pub by: String,
    pub at_ms: i64,
    pub is_undone: bool,
}

/// Where a change is, as the line in the chat says it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    Working,
    Done,
    Undone,
    Failed,
}

impl ProjectChange {
    /// What is added. `None`: something that is there is changed.
    pub fn added(&self) -> Option<&str> {
        let tool = self.tool.as_ref().map(|tool| &tool.name);
        let skill = self.skill.as_ref().map(|skill| &skill.name);
        tool.or(skill).map(String::as_str)
    }

    /// The names of the keys the person has to type for a yes.
    pub fn keys(&self) -> &[String] {
        self.tool.as_ref().map_or(&[], |tool| &tool.keys)
    }

    /// What the field for the key `name` says.
    pub fn hint(&self, name: &str) -> String {
        match &self.tool {
            Some(tool) if tool.keys.len() == 1 => format!("{} key ({name})", tool.name),
            _ => name.to_owned(),
        }
    }

    pub fn question(&self) -> String {
        match self.added() {
            Some(name) => format!("Add {name} to {}?", self.project),
            None => format!("Change {}?", self.project),
        }
    }

    pub fn yes(&self) -> &'static str {
        match self.added() {
            Some(_) => "Add",
            None => "Change",
        }
    }

    pub fn no(&self) -> &'static str {
        match self.added() {
            Some(_) => "Don\u{2019}t add",
            None => "Don\u{2019}t change",
        }
    }

    pub fn line(&self, state: ChangeState) -> String {
        let project = &self.project;
        match (state, self.added()) {
            (ChangeState::Working, Some(name)) => format!("Adding {name} to {project}\u{2026}"),
            (ChangeState::Working, None) => format!("Changing {project}\u{2026}"),
            (ChangeState::Done, Some(name)) => format!("{name} added to {project}"),
            (ChangeState::Done, None) => format!("{project} changed"),
            (ChangeState::Undone, Some(name)) => format!("{name} removed"),
            (ChangeState::Undone, None) => "Changed back".into(),
            (ChangeState::Failed, Some(name)) => format!("{name} couldn\u{2019}t be added"),
            (ChangeState::Failed, None) => format!("{project} couldn\u{2019}t be changed"),
        }
    }

    /// What it is, in one line, for a list of changes.
    pub fn title(&self) -> String {
        if let Some(tool) = &self.tool {
            return format!("{}, a tool", tool.name);
        }
        if let Some(skill) = &self.skill {
            return format!("{}, a skill", skill.name);
        }
        match (self.instructions.is_some(), self.models.is_empty()) {
            (true, false) => "Instructions and models",
            (true, true) => "Instructions",
            (false, _) => "Models",
        }
        .into()
    }

    /// Nothing of it is anything new.
    pub fn is_empty(&self) -> bool {
        self.added().is_none() && self.instructions.is_none() && self.models.is_empty()
    }

    /// Every text it brings. (Not what was there before: nobody could change
    /// that any more.)
    pub fn brings(&self) -> Vec<&str> {
        let mut all: Vec<&str> = Vec::new();
        if let Some(tool) = &self.tool {
            all.extend([&*tool.name, &*tool.target]);
            all.extend(tool.keys.iter().map(String::as_str));
        }
        if let Some(skill) = &self.skill {
            all.extend([&*skill.name, &*skill.summary, &*skill.text]);
        }
        if let Some(text) = &self.instructions {
            let had: std::collections::HashSet<&str> = split(&text.old).into_iter().collect();
            all.extend(split(&text.new).iter().filter(|line| !had.contains(**line)));
        }
        for model in &self.models {
            all.push(&model.new);
            all.extend(model.value.as_deref());
        }
        all
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Same,
    Gone,
    New,
}

/// One line of the instructions on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
}

/// What stands for lines that stay and aren't shown.
pub const LEFT_OUT: &str = "\u{22EF}";

fn split(text: &str) -> Vec<&str> {
    match text {
        "" => Vec::new(),
        text => text.split('\n').collect(),
    }
}

impl NewInstructions {
    /// The lines that go, stay and come, in their place. All of them.
    pub fn lines(&self) -> Vec<Line> {
        let (old, new) = (split(&self.old), split(&self.new));
        let same = |(a, b): &(&&str, &&str)| a == b;
        let head = old.iter().zip(&new).take_while(same).count();
        let (old_rest, new_rest) = (&old[head..], &new[head..]);
        let tail = (old_rest.iter().rev().zip(new_rest.iter().rev()))
            .take_while(same)
            .count();
        let (gone, come) = (
            &old_rest[..old_rest.len() - tail],
            &new_rest[..new_rest.len() - tail],
        );
        let line = |kind, text: &&str| Line {
            kind,
            text: (*text).to_owned(),
        };
        let mut lines: Vec<Line> = Vec::with_capacity(old.len() + come.len());
        lines.extend(old[..head].iter().map(|text| line(LineKind::Same, text)));
        for (kind, text) in between(gone, come) {
            lines.push(line(kind, &text));
        }
        let tail = &old[old.len() - tail..];
        lines.extend(tail.iter().map(|text| line(LineKind::Same, text)));
        lines
    }

    /// The same, with a long run of lines that stay cut to its ends. What
    /// goes and comes is always all there.
    pub fn short_lines(&self) -> Vec<Line> {
        let all = self.lines();
        let mut short: Vec<Line> = Vec::new();
        let mut runs = all.chunk_by(|a, b| a.kind == b.kind).peekable();
        while let Some(run) = runs.next() {
            let before = usize::from(!short.is_empty());
            let after = usize::from(runs.peek().is_some());
            if run[0].kind != LineKind::Same || run.len() <= before + after + 1 {
                short.extend_from_slice(run);
                continue;
            }
            short.extend_from_slice(&run[..before]);
            short.push(Line {
                kind: LineKind::Same,
                text: LEFT_OUT.into(),
            });
            short.extend_from_slice(&run[run.len() - after..]);
        }
        short
    }
}

/// The lines between those that are the same at both ends: the longest run in
/// common stays.
fn between<'a>(gone: &[&'a str], come: &[&'a str]) -> Vec<(LineKind, &'a str)> {
    // Longer than any that a person wrote: then all of it goes and comes.
    const MOST: usize = 1_000_000;
    let (rows, width) = (gone.len(), come.len() + 1);
    let mut lines = Vec::with_capacity(gone.len() + come.len());
    let (mut i, mut j) = (0, 0);
    if (rows + 1) * width <= MOST {
        // How many are in common from here to the end.
        let mut common = vec![0u32; (rows + 1) * width];
        for i in (0..rows).rev() {
            for j in (0..come.len()).rev() {
                common[i * width + j] = if gone[i] == come[j] {
                    common[(i + 1) * width + j + 1] + 1
                } else {
                    common[(i + 1) * width + j].max(common[i * width + j + 1])
                };
            }
        }
        while i < rows && j < come.len() {
            if gone[i] == come[j] {
                lines.push((LineKind::Same, gone[i]));
                (i, j) = (i + 1, j + 1);
            } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
                lines.push((LineKind::Gone, gone[i]));
                i += 1;
            } else {
                lines.push((LineKind::New, come[j]));
                j += 1;
            }
        }
    }
    lines.extend(gone[i..].iter().map(|text| (LineKind::Gone, *text)));
    lines.extend(come[j..].iter().map(|text| (LineKind::New, *text)));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(keys: &[&str]) -> ProjectChange {
        ProjectChange {
            project: "Shop".into(),
            tool: Some(NewTool {
                name: "Parcels".into(),
                target: "npx parcels".into(),
                is_program: true,
                keys: keys.iter().map(|key| (*key).to_owned()).collect(),
            }),
            ..Default::default()
        }
    }

    fn drawn(lines: &[Line]) -> Vec<String> {
        let sign = |kind| match kind {
            LineKind::Same => ' ',
            LineKind::Gone => '-',
            LineKind::New => '+',
        };
        let line = |line: &Line| format!("{}{}", sign(line.kind), line.text);
        lines.iter().map(line).collect()
    }

    fn text(old: &str, new: &str) -> NewInstructions {
        NewInstructions {
            old: old.into(),
            new: new.into(),
        }
    }

    #[test]
    fn a_change_is_said_in_words() {
        let change = tool(&["PARCELS_KEY"]);
        assert_eq!(change.question(), "Add Parcels to Shop?");
        assert_eq!((change.yes(), change.no()), ("Add", "Don’t add"));
        assert_eq!(change.title(), "Parcels, a tool");
        assert_eq!(change.hint("PARCELS_KEY"), "Parcels key (PARCELS_KEY)");
        assert_eq!(tool(&["A", "B"]).hint("A"), "A");
        for (state, line) in [
            (ChangeState::Working, "Adding Parcels to Shop…"),
            (ChangeState::Done, "Parcels added to Shop"),
            (ChangeState::Undone, "Parcels removed"),
            (ChangeState::Failed, "Parcels couldn’t be added"),
        ] {
            assert_eq!(change.line(state), line);
        }

        let mut change = ProjectChange {
            project: "Shop".into(),
            instructions: Some(text("", "Be brief.")),
            ..Default::default()
        };
        assert_eq!(change.question(), "Change Shop?");
        assert_eq!((change.yes(), change.no()), ("Change", "Don’t change"));
        assert_eq!(change.title(), "Instructions");
        assert_eq!(change.line(ChangeState::Undone), "Changed back");
        change.models.push(NewModel {
            role: Role::Thread,
            agent: "codex".into(),
            value: None,
            old: "A".into(),
            new: "B".into(),
        });
        assert_eq!(change.title(), "Instructions and models");
        change.instructions = None;
        assert_eq!(change.title(), "Models");
        assert!(!change.is_empty());
        change.models.clear();
        assert!(change.is_empty());
    }

    #[test]
    fn lines_go_stay_and_come_in_their_place() {
        let change = text("a\nb\nc\nd", "a\nx\nc\nd\ne");
        assert_eq!(drawn(&change.lines()), [" a", "-b", "+x", " c", " d", "+e"]);
        assert_eq!(drawn(&text("", "a\nb").lines()), ["+a", "+b"]);
        assert_eq!(drawn(&text("a", "").lines()), ["-a"]);
        assert_eq!(drawn(&text("a\na", "a").lines()), [" a", "-a"]);
        assert_eq!(drawn(&text("a", "a").lines()), [" a"]);
    }

    #[test]
    fn only_lines_that_stay_are_left_out() {
        let change = text("1\n2\n3\n4\n5\n6\n7\n8\n9", "1\n2\n3\n4\nx\n6\n7\n8\n9\ny");
        assert_eq!(
            drawn(&change.short_lines()),
            [" ⋯", " 4", "-5", "+x", " 6", " ⋯", " 9", "+y"]
        );
        // One line isn't left out for a sign that takes as much room.
        let change = text("1\n2\nx", "1\n2\ny");
        assert_eq!(drawn(&change.short_lines()), [" 1", " 2", "-x", "+y"]);
        let change = text("1\nx", "1\ny");
        assert_eq!(drawn(&change.short_lines()), [" 1", "-x", "+y"]);
    }

    #[test]
    fn texts_of_any_length_are_compared() {
        let many = |c: &str| vec![c; 3_000].join("\n");
        let change = text(&many("a"), &many("b"));
        let lines = change.lines();
        assert_eq!(lines.len(), 6_000);
        assert!(lines[..3_000].iter().all(|l| l.kind == LineKind::Gone));
    }

    #[test]
    fn what_was_there_before_is_nothing_it_brings() {
        let change = ProjectChange {
            instructions: Some(text("odd\u{200b}\nb", "odd\u{200b}\nc")),
            ..Default::default()
        };
        assert_eq!(change.brings(), ["c"]);
        assert_eq!(tool(&["K"]).brings(), ["Parcels", "npx parcels", "K"]);
    }

    /// As the Mac app and the iPhone write it.
    #[test]
    fn its_json_is_the_macs() {
        let json = serde_json::to_value(tool(&["K"])).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "project": "Shop", "tool": {
                "name": "Parcels", "target": "npx parcels", "isProgram": true, "keys": ["K"] } })
        );
        assert_eq!(
            serde_json::to_value(Role::Coordinator).unwrap(),
            "coordinator"
        );
        assert_eq!(serde_json::to_value(Role::Thread).unwrap(), "thread");
        for one in AgentsMay::ALL {
            assert_eq!(serde_json::to_value(one).unwrap(), one.as_str());
            assert_eq!(AgentsMay::named(one.as_str()), Some(one));
        }
    }
}
