// Added for Aere Agents.
//! An agent's own earlier chats: listed, named, taken off the list and opened
//! as a chat here that goes on in the agent's own session. What the agent
//! keeps is only ever read: names and what is hidden are ours
//! (`<home>/private/earlier-chats.json`).
//!
//! The list says what a chat's id and folder are, so nobody can have an agent
//! started with an id or in a folder that it didn't list itself.

use crate::{Core, CoreResult, agent_env, first_words, harness_config, internal, lock};
use loft_harness::earlier::{Gone, LONGEST_TITLE, ListsNone, Past, Said, is_placeholder, line};
use loft_harness::{Harness, ToolResult};
use loft_protocol::{
    EarlierChat, EarlierPage, ErrorBody, ErrorCode, Event, HarnessId, HarnessSessionState, Item,
    ItemBody, ItemId, ItemStatus, NoticeLevel, Response, Thread, ThreadId, ThreadWorkspace, Turn,
    TurnId, TurnStatus,
};
use loft_store::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// So many of each agent's are known at a time.
const MOST_LISTED: usize = 20_000;
/// So many names and hidden ones are kept of each agent, the newest.
const MOST_KEPT: usize = 10_000;
/// Today's app gives each chat without a folder one of its own, called this
/// and a UUID.
const OWN_FOLDER: &str = "aere-agent-chat-";

#[derive(Default)]
pub(crate) struct EarlierChats {
    /// What each agent listed.
    listed: HashMap<HarnessId, HashMap<String, EarlierChat>>,
    /// `None` until the file was read.
    ours: Option<HashMap<HarnessId, Ours>>,
}

/// What we keep about an agent's chats.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Ours {
    /// What the person calls a chat that isn't a thread here.
    names: Vec<(String, String)>,
    /// Deleted by the person: the agent keeps them.
    hidden: Vec<String>,
}

impl Ours {
    fn name(&self, id: &str) -> Option<&str> {
        let (_, name) = self.names.iter().find(|(named, _)| named == id)?;
        Some(name)
    }
}

impl EarlierChats {
    fn ours(&mut self, file: Option<&Path>) -> &mut HashMap<HarnessId, Ours> {
        self.ours.get_or_insert_with(|| {
            file.and_then(|file| std::fs::read(file).ok())
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default()
        })
    }
}

fn push<T>(all: &mut Vec<T>, one: T) {
    all.push(one);
    let over = all.len().saturating_sub(MOST_KEPT);
    all.drain(..over);
}

