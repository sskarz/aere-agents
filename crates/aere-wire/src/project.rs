use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{About, Bytes, Id, SignInOffer};

/// The projects and chats of one machine, and what can be done with them from afar. `None` in a field that says what is possible:
/// an Aere from before that.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Projects {
    pub projects: Vec<Project>,
    /// Sites that run there can be opened from here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opens_ports: Option<bool>,
    /// (To a phone) Where this machine can be reached now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    /// Projects there are made, renamed and removed from here, with one of these agents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<Agent>>,
    /// The version of the program on a machine without a screen. `None`: a Mac.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linux_program: Option<String>,
    /// It just started there and doesn't know its agents yet: `agents` is empty for now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub looks_for_agents: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<About>,
    /// The chats there outside projects, the newest first. To a phone only when one came, went or moved: otherwise `None` is as
    /// before, and `changed_chats` has the rows that say something else now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chats: Option<Vec<Thread>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_chats: Option<Vec<Thread>>,
    /// A chat's folder, model, mode and thinking can be picked from a phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_picks: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_edits: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_files: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starts_threads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub makes_projects: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes_projects: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shows_media: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shows_artifacts: Option<bool>,
    /// And is told what there is ([`crate::Event::Artifacts`]), with its versions, and changes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lists_artifacts: Option<bool>,
    /// Designs, slides and documents are changed and commented on from a phone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes_designs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub says_usage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keeps_notes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switches_agents: Option<bool>,
    /// The same for a project's chats, with their next message ([`crate::NextAgent`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switches_project_agents: Option<bool>,
    /// A phone makes folders in those it is offered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub makes_folders: Option<bool>,
    /// Choices that are `only_there` are taken from a phone too, once it warned the person (`is_sure`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_free_modes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_settings: Option<bool>,
    /// A project's icon, folders, tools, skills, plugins and what it may do are changed from a phone, and those out of the list are
    /// brought back or removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sets_up_projects: Option<bool>,
    /// (To a phone) The projects out of the list, with no more than their names and icons. `None`: as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived: Option<Vec<Project>>,
    /// (To a phone) The agents that can be signed in again from it. `None`: none can be on that machine, whatever it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_ins: Option<Vec<SignInOffer>>,
    /// (To a phone) The agents whose plugins and skills it can look after there ([`crate::Request::Plugins`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_agents: Option<Vec<Agent>>,
    /// This host answers desktop Macs too for options, commands, usage, project settings, notes, artifacts, media and files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_shares_all: Option<bool>,
}

impl Projects {
    /// Leaves out the chats that a phone which knows `known` has already.
    pub fn leave_out_chats(&mut self, known: Option<&[Thread]>) {
        let (Some(known), Some(now)) = (known, &self.chats) else {
            return;
        };
        if known.len() != now.len() || known.iter().zip(now).any(|(a, b)| a.id != b.id) {
            return;
        }
        let changed: Vec<_> = known
            .iter()
            .zip(now)
            .filter(|(a, b)| a != b)
            .map(|(_, b)| b.clone())
            .collect();
        self.chats = None;
        self.changed_chats = (!changed.is_empty()).then_some(changed);
    }

    /// Leaves out the icons that a phone which was told `had` has already.
    pub fn leave_out_icons(&mut self, had: Option<&Self>) {
        let Some(had) = had else { return };
        for project in &mut self.projects {
            let mut before = had.projects.iter();
            if before.any(|one| one.id == project.id && one.icon == project.icon) {
                project.icon = None;
            }
        }
    }

    /// Leaves out the projects out of the list, if a phone was told `had`, with the same ones.
    pub fn leave_out_archived(&mut self, had: Option<&Self>) {
        if had.is_some_and(|had| had.archived == self.archived) {
            self.archived = None;
        }
    }

