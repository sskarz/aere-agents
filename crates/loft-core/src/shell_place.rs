// Added for Aere Agents.
//! Which folder an agent's command runs in when the agent doesn't say
//! (Claude Code): the thread's, as long as nothing the agent ran could have
//! taken its shell somewhere else. "Always allow in this project" goes by it
//! ([`crate::allowed_here`]).
//!
//! Aere only reads the steps that the agent reports. What it can't read
//! counts as having left. The Mac app has the same rules and the same rows of
//! tests (`ProjectShellPlace.swift` in aere-browser): change both.

mod reader;

use loft_protocol::{COMMAND_IS_TITLE, Item, ItemBody, ItemId, ItemStatus, ToolKind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const MAX_OPEN: usize = 100;
/// A longer command isn't read. (Some agents send one again with every word
/// they add.)
const MAX_READ: usize = 16_000;

/// How the person's shell reads a command, and where it stood at first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shell {
    /// The thread's folder.
    folder: String,
    reads_notes: bool,
}

impl Shell {
    /// `env`: what the agents are started with.
    pub(crate) fn new(folder: &str, env: &HashMap<String, String>) -> Self {
        // The old bash that comes with macOS reads a message in
        // `"$(cat <<'EOF' … EOF )"` its own way.
        let shell = ["CLAUDE_CODE_SHELL", "SHELL"]
            .iter()
            .find_map(|name| env.get(*name).filter(|shell| !shell.is_empty()));
        Self {
            folder: folder.to_owned(),
            reads_notes: shell.is_some_and(|shell| shell.ends_with("/zsh")),
        }
    }

    /// Whether a shell that stood in the thread's folder may stand somewhere
    /// else after `command`. A program doesn't move the shell it was started
    /// from: only what the shell does itself counts.
    pub(crate) fn leaves(&self, command: &str) -> bool {
        if command.len() > MAX_READ {
            return true;
        }
        match start(command) {
            // "cd /the/threads/folder && …" stays.
            Some((folder, rest)) if trimmed(folder) == trimmed(&self.folder) => self.moves(rest),
            _ => self.moves(command),
        }
    }

    /// Whether `command` says itself where all of it runs, so that it doesn't
    /// matter where the shell is: "cd /a/folder && npm test".
    pub(crate) fn names_its_folder(&self, command: &str) -> bool {
        let Some((_, rest)) = start(command).filter(|_| command.len() <= MAX_READ) else {
            return false;
        };
        if rest.is_empty() || rest.contains('\\') || self.moves(rest) {
            return false;
        }
        // Without the folder nothing may run: no `;`, `||`, `&` or new line
        // after it.
        let rest = rest.replace(">&", "").replace("&&", "");
        !rest.contains("||") && !rest.contains([';', '&', '\n', '\r'])
    }

    fn moves(&self, command: &str) -> bool {
        !reader::stays(command, self.reads_notes)
    }

    /// Whether the agent may stand somewhere else than in the thread's folder
    /// after this step.
    fn is_left_by(&self, step: &ItemBody) -> bool {
        let ItemBody::ToolCall {
            tool,
            tool_kind,
            title,
            input,
            ..
        } = step
        else {
            return false;
        };
        let runs = |input: &Value| command(input).is_none_or(|command| self.leaves(&command));
        match tool_kind {
            // (Claude Code's for a command that runs already.)
            ToolKind::Command if matches!(&**tool, "BashOutput" | "KillShell" | "KillBash") => {
                false
            }
            ToolKind::Command => runs(input),
            ToolKind::Subagent => !works_here(input),
            // (Claude Code: EnterWorktree and ExitWorktree, and helpers in a
            // folder of their own whose steps may not say whose they are.)
            ToolKind::Other => {
                let names = [tool, title];
                let is_worktree = |name: &&String| name.to_lowercase().contains("worktree");
                names.iter().any(is_worktree)
                    || names.iter().any(|name| name.starts_with("Workflow"))
                    // Not a shell that is read here.
                    || tool == "PowerShell"
                    // A command, whatever the agent calls the step.
                    || NAMES.iter().any(|name| input.get(*name).is_some()) && runs(input)
            }
            _ => false,
        }
    }
}

/// What agents call the command in a step's input.
const NAMES: [&str; 4] = ["command", "cmd", "CommandLine", "command_line"];

/// The command that a step runs; `None` when it doesn't say, or not for sure.
fn command(input: &Value) -> Option<String> {
    if input.get(COMMAND_IS_TITLE).is_some() {
        return None;
    }
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(words) => {
            let words: Option<Vec<_>> = words.iter().map(Value::as_str).collect();
            words.map(|words| words.join(" "))
        }
        _ => None,
    };
    let mut said = NAMES.iter().filter_map(|name| input.get(*name)).map(text);
    let first = said.next()??;
    // More than one: they have to say the same.
    said.all(|other| other.as_ref() == Some(&first))
        .then_some(first)
}