impl Core {
    fn earlier_chats_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("earlier-chats.json"))
    }

    /// Changes what we keep about `harness`'s chats.
    fn keep_about_chats(
        &self,
        harness: &HarnessId,
        change: impl FnOnce(&mut Ours),
    ) -> CoreResult<()> {
        let file = self.earlier_chats_file();
        let mut chats = lock(&self.earlier_chats);
        let ours = chats.ours(file.as_deref());
        change(ours.entry(harness.clone()).or_default());
        let Some(file) = file else {
            return Ok(());
        };
        let json = serde_json::to_vec(ours).map_err(internal)?;
        loft_config::replace_private(&file, &json).map_err(internal)
    }

    /// A page of `harness`'s own earlier chats.
    pub(crate) async fn earlier_chats(
        self: &Arc<Self>,
        harness: HarnessId,
        after: Option<String>,
    ) -> CoreResult<EarlierPage> {
        let agent = self.known_harness(&harness)?;
        let asked = self.asked_of(&harness).await;
        let core = self.clone();
        let list = move || {
            let page = agent.earlier_chats(&asked.env, asked.binary, after.as_deref());
            let page = page.map_err(|err| {
                let mut why = failed(&harness, &err);
                if !why.message.ends_with('.') {
                    why.message = format!("Couldn't get the chats: {}", why.message);
                }
                why
            })?;
            core.as_shown(&harness, page)
        };
        tokio::task::spawn_blocking(list).await.map_err(internal)?
    }

    fn known_harness(&self, harness: &HarnessId) -> CoreResult<Arc<dyn Harness>> {
        self.harness(harness).ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::BadRequest,
                format!("unknown harness `{harness}`"),
            )
        })
    }

    async fn asked_of(&self, harness: &HarnessId) -> Asked {
        let base = self.env_async().await;
        let config = harness_config(&self.config(), harness);
        Asked {
            env: agent_env(&base, &config),
            binary: (config.path != "auto").then(|| PathBuf::from(&config.path)),
        }
    }

    /// What the agent listed as the person sees it, and remembered.
    fn as_shown(&self, harness: &HarnessId, mut page: EarlierPage) -> CoreResult<EarlierPage> {
        let threads = self.with_store(|s| s.threads_and_aside())?;
        let here: HashMap<&str, &Thread> = (threads.iter())
            .filter_map(|thread| Some((session_of(thread, harness)?, thread)))
            .collect();
        let asks = self.asks_dirs();
        let places = self.places_of_own_folders();
        let file = self.earlier_chats_file();
        let mut kept = lock(&self.earlier_chats);
        let kept = &mut *kept;
        kept.ours(file.as_deref());
        let ours = kept.ours.as_ref().and_then(|ours| ours.get(harness));
        let hidden: HashSet<&str> = (ours.iter())
            .flat_map(|ours| ours.hidden.iter().map(String::as_str))
            .collect();
        page.chats.retain_mut(|chat| {
            let folder = chat.folder.as_deref().map(Path::new);
            // Asked by us, not by the person.
            if hidden.contains(chat.id.as_str())
                || folder.is_some_and(|f| asks.iter().any(|a| a == f))
            {
                return false;
            }
            chat.own_folder = folder.is_some_and(|folder| is_own_folder(folder, &places));
            let thread = here.get(chat.id.as_str());
            chat.thread = thread.map(|thread| thread.id.clone());
            let ours = (thread.map(|thread| thread.title.as_str()))
                .filter(|title| *title != "New thread")
                .or_else(|| ours?.name(&chat.id));
            chat.title = match ours {
                Some(ours) => line(ours, LONGEST_TITLE),
                None => name_of(chat),
            };
            chat.is_message = false;
            true
        });
        let listed = kept.listed.entry(harness.clone()).or_default();
        // (Not with each first page: another window may be further down.)
        if listed.len() + page.chats.len() > MOST_LISTED {
            listed.clear();
        }
        listed.extend((page.chats.iter()).map(|chat| (chat.id.clone(), chat.clone())));
        Ok(page)
    }

    /// Where agents' programs are asked things that belong to no chat.
    fn asks_dirs(&self) -> Vec<PathBuf> {
        let own = self
            .opts()
            .paths
            .as_ref()
            .map(|paths| paths.private_dir().join("ask"));
        let own = own
            .into_iter()
            .chain([std::env::temp_dir().join("agentloft-ask")]);
        own.flat_map(|dir| [loft_config::canonicalize(&dir).ok(), Some(dir)])
            .flatten()
            .collect()
    }

    /// The chat `id` as `harness` listed it.
    fn listed_chat(&self, harness: &HarnessId, id: &str) -> CoreResult<EarlierChat> {
        let chats = lock(&self.earlier_chats);
        let listed = chats.listed.get(harness).and_then(|listed| listed.get(id));
        listed.cloned().ok_or_else(|| {
            ErrorBody::new(ErrorCode::NotFound, "That chat isn't on the list any more.")
        })
    }

    fn thread_of_session(&self, harness: &HarnessId, id: &str) -> CoreResult<Option<Thread>> {
        let threads = self.with_store(|s| s.threads_and_aside())?;
        Ok((threads.into_iter()).find(|thread| session_of(thread, harness) == Some(id)))
    }

    pub(crate) async fn rename_earlier_chat(
        self: &Arc<Self>,
        harness: HarnessId,
        id: String,
        title: &str,
    ) -> CoreResult<Response> {
        self.listed_chat(&harness, &id)?;
        let title = line(title, LONGEST_TITLE);
        if let Some(thread) = self.thread_of_session(&harness, &id)? {
            return self.rename_thread(&thread.id, &title).await;
        }
        self.keep_about_chats(&harness, |ours| {
            ours.names.retain(|(named, _)| *named != id);
            if !title.is_empty() {
                push(&mut ours.names, (id, title));
            }
        })?;
        Ok(Response::Ok)
    }

    pub(crate) fn hide_earlier_chat(
        &self,
        harness: &HarnessId,
        id: String,
        hidden: bool,
    ) -> CoreResult<()> {
        if hidden {
            self.listed_chat(harness, &id)?;
        }
        self.keep_about_chats(harness, |ours| {
            ours.hidden.retain(|other| *other != id);
            if hidden {
                push(&mut ours.hidden, id);
            }
        })
    }

    /// The person deleted `thread`: it doesn't come back as one of its
    /// agents' own.
    pub(crate) fn hide_sessions(&self, thread: &Thread) {
        for (harness, session) in sessions_of(thread) {
            let session = session.to_owned();
            if let Err(err) = self.keep_about_chats(&harness, |ours| {
                ours.hidden.retain(|other| *other != session);
                push(&mut ours.hidden, session);
            }) {
                tracing::warn!(err = %err.message, "couldn't keep that a chat was deleted");
            }
        }
    }

    /// Opens one of `harness`'s chats: the thread that it is here, or a new
    /// one with what was said, which goes on in the agent's session. When the
    /// agent can't give it, a new chat says why.
    pub(crate) async fn open_earlier_chat(
        self: &Arc<Self>,
        harness: HarnessId,
        id: String,
    ) -> CoreResult<Response> {
        let agent = self.known_harness(&harness)?;
        if let Some(thread) = self.thread_of_session(&harness, &id)? {
            // (Out of the archive, if it is there.)
            return self.unarchive_thread(&thread.id).await;
        }
        let chat = self.listed_chat(&harness, &id)?;
        let asked = self.asked_of(&harness).await;
        let core = self.clone();
        let open = move || {
            let folder = core.folder_again(&chat);
            let past = core.past_of(&*agent, asked, &chat, folder.as_deref());
            core.as_thread(harness, chat, folder, past)
        };
        let thread = tokio::task::spawn_blocking(open)
            .await
            .map_err(internal)??;
        Ok(Response::Thread { thread })
    }

    /// The folder the chat ran in, if it is there. The empty one that was
    /// made for a chat alone is made again: agents find a chat by its folder.
    fn folder_again(&self, chat: &EarlierChat) -> Option<PathBuf> {
        let folder = PathBuf::from(chat.folder.as_deref()?);
        if !folder.is_absolute() {
            return None;
        }
        // (In the temporary folder somebody else may have made it.)
        let temp = std::env::temp_dir();
        let temp = [loft_config::canonicalize(&temp).ok(), Some(temp)];
        let is_in_temp = || temp.iter().flatten().any(|t| folder.parent() == Some(t));
        if chat.own_folder && (!folder.exists() || is_in_temp()) {
            loft_config::private_dir(&folder).ok()?;
        }
        (folder.is_dir() && !self.is_the_engines_own(&folder)).then_some(folder)
    }

    /// Where chats' own folders are made, by us or by today's app.
    fn places_of_own_folders(&self) -> Vec<PathBuf> {
        let env = self.env();
        let home = env.get("HOME").map(PathBuf::from);
        let homes = home
            .iter()
            .flat_map(|home| [home.join(".aere/chats"), home.join(".aere-dev/chats")]);
        let places = homes.chain([std::env::temp_dir(), self.opts().chats_dir.clone()]);
        let both = |place: PathBuf| [loft_config::canonicalize(&place).ok(), Some(place)];
        places.flat_map(both).flatten().collect()
    }

    /// What was said in the chat. Blocking.
    fn past_of(
        &self,
        agent: &dyn Harness,
        asked: Asked,
        chat: &EarlierChat,
        folder: Option<&Path>,
    ) -> anyhow::Result<Told> {
        anyhow::ensure!(
            folder.is_some() || agent.goes_on_elsewhere(),
            "the folder it ran in can't be found"
        );
        let mut files = loft_harness::ProjectFiles::BringNothing;
        // Its program runs for that: not where the person would be asked
        // first what the folder's files may start.
        if agent.reads_earlier_chats_in_their_folder()
            && let Some(folder) = folder
        {
            match self.project_files_unasked(agent, folder) {
                Some(allowed) => files = allowed,
                None => return Ok(Told::NotYet),
            }
        }
        let elsewhere;
        let cwd = match folder {
            Some(folder) => folder,
            None => {
                elsewhere = loft_config::ask_dir()?;
                &elsewhere
            }
        };
        let past = agent.earlier_chat(&asked.env, asked.binary, &chat.id, cwd, files)?;
        Ok(Told::Past(past))
    }

    /// The chat as a thread here. Blocking.
    fn as_thread(
        &self,
        harness: HarnessId,
        chat: EarlierChat,
        folder: Option<PathBuf>,
        past: anyhow::Result<Told>,
    ) -> CoreResult<Thread> {
        let agent = crate::forks::harness_display(&harness);
        let project = self.chats_project()?;
        let title = Some(chat.title.clone()).filter(|title| !title.is_empty());
        // Nobody names it later: its first message was long ago.
        let title = title.or_else(|| match &past {
            Ok(Told::Past(past)) => Some(first_words::title(past.first_message()?)),
            _ => None,
        });
        let title = title.filter(|title| !title.is_empty());
        let mut thread = self.new_thread(ThreadId::new(), &project, harness.clone(), title)?;
        thread.workspace = ThreadWorkspace::Local;
        let mut story = Story::new(&thread, chat.updated_at_ms.unwrap_or_else(now_ms));
        let is_there = past.is_ok();
        match past {
            Ok(Told::Past(past)) => {
                if past.is_cut() {
                    let text = "The beginning of this chat isn't shown here.";
                    story.notice(NoticeLevel::Info, text.into());
                }
                for mut said in past.into_said() {
                    let images = said
                        .result
                        .as_mut()
                        .map(|result| std::mem::take(&mut result.images));
                    let images = self.store_images(&thread.id, images.unwrap_or_default());
                    story.said(said, images);
                }
            }
            Ok(Told::NotYet) => {
                let text = format!(
                    "What was said before isn't shown here: this folder has settings for \
                     {agent} that you haven't allowed yet. {agent} still knows it."
                );
                story.notice(NoticeLevel::Info, text);
            }
            Err(err) => {
                let why = failed(&harness, &err).message;
                let why = why.trim_end_matches(['.', '!']);
                let text = format!("Couldn't reopen that chat: {why}. This is a new one.");
                thread.title = "New thread".into();
                story.notice(NoticeLevel::Warning, text);
            }
        }
        let own = Path::new(&project.root_path).join(thread.id.as_str());
        let cwd = match folder.filter(|_| is_there) {
            // As if the person had picked it: a link put in its place later
            // leads nowhere. (What nobody can pick is only where it runs.)
            Some(folder) if !chat.own_folder => {
                thread.folder = self.picked(&folder.to_string_lossy()).ok();
                thread.folder.as_ref().map_or(folder, PathBuf::from)
            }
            Some(folder) => folder,
            None => {
                std::fs::create_dir_all(&own).map_err(internal)?;
                own
            }
        };
        thread.cwd = cwd.to_string_lossy().into_owned();
        let (turns, items) = story.end();
        if is_there {
            thread.native_session_id = Some(chat.id.clone());
            thread.started_at_ms =
                Some(turns.first().map_or_else(now_ms, |turn| turn.started_at_ms));
            thread.harness_sessions.insert(
                harness.as_str().to_owned(),
                HarnessSessionState {
                    native_session_id: Some(chat.id.clone()),
                    last_seen_ordinal: turns.last().map_or(0, |turn| turn.ordinal),
                    // It may have run in a freer mode than is picked here.
                    left_mode: true,
                    ..Default::default()
                },
            );
        }
        let mut events = vec![Event::ThreadCreated {
            thread: thread.clone(),
        }];
        events.extend(turns.into_iter().map(|turn| Event::TurnStarted { turn }));
        events.extend(items.into_iter().map(|item| Event::ItemUpserted { item }));
        // Opened twice at the same time, the first one is it.
        let _one_at_a_time = lock(&self.opening_chats);
        if is_there && let Some(first) = self.thread_of_session(&harness, &chat.id)? {
            let _ = std::fs::remove_dir_all(self.opts().attachments_dir.join(thread.id.as_str()));
            return Ok(first);
        }
        self.commit(events)?;
        Ok(thread)
    }
}

