//! How a project is set up, for the phone that shows and changes it: its folders, the plugins, tools and skills it has, and what its
//! threads do without asking. What brings something new onto this machine isn't offered: only a folder that the phone was shown.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::Path;
use std::sync::Arc;

use aere_wire::{
    AgentChange, AllowedRule, FolderChange, KitDrawing, KitPicture, PartChange, ProjectFolder,
    ProjectPart, ProjectSettings,
};
use loft_protocol::command_text::words_on_a_line;
use loft_protocol::project_kit::{Part, Setup, SetupChange, SetupFolder, Stands, called};
use loft_protocol::{
    Allowed, ErrorBody, ErrorCode, MAX_INSTRUCTIONS, ProjectContext, ProjectId, Stamp,
};

use crate::chat::wire_id;
use crate::engine::Engine;
use crate::folders::short;
use crate::jobs::{CANT_DO, Problem, Typed};
use crate::plugins::{self, Logos};
use crate::text::one_line;

const MAX_LINE: usize = 160;
/// More than the engine keeps.
const MAX_CHANGES: usize = 100;
const PLUGIN: &str = "plugin";
const TOOL: &str = "tool";
const SKILL: &str = "skill";
/// For the person at the phone.
pub(crate) const NOT_OPEN: &str = "This project isn\u{2019}t open on that machine any more.";
const NOT_THEIRS: &str = "Your agents don\u{2019}t have that any more.";
const NOT_THERE: &str = "The project doesn\u{2019}t have that any more.";

/// Without its models: those the agents say.
pub(crate) async fn of(
    engine: &dyn Engine,
    project: ProjectId,
    home: &Path,
    logos: &Logos,
) -> Result<ProjectSettings, ErrorBody> {
    let Setup {
        context,
        folders,
        allowed,
        agents,
    } = engine.setup(project.clone()).await?;
    let changes = context
        .changes
        .iter()
        .take(MAX_CHANGES)
        .map(|one| AgentChange {
            id: wire_id(&one.id),
            title: one_line(&one.title, 300),
            by: one_line(&one.by, 300),
            date: one.at_ms as f64 / 1_000.0,
            is_undone: one.is_undone,
        });
    Ok(ProjectSettings {
        agents_may: Some(context.agents_may.as_str().to_owned()),
        changes: Some(changes.collect()),
        folders: Some(folders.iter().map(|one| folder(one, home)).collect()),
        parts: Some(parts(&context, &project, logos)),
        allowed: Some(allowed.iter().map(rule).collect()),
        instructions: context.instructions,
        most: MAX_INSTRUCTIONS as i64,
        models: Vec::new(),
        agent_items: Some(plugins::items(&agents, &context.agents_off, logos)),
        is_reading_agent_items: agents.is_loading.then_some(true),
    })
}

fn folder(one: &SetupFolder, home: &Path) -> ProjectFolder {
    let folder = &one.folder;
    let within = Path::new(&folder.path).parent();
    let line = within.map_or_else(String::new, |within| short(within, home));
    ProjectFolder {
        path: folder.path.clone(),
        name: one_line(folder.name(), 200),
        line: one_line(&line, MAX_LINE),
        own_copy: folder.is_git.then_some(folder.own_copy),
        is_missing: one.is_missing.then_some(true),
    }
}

/// In the order and the words of the project's page here.
fn parts(context: &ProjectContext, project: &ProjectId, logos: &Logos) -> Vec<ProjectPart> {
    let part = |picture: KitPicture,
                kind: &str,
                id: &str,
                name: &str,
                line: &str,
                is_on,
                is_problem: bool| ProjectPart {
        id: format!("{kind}.{id}"),
        kind: kind.into(),
        name: called(name),
        line: one_line(line, MAX_LINE),
        is_on,
        is_problem: is_problem.then_some(true),
        picture: Some(picture),
    };
    let plugins = context.plugins.iter().map(|plugin| {
        let its = context.tools.iter();
        let its = its.filter(|tool| tool.plugin.as_ref() == Some(&plugin.id));
        let stands = Stands::of_plugin(plugin, &its.cloned().collect::<Vec<_>>());
        let name = &plugin.name;
        part(
            logos.logo(Some(project), plugin.logo.as_deref()),
            PLUGIN,
            &plugin.id,
            name,
            &stands.line,
            plugin.is_on,
            stands.is_bad,
        )
    });
    // (A plugin's are in its row.)
    let tools = context.tools.iter().filter(|tool| tool.plugin.is_none());
    let tools = tools.map(|tool| {
        let stands = Stands::of(tool);
        part(
            KitDrawing::Plug.into(),
            TOOL,
            &tool.id,
            &tool.name,
            &stands.line,
            tool.is_on,
            stands.is_bad,
        )
    });
    let skills = context.skills.iter().map(|skill| {
        let line = skill.problem.as_ref().unwrap_or(&skill.description);
        let is_problem = skill.is_on && skill.problem.is_some();
        part(
            KitDrawing::Skill.into(),
            SKILL,
            &skill.id,
            &skill.name,
            line,
            skill.is_on,
            is_problem,
        )
    });
    plugins.chain(tools).chain(skills).collect()
}