/// A helper that Claude Code itself comes with, in the same folder. (One of
/// the person's own may always have another.)
fn works_here(input: &Value) -> bool {
    const ITS_OWN: [&str; 5] = [
        "general-purpose",
        "explore",
        "plan",
        "claude-code-guide",
        "statusline-setup",
    ];
    let Some(input) = input.as_object().filter(|input| !input.is_empty()) else {
        return false;
    };
    let is_apart = input.contains_key("isolation") || input.contains_key("cwd");
    let kind = input.get("subagent_type").and_then(Value::as_str);
    let kind = kind.unwrap_or("general-purpose").to_lowercase();
    !is_apart && ITS_OWN.contains(&&*kind)
}

fn trimmed(folder: &str) -> &str {
    match folder.strip_suffix('/') {
        Some(rest) if !rest.is_empty() => rest,
        _ => folder,
    }
}

/// The whole path that `command` goes to first, written out, and what follows
/// its "&&".
pub(crate) fn start(command: &str) -> Option<(&str, &str)> {
    let spaces = [' ', '\t'];
    let after = command.trim_start_matches(spaces).strip_prefix("cd")?;
    let path = after.trim_start_matches(spaces);
    if path.len() == after.len() {
        return None;
    }
    let (folder, rest) = match path.chars().next()? {
        '"' => path[1..].split_once('"')?,
        '\'' => path[1..].split_once('\'')?,
        _ => {
            let is_plain = |c: char| c.is_ascii_alphanumeric() || "_./@%+,:-".contains(c);
            path.split_at(path.find(|c| !is_plain(c)).unwrap_or(path.len()))
        }
    };
    let is_filled = path.starts_with('"') && folder.contains(['$', '`', '\\', '!']);
    if !folder.starts_with('/') || is_filled || folder.contains(['\r', '\n']) {
        return None;
    }
    let rest = rest.trim_start_matches(spaces);
    if rest.is_empty() {
        return Some((folder, rest));
    }
    let rest = rest.strip_prefix("&&")?;
    (!rest.starts_with('&')).then_some((folder, rest))
}

/// Where the shell of a thread's agent may be.
#[derive(Debug)]
pub(crate) struct ShellPlace {
    shell: Shell,
    /// Once left, it counts as elsewhere for the rest of the chat.
    has_left: bool,
    /// Steps that haven't ended and leave the folder, or don't say yet what
    /// they run.
    open: HashSet<ItemId>,
    /// Whether what the chat held before was read too.
    is_whole: bool,
}

impl ShellPlace {
    /// `has_left`: what was kept of it.
    pub(crate) fn new(shell: Shell, has_left: bool) -> Self {
        Self {
            shell,
            has_left,
            open: HashSet::new(),
            is_whole: false,
        }
    }

    /// Another folder or another shell than before: the chat has to be read
    /// again.
    pub(crate) fn look_from(&mut self, shell: Shell) {
        if self.shell != shell {
            self.shell = shell;
            self.is_whole = false;
        }
    }

    pub(crate) fn wants_the_chat(&self) -> bool {
        !self.is_whole && !self.has_left
    }

    pub(crate) fn knows_the_chat(&mut self) {
        self.is_whole = true;
    }

    fn leave(&mut self) {
        self.has_left = true;
        self.open = HashSet::new();
    }

    /// A step that the chat held. `None`: one that can't be read.
    pub(crate) fn note_old(&mut self, item: Option<&Item>) {
        match item {
            Some(item) => self.note(item),
            None => self.leave(),
        }
    }

    pub(crate) fn has_left(&self) -> bool {
        self.has_left
    }

    /// Whether it may be somewhere else than in the thread's folder.
    /// `asked`: the step that is asked about, which hasn't run.
    pub(crate) fn may_have_left(&self, asked: Option<&ItemId>) -> bool {
        self.has_left || self.open.iter().any(|id| Some(id) != asked)
    }

    /// A step of the agent's arrived or changed.
    pub(crate) fn note(&mut self, item: &Item) {
        let ItemBody::ToolCall { tool_kind, .. } = &item.body else {
            return;
        };
        if self.has_left {
            return;
        }
        if self.shell.is_left_by(&item.body) {
            self.open.insert(item.id.clone());
        } else if matches!(tool_kind, ToolKind::Command | ToolKind::Subagent) {
            // (An update that no longer says which step it is takes nothing
            // back.)
            self.open.remove(&item.id);
        }
        let has_ended = item.status != ItemStatus::InProgress;
        if self.open.len() > MAX_OPEN || has_ended && self.open.contains(&item.id) {
            self.leave();
        }
    }
}

#[cfg(test)]
mod tests;