/// How a harness's program is started.
struct Asked {
    env: HashMap<String, String>,
    binary: Option<PathBuf>,
}

/// What an agent gave of a chat.
enum Told {
    Past(Past),
    /// Its program can't run there before the person was asked.
    NotYet,
}

/// Every session that `thread` has or had with an agent.
fn sessions_of(thread: &Thread) -> impl Iterator<Item = (HarnessId, &str)> {
    let now = thread.native_session_id.as_deref();
    let now = now.map(|id| (thread.harness.clone(), id));
    let all = thread
        .harness_sessions
        .iter()
        .filter_map(|(harness, session)| {
            Some((
                HarnessId(harness.clone()),
                session.native_session_id.as_deref()?,
            ))
        });
    now.into_iter().chain(all)
}

fn session_of<'a>(thread: &'a Thread, harness: &HarnessId) -> Option<&'a str> {
    sessions_of(thread).find_map(|(of, id)| (of == *harness).then_some(id))
}

/// What a chat is called that has no name here. Empty: nothing says it.
fn name_of(chat: &EarlierChat) -> String {
    if is_placeholder(&chat.title) || is_copys_name(&chat.title) {
        return String::new();
    }
    if chat.is_message {
        return first_words::title(&chat.title);
    }
    chat.title.clone()
}

