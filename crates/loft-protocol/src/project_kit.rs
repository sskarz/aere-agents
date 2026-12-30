// Changed for Aere Agents: new here.
//! How a project's own tools and plugins are said to stand, in a window and
//! on the person's iPhone alike, and what that iPhone changes of how a project
//! is set up. What a tool says of itself can be anybody's words: it stays on
//! its line.

use crate::agent_rows::{Group, Items};
use crate::command_text::words_on_a_line;
use crate::{Allowed, ProjectContext, ProjectPlugin, ProjectTool, Stamp, ThreadId, WorkFolder};

const NAME_CHARACTERS: usize = 100;
const WORDS_CHARACTERS: usize = 1_000;
const OFF: &str = "Off · chats don’t load it";

/// How it stands with the person's sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn {
    /// It never asked for one.
    None,
    Wanted,
    /// They are signed in, and it needs them to do it again.
    WantsMore,
    /// Its page is open.
    Waiting,
    Done,
}

impl SignIn {
    pub fn of(tool: &ProjectTool) -> Self {
        let is = &tool.sign_in;
        match (is.is_waiting, is.is_wanted && tool.is_on, is.is_done) {
            (true, ..) => Self::Waiting,
            (_, true, true) => Self::WantsMore,
            (_, true, false) => Self::Wanted,
            (_, _, true) => Self::Done,
            _ => Self::None,
        }
    }

    pub fn is_wanted(self) -> bool {
        matches!(self, Self::Wanted | Self::WantsMore)
    }
}

/// How one of them stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stands {
    /// "14 tools · this project only", "Couldn’t start: …".
    pub line: String,
    /// It doesn't work, or wants the person.
    pub is_bad: bool,
    pub sign_in: SignIn,
}

impl Stands {
    pub fn of(tool: &ProjectTool) -> Self {
        let sign_in = SignIn::of(tool);
        let line = match (sign_in, &tool.problem, tool.tool_count) {
            _ if !tool.is_on => OFF.into(),
            // (Whose page it is isn't the tool's word: that is the browser's address.)
            (SignIn::Waiting, ..) => match &tool.sign_in.at {
                Some(at) => format!("Waiting for you to sign in at {}…", called(at)),
                None => "Opening its page…".into(),
            },
            (SignIn::WantsMore, ..) if tool.sign_in.wants_more => {
                "Sign in again to allow what it needs".into()
            }
            (SignIn::WantsMore, ..) => "Sign in again to use it".into(),
            (SignIn::Wanted, None, Some(_)) => "Sign in to use all of it".into(),
            (SignIn::Wanted, ..) => "Sign in to use it".into(),
            (_, Some(problem), _) => format!("Couldn’t start: {}", on_a_line(problem)),
            (_, None, Some(count)) => format!("{} · this project only", count_of(count as usize)),
            (_, None, None) => "This project only".into(),
        };
        let fails = tool.is_on && tool.problem.is_some() && sign_in != SignIn::Waiting;
        Self {
            line,
            is_bad: fails || sign_in.is_wanted(),
            sign_in,
        }
    }

    /// `tools`: those that came with it.
    pub fn of_plugin(plugin: &ProjectPlugin, tools: &[ProjectTool]) -> Self {
        let sign_in = sign_in(tools);
        let failed = tools.iter().find_map(|tool| tool.problem.as_deref());
        let (line, is_bad) = match (sign_in, failed) {
            _ if !plugin.is_on => (OFF.into(), false),
            (SignIn::Waiting, _) => {
                let waits = signs_in(tools).map(Self::of);
                (waits.map(|its| its.line).unwrap_or_default(), false)
            }
            (is, _) if is.is_wanted() => match tools.len() {
                1 => ("Sign in to use it".into(), true),
                _ => ("Sign in to use all of it".into(), true),
            },
            (_, Some(why)) => (
                format!("Its tools couldn’t start: {}", on_a_line(why)),
                true,
            ),
            _ => (brings(plugin, tools), false),
        };
        Self {
            line,
            is_bad,
            sign_in,
        }
    }
}

/// The tool a sign-in is about: the first that wants one, else the first that
/// has one.
pub fn signs_in(tools: &[ProjectTool]) -> Option<&ProjectTool> {
    let with = |is: fn(SignIn) -> bool| tools.iter().find(|tool| is(SignIn::of(tool)));
    with(|is| is == SignIn::Waiting)
        .or_else(|| with(SignIn::is_wanted))
        .or_else(|| with(|is| is == SignIn::Done))
}

/// How a plugin stands with it, by its tools.
pub fn sign_in(tools: &[ProjectTool]) -> SignIn {
    signs_in(tools).map_or(SignIn::None, SignIn::of)
}

/// "2 tools"
pub fn count_of(count: usize) -> String {
    format!("{count} {}", if count == 1 { "tool" } else { "tools" })
}

pub fn on_a_line(words: &str) -> String {
    words_on_a_line(words, WORDS_CHARACTERS)
}

pub fn called(name: &str) -> String {
    words_on_a_line(name, NAME_CHARACTERS)
}

/// "2 tools and 4 skills · update available"
fn brings(plugin: &ProjectPlugin, tools: &[ProjectTool]) -> String {
    let counts: Option<Vec<u32>> = tools.iter().map(|tool| tool.tool_count).collect();
    let counts = counts.filter(|counts| !counts.is_empty());
    let brings = on_a_line(&plugin.brings);
    let line = match (counts, brings.strip_prefix("Tools")) {
        (Some(counts), Some(rest)) => {
            let count: u64 = counts.into_iter().map(u64::from).sum();
            format!("{}{rest}", count_of(count as usize))
        }
        _ => brings,
    };
    match plugin.has_update {
        true => format!("{line} · update available"),
        false => line,
    }
}

/// How a project is set up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    pub context: ProjectContext,
    pub folders: Vec<SetupFolder>,
    pub allowed: Vec<Allowed>,
    /// What its agents have for every chat, as far as that was read.
    pub agents: Items,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupFolder {
    pub folder: WorkFolder,
    /// It isn't where it was: its disk may be out.
    pub is_missing: bool,
}

/// All that a phone changes of it. Nothing new comes in but a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupChange {
    Icon(Stamp),
    /// One that the phone was offered.
    AddFolder(String),
    RemoveFolder(String),
    /// Whether each thread has its own copy of it.
    OwnCopy(String, bool),
    Turn(Part, bool),
    Remove(Part),
    /// One of [`Setup::agents`], by its name, for every agent that can leave it out.
    TurnOfAgents(Group, String, bool),
    Disallow(Allowed),
    /// The coordinator starts over. The old chat, if it is that one still.
    NewCoordinator(ThreadId),
}

/// By its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Plugin(String),
    Tool(String),
    Skill(String),
}