    /// The chats after this was said to one that had `known`.
    pub fn chats_after(&self, known: Option<&[Thread]>) -> Option<Vec<Thread>> {
        if let Some(chats) = &self.chats {
            return Some(chats.clone());
        }
        let known = known?;
        let new: BTreeMap<Id, &Thread> = self
            .changed_chats
            .iter()
            .flatten()
            .map(|thread| (thread.id, thread))
            .collect();
        Some(
            known
                .iter()
                .map(|thread| new.get(&thread.id).copied().unwrap_or(thread).clone())
                .collect(),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: Id,
    pub name: String,
    /// The name of an icon, or "picture", a line end and the picture in Base64: each app draws what it knows of it. To a phone only
    /// when it changed: `None` is as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// "aere-docs · own copy per thread": words, never a path.
    pub folder_line: String,
    /// The project's profile there, when that machine has several.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub needs_you: i64,
    /// `None`: nobody has written to its coordinator yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<Thread>,
    pub threads: Vec<Thread>,
    /// The agent the person picked for its threads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_agent: Option<String>,
    /// The model a new thread starts with, for each agent the project has a say in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_models: Option<BTreeMap<String, String>>,
    /// The same for its coordinator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_models: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_muted: Option<bool>,
}

/// One line of a list of threads or chats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    /// The chat's lasting key on its machine.
    pub id: Id,
    /// "t3".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub title: String,
    /// The agent's kind ("claude"); one an app doesn't know is drawn by its name.
    pub agent: String,
    pub agent_name: String,
    /// "needsYou", "review", "working", "idle", "resolved".
    pub group: String,
    pub line: String,
    /// In seconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<f64>,
    /// The question it waits on, so the list marks each one once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// It finished, and the person hasn't looked at it since on any device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_unseen: Option<bool>,
    /// The branch it works on, when it has its own copy of the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The addresses of its pull requests, the newest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pulls: Option<Vec<String>>,
    /// Its work can be brought in, or doesn't fit yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge: Option<Merge>,
}

/// What a thread did in its own copy, and whether it fits into the project's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merge {
    /// The branch the folder is on.
    pub into: String,
    pub commits: i64,
    /// The last of them.
    pub commit: String,
    /// It doesn't fit yet: what to ask the thread for. `None`: it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asks: Option<String>,
}

/// An agent that is ready on a machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub kind: String,
    pub name: String,
    /// It said last that it isn't signed in there. Only a hint: a chat with it can still be tried.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_signed_out: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionChoice {
    pub value: String,
    pub name: String,
    /// The agent's few words about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// The heading it stands under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// A mode in which the agent never asks, or may not: picked at that machine, or once the person was warned ([`crate::ChatSetup`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub only_there: Option<bool>,
    /// A model: what pays for it, where that machine knows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pay: Option<ModelPay>,
}

/// What pays for a model. Never any part of a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPay {
    /// "plan", "key", "balance" or "free". A newer Aere may say another one.
    pub kind: String,
    /// "Go plan", "API key".
    pub name: String,
    /// Where a key comes from: "From your shell".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// What an agent lets the person set for a chat, as the agent itself says it: Aere has no list of models or modes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickOption {
    pub id: String,
    pub name: String,
    /// "model", "mode", "thought_level", another harness category (e.g. "model_config"), or "option".
    pub kind: String,
    /// The choice it is on (for a boolean option, "true" or "false").
    pub value: String,
    pub choices: Vec<OptionChoice>,
    /// (Of a new chat's mode) What chats begun at that machine start in, where that one is `only_there` and so isn't `value`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usual: Option<String>,
    /// True for a boolean toggle option (`value` is "true" or "false"). `None` on older hosts.
    #[serde(rename = "isBoolean", default, skip_serializing_if = "Option::is_none")]
    pub is_boolean: Option<bool>,
    /// Short description of the option itself (used for boolean toggles). `None` on older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

impl PickOption {
    /// Some agents list hundreds of models.
    pub const MAX_CHOICES: usize = 300;