/// The name of the copy of a folder that today's app had an agent work in
/// ("claude-code-7763"), not words that anyone wrote.
fn is_copys_name(title: &str) -> bool {
    let agents = ["claude-code", "codex", "opencode", "antigravity", "copilot"];
    title.rsplit_once('-').is_some_and(|(agent, number)| {
        let is_number = number.len() == 4
            && number
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        is_number && agents.contains(&agent)
    })
}

/// Whether `folder` was made for one chat, by us or by today's app, in one
/// of `places`.
fn is_own_folder(folder: &Path, places: &[PathBuf]) -> bool {
    let Some(name) = folder.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let id = name.strip_prefix(OWN_FOLDER).unwrap_or(name);
    uuid::Uuid::try_parse(id).is_ok()
        && (folder.parent()).is_some_and(|parent| places.iter().any(|place| place == parent))
}

/// What the person is told when an agent couldn't be asked.
fn failed(harness: &HarnessId, err: &anyhow::Error) -> ErrorBody {
    let agent = crate::forks::harness_display(harness);
    if err.is::<ListsNone>() {
        let text = format!("{agent} doesn't list its earlier chats.");
        return ErrorBody::new(ErrorCode::Unsupported, text);
    }
    if err.is::<Gone>() {
        let text = format!("{agent} doesn't have this chat any more");
        return ErrorBody::new(ErrorCode::NotFound, text);
    }
    let is_slow = err.chain().any(|err| {
        matches!(
            err.downcast_ref(),
            Some(std::sync::mpsc::RecvTimeoutError::Timeout)
        )
    });
    if is_slow {
        let text = format!("{agent} didn't answer in time. Try again, or check it's signed in.");
        return ErrorBody::new(ErrorCode::Harness, text);
    }
    ErrorBody::new(ErrorCode::Harness, line(&format!("{err:#}"), 300))
}