fn rule(what: &Allowed) -> AllowedRule {
    AllowedRule {
        id: rule_id(what),
        name: match what {
            // (The phone has no letters for code.)
            Allowed::Command { command, folder } => format!(
                "Run {} in {}",
                words_on_a_line(command, 80),
                words_on_a_line(folder, 60)
            ),
            _ => what.words(words_on_a_line),
        },
    }
}

/// The same for the same one, also after this program started anew. A command can be longer than an id.
fn rule_id(what: &Allowed) -> String {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// What a phone wants changed. What it takes to know that is looked up as it is done.
pub(crate) enum Change {
    Icon(String),
    NewCoordinator(loft_protocol::ThreadId),
    AddFolder(Typed),
    Folder(String, FolderChange),
    Part(String, PartChange),
    OfAgents(String, bool),
    Disallow(String),
}

/// `None`: it is done.
pub(crate) async fn change(
    engine: &Arc<dyn Engine>,
    project: &ProjectId,
    change: Change,
) -> Problem {
    let change = match change {
        Change::Icon(name) => match Stamp::named(&name).filter(|it| it.name() == name) {
            Some(stamp) => SetupChange::Icon(stamp),
            // (A picture is dropped in here.)
            None => return Some("Pick that icon on that machine itself.".into()),
        },
        Change::NewCoordinator(chat) => SetupChange::NewCoordinator(chat),
        Change::AddFolder(typed) => match typed.find().await {
            // (It may be in another project too.)
            Ok((path, _)) => SetupChange::AddFolder(path),
            Err(problem) => return Some(problem),
        },
        Change::Folder(path, FolderChange::Remove {}) => SetupChange::RemoveFolder(path),
        Change::Folder(path, FolderChange::OwnCopy { on }) => SetupChange::OwnCopy(path, on),
        Change::Folder(_, FolderChange::Add {}) => return Some(CANT_DO.into()),
        Change::Part(id, change) => match (part_of(&id), change) {
            (Some(part), PartChange::Turn { on }) => SetupChange::Turn(part, on),
            (Some(part), PartChange::Remove {}) => SetupChange::Remove(part),
            (None, PartChange::Turn { .. }) => return Some(NOT_THERE.into()),
            (None, PartChange::Remove {}) => return None,
        },
        Change::OfAgents(id, on) => match plugins::item_of(&id) {
            Some((group, name)) => SetupChange::TurnOfAgents(group, name, on),
            None => return Some(NOT_THEIRS.into()),
        },
        Change::Disallow(id) => {
            let Ok(now) = engine.setup(project.clone()).await else {
                return Some(CANT_DO.into());
            };
            // (Taken back already is what was asked.)
            let what = now.allowed.into_iter().find(|what| rule_id(what) == id)?;
            SetupChange::Disallow(what)
        }
    };
    let done = engine.change_setup(project.clone(), change).await;
    let why = done.err()?;
    Some(match why.code {
        ErrorCode::NotFound => NOT_OPEN.into(),
        _ => said(&why),
    })
}

/// What was refused, in the engine's words for the person. Any other is nothing for them.
pub(crate) fn said(why: &ErrorBody) -> String {
    match why.code {
        ErrorCode::Conflict | ErrorCode::BadRequest => one_line(&why.message, 300),
        _ => CANT_DO.into(),
    }
}

fn part_of(id: &str) -> Option<Part> {
    let (kind, id) = id.split_once('.')?;
    let id = id.to_owned();
    match kind {
        PLUGIN => Some(Part::Plugin(id)),
        TOOL => Some(Part::Tool(id)),
        SKILL => Some(Part::Skill(id)),
        _ => None,
    }
}

/// What a phone has open.
pub(crate) struct Follows {
    pub project: ProjectId,
    /// Under which it asked: what is said to that is what it knows.
    pub ask: String,
    pub said: Option<ProjectSettings>,
}