    /// Whether `value` is a valid selection for this option.
    pub fn takes(&self, value: &str) -> bool {
        if self.is_boolean == Some(true) {
            return value == "true" || value == "false";
        }
        self.choices.iter().any(|choice| choice.value == value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub agent: String,
    /// `None`: for the next chat with that agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    pub options: Vec<PickOption>,
    /// The host doesn't know yet and is asking the agent: the list comes, or this again without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_coming: Option<bool>,
}

/// One of an agent's commands and skills, as "/" lists them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommand {
    /// Without the "/".
    pub name: String,
    pub line: String,
    /// What to type after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// A skill this agent only takes up in a new chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_new_chat: Option<bool>,
    /// Never sent to the agent: the app does it ("newChat", "earlierChats", "model", "permissions", "options", "usage", "rename",
    /// "attach", "copy", "accounts", "help", "close", "status", "tools"). One an app doesn't know isn't shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<String>,
    /// Other names it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aliases: Option<Vec<String>>,
}

impl AgentCommand {
    pub const MAX: usize = 500;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommands {
    pub agent: String,
    /// `None`: for the next chat with that agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    pub commands: Vec<AgentCommand>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    /// The whole path, "/Users/sam/code/app".
    pub path: String,
    pub name: String,
    /// It is a git project: its threads can each have their own copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_git: Option<bool>,
}

/// One folder there and what is in it, or where to begin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folders {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The folder around it. `None`: there is none to look at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Those used there last, in front (only where to begin).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent: Option<Vec<Folder>>,
    pub folders: Vec<Folder>,
    /// There are more than travel.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_cut: Option<bool>,
    /// Why it can't be looked at, in plain words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl Folders {
    pub const MAX: usize = 500;
}

/// What an agent says about its plan, and about a chat: how full it is and what it used.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub agent: String,
    /// `None`: what it says about the plan, which is the same in all its chats.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    /// How full that chat is, 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full: Option<f64>,
    /// "Claude Max".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Empty: it has none, or doesn't say.
    pub limits: Vec<Limits>,
    /// The host is asking the agent now: this comes again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_coming: Option<bool>,
    /// Its person has to sign in on that machine first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_sign_in: Option<bool>,
    // Only of a chat. What its agent doesn't report is `None`, and so is all of it from a machine before this.
    /// The last reply's tokens, and the whole chat's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<Tokens>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whole: Option<Tokens>,
    /// What the chat cost ("$0.06"), or would at API rates on a plan that doesn't charge it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_rates: Option<String>,
    /// The account's last days, the oldest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days: Option<Vec<DayTokens>>,
}

/// What tokens went to, as the agent counts them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub total: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_input: Option<i64>,
    /// In place of `new_input` from an agent whose counts don't add up in a known way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<i64>,
    /// The most used first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<ModelTokens>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelTokens {
    pub name: String,
    pub total: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTokens {
    /// "2026-12-25".
    pub date: String,
    pub tokens: i64,
}

/// One allowance: the plan's, or that of one model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub meters: Vec<Meter>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meter {
    pub id: String,
    /// "5-hour limit".
    pub name: String,
    /// How much of it is used, 0 to 1. `None`: only `text` says something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    /// What it says besides ("$12.40 of $50.00").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// In seconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<f64>,
    /// Nothing is left of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_reached: Option<bool>,
}

/// What agents remember across chats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notes {
    /// Chats there are offered them.
    pub is_on: bool,
    /// The profile whose chats a phone starts comes first.
    pub groups: Vec<NoteGroup>,
    /// Each open project's own. Its chats always have them. `None`: a machine that doesn't say them to a phone yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<NoteGroup>>,
}

/// One profile's, or one project's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteGroup {
    pub id: Id,
    /// `None`: that machine has only one profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The one changed last first.
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    /// Its name in the profile's memory, "writing-style.md".
    pub file: String,
    pub name: String,
    /// The one line that says what it is about.
    pub line: String,
    /// "Saved by Codex", "Changed outside Aere".
    pub by: String,
    /// In seconds since 1970.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<f64>,
    /// The person's own rule: agents don't change it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_rule: Option<bool>,
}

/// Why a note with `was` isn't saved. The phone knows it by these words: never change them.
pub const CHANGED_MEANWHILE: &str = "It was changed meanwhile.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoteChange {
    /// `file` `None`: a new one. `was`: its text as the phone read it. When it isn't that any more it is not saved
    /// ([`CHANGED_MEANWHILE`]), and the person asked. `None`: whatever is there.
    Save {
        owner: Id,
        #[serde(skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        name: String,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        was: Option<String>,
    },
    Delete {
        owner: Id,
        file: String,
    },
    /// The one that was just deleted, as it was.
    PutBack {
        owner: Id,
        file: String,
    },
    /// Whether chats there remember.
    Remember {
        #[serde(rename = "_0")]
        on: bool,
    },
}

/// One alert on a phone while its app is closed. It travels sealed with the phone's [`AlertKey`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    /// "t3, New grid"
    pub title: String,
    /// "Wants to run: git push"
    pub line: String,
    /// `None`: only a try.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    /// The question it is about, and its option that says no, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<String>,
    /// In seconds since 1970.
    pub at: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertKey {
    pub secret: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertOffer {
    /// False: that Aere can't send any.
    pub is_possible: bool,
    /// The key, once this phone asked for them. `None`: off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<AlertKey>,
    /// The way they come: [`AlertOffer::WAY`]. `None`: an older Aere, whose alerts an app of today doesn't show.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way: Option<i64>,
}

impl AlertOffer {
    /// One for a question, whatever number of phones it goes to.
    pub const WAY: i64 = 2;
}