/// A thread's timeline, put together from what was said.
struct Story {
    thread: ThreadId,
    harness: HarnessId,
    turns: Vec<Turn>,
    items: Vec<Item>,
    now_ms: i64,
}

impl Story {
    /// What says no time of its own was said at `at_ms`.
    fn new(thread: &Thread, at_ms: i64) -> Self {
        Self {
            thread: thread.id.clone(),
            harness: thread.harness.clone(),
            turns: Vec::new(),
            items: Vec::new(),
            now_ms: at_ms,
        }
    }

    fn notice(&mut self, level: NoticeLevel, text: String) {
        self.push(
            ItemBody::Notice { level, text },
            ItemStatus::Completed,
            self.now_ms,
            None,
        );
    }

    fn said(&mut self, mut said: Said, images: Vec<loft_protocol::AttachmentRef>) {
        let at_ms = said.at_ms.unwrap_or(self.now_ms);
        // What the person says begins a turn. (Two messages in a row are one.)
        let goes_on = (self.items.last())
            .is_some_and(|item| matches!(item.body, ItemBody::UserMessage { .. }));
        if self.turns.is_empty() || (said.by_person() && !goes_on) {
            self.turns.push(Turn {
                id: TurnId::new(),
                thread_id: self.thread.clone(),
                ordinal: self.turns.len() as u32 + 1,
                status: TurnStatus::Completed,
                started_at_ms: at_ms,
                ended_at_ms: Some(at_ms),
                usage: None,
                error: None,
                checkpoint_before: None,
                checkpoint_after: None,
                native_turn: None,
                changes: None,
                acted: false,
                most: None,
                context: None,
                model: None,
                harness: Some(self.harness.clone()),
            });
        }
        match &mut said.body {
            ItemBody::UserMessage { attachments, .. } => *attachments = images,
            ItemBody::ToolCall {
                output,
                is_error,
                images: shown,
                ..
            } => {
                if let Some(ToolResult {
                    output: gave,
                    is_error: is_bad,
                    ..
                }) = said.result
                {
                    *output = Some(gave);
                    *is_error = is_bad;
                }
                *shown = images;
            }
            _ => {}
        }
        let turn = self.turns.last_mut().map(|turn| {
            turn.ended_at_ms = turn.ended_at_ms.max(Some(at_ms));
            turn.id.clone()
        });
        self.push(said.body, said.status, at_ms, turn);
    }

    fn push(&mut self, body: ItemBody, status: ItemStatus, at_ms: i64, turn_id: Option<TurnId>) {
        self.items.push(Item {
            id: ItemId::new(),
            thread_id: self.thread.clone(),
            turn_id,
            ordinal: self.items.len() as u64 + 1,
            status,
            body,
            updated_at_ms: at_ms,
            parent_id: None,
            started_at_ms: Some(at_ms),
        });
    }

    fn end(self) -> (Vec<Turn>, Vec<Item>) {
        (self.turns, self.items)
    }
}

#[cfg(test)]
#[path = "earlier_chats_tests.rs"]
mod tests;
