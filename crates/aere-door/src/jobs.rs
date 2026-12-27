// Changed for Aere Agents.
//! What a device asked for, told to the engine step by step. Each answers `None` when it is done, or why it wasn't, in words for the
//! person who is somewhere else.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aere_secure::Now;
use aere_wire::{
    Card, CardKind, FilePart, FileState, Folders, Id, ONLY_ON_THE_HOST, Question, SKIP,
};
use loft_protocol::{
    CardPress, DecisionKind, ErrorBody, ErrorCode, HarnessId, ItemBody, ModeInfo, ModelInfo,
    PermissionMode, ProjectId, Request, RequestId, RequestStatus, Response, Snapshot, Thread,
    ThreadId, ThreadStatus, Topic, TurnStatus,
};

use crate::agents::{self, Agent, MODE, OWN};
use crate::asks::NOT_WAITING;
use crate::chat::{self, engine_id};
use crate::engine::{Engine, Made, NewChat};
use crate::files::{self, Files, NOT_THERE};
use crate::folders;
use crate::text::one_line;

pub(crate) type Problem = Option<String>;

pub(crate) const GONE: &str = "That chat isn't there any more.";
pub(crate) const NO_PROJECT: &str = "This project is archived, or was removed.";
const CANT_TAKE: &str = "This chat can't take a message right now.";
pub(crate) const CANT_DO: &str = "That couldn\u{2019}t be done on that machine.";
pub(crate) const NO_AGENT: &str = "No agent is ready on that machine. Set one up there first.";
const CANT_START: &str = "The chat couldn't be started on that machine.";
const AT_WORK: &str = "It\u{2019}s still working. Stop it first.";
const MESSAGE_WAITS: &str = "A message still waits there. Send or remove it first.";
const CANT_THAT_WAY: &str =
    "That question can't be answered that way from here. Open its thread and answer it there.";
const CANT_ANSWER_HERE: &str =
    "That question can't be answered from here right now. Open its thread and answer it there.";
const LOOK_TIME: Duration = Duration::from_secs(6);
const USED_TIME: Duration = Duration::from_secs(1);
/// Of the folders used last, those that are looked at. Some may be gone.
const MAX_USED: usize = 2 * folders::MAX_RECENT;

/// Its words may be the engine's own, for a person who sits there: only those about the agent help one who doesn't.
fn why(error: &ErrorBody, otherwise: &str) -> String {
    match error.code {
        ErrorCode::NotFound => GONE.into(),
        ErrorCode::Harness | ErrorCode::Conflict => one_line(&error.message, 300),
        _ => otherwise.into(),
    }
}

pub(crate) async fn ask(engine: Arc<dyn Engine>, request: Request) -> Problem {
    engine
        .ask(request)
        .await
        .err()
        .map(|error| why(&error, CANT_DO))
}

/// `None` as an answer, whatever became of it: a turn that ended meanwhile needn't be stopped.
pub(crate) async fn stop(engine: Arc<dyn Engine>, thread_id: ThreadId) -> Problem {
    engine.ask(Request::Interrupt { thread_id }).await.ok();
    None
}

/// A message with the files that `device` sent for it.
pub(crate) struct Message {
    pub text: String,
    pub files: Vec<Id>,
    pub device: String,
    pub received: Arc<Mutex<Files>>,
}

impl Message {
    fn received(&self) -> MutexGuard<'_, Files> {
        self.received.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has_all(&self) -> bool {
        self.received()
            .attachments(&self.device, &self.files)
            .is_some()
    }
}

pub(crate) async fn send(engine: Arc<dyn Engine>, thread: Thread, message: Message) -> Problem {
    let attachments = message
        .received()
        .attachments(&message.device, &message.files);
    let Some(attachments) = attachments else {
        return Some(NOT_THERE.into());
    };
    let thread_id = thread.id.clone();
    if thread.status == ThreadStatus::Archived {
        let thread_id = thread_id.clone();
        if let Err(error) = engine.ask(Request::UnarchiveThread { thread_id }).await {
            return Some(why(&error, CANT_TAKE));
        }
    }
    if let Some(answer) = answer(&*engine, &thread_id, &message.text).await {
        // An answer is words. Its files go before it.
        if !attachments.is_empty() {
            let files = Request::Enqueue {
                thread_id: thread_id.clone(),
                text: "Files for my answer:".into(),
                attachments: attachments.clone(),
            };
            if let Err(error) = engine.ask(files).await {
                return Some(why(&error, CANT_TAKE));
            }
        }
        match engine.ask(answer).await {
            Ok(_) => {
                message.received().are_done(&message.device, &message.files);
                return None;
            }
            // It was answered meanwhile: then this is a message.
            Err(error) if attachments.is_empty() => {
                tracing::debug!(%error.message, "a question was over");
            }
            Err(error) => return Some(why(&error, CANT_TAKE)),
        }
    }
    let request = Request::Enqueue {
        thread_id: thread_id.clone(),
        text: message.text.clone(),
        attachments,
    };
    match engine.ask(request).await {
        Err(error) => return Some(why(&error, CANT_TAKE)),
        // It waits behind others.
        Ok(Response::Ok) => go_on(&*engine, thread_id).await,
        Ok(_) => {}
    }
    message.received().are_done(&message.device, &message.files);
    None
}

/// What answers the question that is open in a chat with this message, as the
/// computer's own message box does.
async fn answer(engine: &dyn Engine, chat: &ThreadId, text: &str) -> Option<Request> {
    let open = engine.open_requests().await.ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let now = i64::try_from(now.as_millis()).ok()?;
    open.iter()
        .rev()
        .filter(|request| request.thread_id == *chat)
        .find_map(|request| {
            Some(Request::RespondRequest {
                thread_id: chat.clone(),
                request_id: request.id.clone(),
                decision: DecisionKind::AllowOnce,
                reply: Some(request.answered_by(text, now)?),
            })
        })
}

/// To the project's own chat, which is made if there is none yet.
pub(crate) async fn send_to_coordinator(
    engine: Arc<dyn Engine>,
    project_id: ProjectId,
    harness: HarnessId,
    is_phone: bool,
    message: Message,
) -> Problem {
    if !message.has_all() {
        return Some(NOT_THERE.into());
    }
    let open = Request::OpenCoordinator {
        project_id,
        harness,
    };
    let thread = match engine.ask(open).await {
        Ok(Response::Thread { thread }) => thread,
        Ok(_) => return Some(CANT_DO.into()),
        Err(error) => return Some(why(&error, CANT_START)),
    };
    // As with every other chat that a phone begins.
    if is_phone && !thread.is_started() {
        // Its mode is the usual one, or was picked here already. As it is by itself, the agent may never ask.
        let is_usual = || engine.usual_mode(&thread.harness).is_none();
        let never_asks = match thread.permission_mode {
            None => !is_usual(),
            Some(mode) => {
                mode == PermissionMode::FullAccess || thread.mode_unsure && !thread.mode_open
            }
        };
        let ask_first = agents::level_value(PermissionMode::AskAll);
        if never_asks
            && let Some(request) = agents::set(&thread, MODE, &ask_first)
            && let Err(error) = engine.ask(request).await
        {
            return Some(why(&error, CANT_START));
        }
    }
    send(engine, thread, message).await
}

/// A thread of a project is done, or isn't after all.
pub(crate) async fn resolve(engine: Arc<dyn Engine>, thread: Thread, resolved: bool) -> Problem {
    let thread_id = thread.id.clone();
    let mut requests = Vec::new();
    if !resolved && thread.status == ThreadStatus::Archived {
        let thread_id = thread_id.clone();
        requests.push(Request::UnarchiveThread { thread_id });
    }
    if resolved != thread.is_resolved() {
        requests.push(Request::SetThreadResolved {
            thread_id,
            resolved,
        });
    }
    for request in requests {
        match engine.ask(request).await {
            Err(error) if error.code == ErrorCode::Conflict => {
                let is_idle = thread.status == ThreadStatus::Idle && !thread.is_waiting();
                let is_idle = is_idle || thread.status == ThreadStatus::Error;
                // Else it is being looked up which agent goes on.
                let has_message = match engine.look(Topic::Thread(thread.id.clone())).await {
                    Ok(Snapshot::Thread { queue, .. }) => queue.iter().any(|one| one.is_persons()),
                    _ => true,
                };
                let waits = is_idle && has_message;
                return Some(if waits { MESSAGE_WAITS } else { AT_WORK }.into());
            }
            Err(error) => return Some(why(&error, CANT_DO)),
            Ok(_) => {}
        }
    }
    None
}

/// A button on one of the cards in `chat`, or words typed into it. `known`: the card, where the chat is held here.
pub(crate) async fn press_card(
    engine: Arc<dyn Engine>,
    chat: Thread,
    card: Id,
    known: Option<Card>,
    action: Option<String>,
    words: Vec<String>,
) -> Problem {
    let id = card;
    let card = match known {
        Some(card) => Some(card),
        None => card_in(&*engine, &chat.id, id).await,
    };
    let Some(card) = card else {
        return Some(GONE.into());
    };
    let (thread, request, press, otherwise) = match card.kind {
        CardKind::Permission {
            thread,
            request,
            answer: None,
            ..
        } => {
            let press = match action.as_deref() {
                Some("allowOnce") => Some(CardPress::AllowOnce),
                Some("deny") => Some(CardPress::Deny),
                _ => None,
            };
            (thread, request, press, CANT_THAT_WAY)
        }
        CardKind::Question {
            thread,
            request,
            question,
            answer: None,
            ..
        } => {
            let press = answer_on_card(&question, action.as_deref(), &words);
            (thread, request, press, CANT_ANSWER_HERE)
        }
        CardKind::Permission { .. } | CardKind::Question { .. } => {
            return Some(NOT_WAITING.into());
        }
        // The engine makes no plans to press.
        CardKind::Plan { .. } => return Some(CANT_DO.into()),
        // The others are only looked at.
        _ => return None,
    };
    let Some(press) = press.filter(|_| chat.is_coordinator()) else {
        return Some(otherwise.into());
    };
    let thread_id = ThreadId(engine_id(thread));
    let request_id = RequestId(request.to_lowercase());
    let request = Request::PressCard {
        project_id: chat.project_id,
        thread_id: thread_id.clone(),
        request_id: request_id.clone(),
        press,
    };
    let error = engine.ask(request).await.err()?;
    // Somebody was faster, or it can't be answered on its card.
    let is_answered = error.code == ErrorCode::Conflict && {
        let asked = match engine.look(Topic::Thread(thread_id)).await {
            Ok(Snapshot::Thread { requests, .. }) => {
                requests.into_iter().find(|one| one.id == request_id)
            }
            _ => None,
        };
        match asked {
            Some(asked) => asked.status != RequestStatus::Open,
            // One of several that were asked at once is only on its card.
            None => !card_in(&*engine, &chat.id, id).await.is_some_and(waits),
        }
    };
    Some(if is_answered { NOT_WAITING } else { otherwise }.into())
}

async fn card_in(engine: &dyn Engine, chat: &ThreadId, card: Id) -> Option<Card> {
    match engine.look(Topic::Thread(chat.clone())).await {
        Ok(Snapshot::Thread { items, .. }) => chat::card(items.iter().rev(), card),
        _ => None,
    }
}

fn waits(card: Card) -> bool {
    matches!(
        card.kind,
        CardKind::Permission { answer: None, .. } | CardKind::Question { answer: None, .. }
    )
}

fn answer_on_card(
    question: &Question,
    action: Option<&str>,
    words: &[String],
) -> Option<CardPress> {
    match action {
        Some(SKIP) => return Some(CardPress::Skip),
        Some(action) => {
            let picked = action.strip_prefix("choice.")?.parse().ok()?;
            let picked = vec![picked];
            return Some(CardPress::Choices { picked });
        }
        None => {}
    }
    // Several choices come back as the words that were shown.
    let place = |word: &String| question.options.iter().position(|it| it.label == *word);
    let picked: Option<Vec<_>> = words.iter().map(place).collect();
    match picked {
        _ if words.is_empty() => None,
        Some(picked) => Some(CardPress::Choices { picked }),
        None => {
            let text = words.join(", ");
            Some(CardPress::Words { text })
        }
    }
}

/// After a turn that was stopped or failed the messages in line wait for the person. They wrote another one: now theirs go. What an
/// agent wrote never goes this way: sent like that it would have the person's word.
async fn go_on(engine: &dyn Engine, thread_id: ThreadId) {
    let Ok(Snapshot::Thread { turns, queue, .. }) =
        engine.look(Topic::Thread(thread_id.clone())).await
    else {
        return;
    };
    let is_busy = turns.iter().any(|turn| turn.status == TurnStatus::Running);
    let first = queue.iter().find(|one| one.is_persons());
    if let Some(first) = first.filter(|_| !is_busy) {
        let id = first.id;
        engine.ask(Request::SendQueued { thread_id, id }).await.ok();
    }
}

pub(crate) struct Start {
    pub id: ThreadId,
    pub place: Place,
    pub agent: HarnessId,
    /// As far as they are known. Empty: the agent is asked.
    pub models: Vec<ModelInfo>,
    pub modes: Vec<ModeInfo>,
    pub picks: BTreeMap<String, String>,
    pub own_copy: Option<bool>,
    pub is_phone: bool,
    pub message: Message,
    pub begins: Begins,
}

/// The chats that are being begun. A device that waited too long for one asks again, and while the first try still goes on nothing says
/// yet that its message is on its way.
#[derive(Clone, Default)]
pub(crate) struct Begins(Arc<Mutex<HashMap<ThreadId, Weak<tokio::sync::Mutex<()>>>>>);

impl Begins {
    /// Whoever holds it begins that chat, one after the other.
    fn of(&self, chat: &ThreadId) -> Arc<tokio::sync::Mutex<()>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, one| one.strong_count() > 0);
        if let Some(one) = all.get(chat).and_then(Weak::upgrade) {
            return one;
        }
        let new = Arc::default();
        all.insert(chat.clone(), Arc::downgrade(&new));
        new
    }
}

pub(crate) enum Place {
    /// Outside all projects.
    Nowhere,
    Project(ProjectId),
    Folder(Typed),
}

/// A folder as the person typed or picked it, and what is known here to compare it with.
pub(crate) struct Typed {
    pub path: String,
    pub home: PathBuf,
    pub recent: Vec<PathBuf>,
    pub projects: Vec<(ProjectId, String, PathBuf)>,
    pub is_phone: bool,
}

impl Typed {
    /// The folder, and the project that is there already.
    async fn find(self) -> Result<(String, Option<(ProjectId, String)>), String> {
        off_thread(move || {
            let place = folders::typed(&self.path, &self.home, &self.recent, self.is_phone);
            let place = place.ok_or(folders::NOT_OFFERED)?;
            if place.parent().is_none() {
                return Err("A whole disk can\u{2019}t be a project.".into());
            }
            if !place.is_dir() {
                return Err(folders::no_folder(&place, &self.home));
            }
            let known = self.projects.into_iter().find(|(_, _, path)| {
                *path == place
                    || std::fs::canonicalize(path)
                        .is_ok_and(|path| std::fs::canonicalize(&place).is_ok_and(|it| it == path))
            });
            let Some(path) = place.to_str() else {
                return Err(folders::no_folder(&place, &self.home));
            };
            Ok((path.to_owned(), known.map(|(id, name, _)| (id, name))))
        })
        .await
        .unwrap_or_else(|| Err(CANT_DO.into()))
    }
}

pub(crate) async fn start(engine: Arc<dyn Engine>, start: Start) -> Problem {
    let begins = start.begins.of(&start.id);
    let _alone = begins.lock().await;
    if !start.message.has_all() {
        return Some(NOT_THERE.into());
    }
    let mut agent = Agent {
        models: start.models,
        modes: start.modes,
        ..Agent::default()
    };
    let is_unknown = |(option, value): (&String, &String)| match option.as_str() {
        MODE => agent.modes.is_empty() && value != OWN,
        _ => agent.models.is_empty(),
    };
    if start.picks.iter().any(is_unknown) {
        (agent.models, agent.modes) = offers(&*engine, start.agent.clone()).await;
    }
    let usual = engine.usual_mode(&start.agent);
    let offered = agent.options(&start.agent, None, usual);
    if let Some(problem) = agents::problem(&start.picks, &offered, &start.agent, start.is_phone) {
        return Some(problem);
    }
    let project = match start.place {
        Place::Nowhere => None,
        Place::Project(id) => Some(id),
        Place::Folder(typed) => match typed.find().await {
            Err(problem) => return Some(problem),
            Ok((_, Some((id, _)))) => Some(id),
            Ok((path, None)) => {
                let id = ProjectId::new();
                match engine.new_project(id, path, None).await {
                    Ok(made) => Some(made.into_inner().id),
                    Err(error) => return Some(why(&error, CANT_DO)),
                }
            }
        },
    };
    let new = NewChat {
        id: start.id,
        project,
        agent: start.agent,
    };
    let thread = match engine.new_chat(new).await {
        Ok(Made::New(thread)) => thread,
        Ok(Made::There(thread)) => return begun(engine, thread, start.message).await,
        Err(error) => return Some(why(&error, CANT_START)),
    };
    let mut requests = Vec::new();
    if let Some(worktree) = start.own_copy {
        requests.push(Request::SetThreadWorkspace {
            thread_id: thread.id.clone(),
            worktree,
            base: None,
        });
    }
    // The model first: the thinking is the model's own.
    for option in &offered {
        let picked = start.picks.get(&option.id).filter(|value| {
            let mut choices = option.choices.iter();
            // A new chat is as the agent is by itself without being told.
            let is_so = **value == OWN && option.value == OWN;
            !is_so && choices.any(|choice| choice.value == **value)
        });
        requests.extend(picked.and_then(|value| agents::set(&thread, &option.id, value)));
    }
    let never_asks = usual == Some(PermissionMode::FullAccess);
    if start.is_phone && never_asks && !start.picks.contains_key(MODE) {
        let ask_first = agents::level_value(PermissionMode::AskAll);
        requests.extend(agents::set(&thread, MODE, &ask_first));
    }
    let mut problem = None;
    for request in requests {
        if let Err(error) = engine.ask(request).await {
            problem = Some(why(&error, CANT_DO));
            break;
        }
    }
    let id = thread.id.clone();
    if problem.is_none() {
        problem = send(engine.clone(), thread, start.message).await;
    }
    if problem.is_some() {
        // Without its first message, or set up otherwise than the person meant, it is nothing. The device can ask again.
        engine
            .ask(Request::DeleteThread { thread_id: id })
            .await
            .ok();
    }
    problem
}

/// The device asks for a chat that is there: it didn't hear the answer, or the person wrote more meanwhile.
async fn begun(engine: Arc<dyn Engine>, thread: Thread, message: Message) -> Problem {
    let looked = engine.look(Topic::Thread(thread.id.clone())).await;
    let Ok(Snapshot::Thread { items, queue, .. }) = looked else {
        // It may have been said.
        return Some(CANT_TAKE.into());
    };
    let mut said = items.iter().filter_map(|item| match &item.body {
        ItemBody::UserMessage { text, .. } => Some(text),
        _ => None,
    });
    if said.any(|text| *text == message.text) || queue.iter().any(|one| one.text == message.text) {
        return None;
    }
    send(engine, thread, message).await
}

pub(crate) async fn add_project(
    engine: Arc<dyn Engine>,
    id: ProjectId,
    typed: Typed,
    name: Option<String>,
) -> Problem {
    let name = name
        .map(|name| one_line(&name, 80))
        .filter(|name| !name.is_empty());
    if typed.path.trim().is_empty() {
        return Some(match name {
            None => "A project needs a name.".into(),
            // The engine's projects are folders.
            Some(_) => "Pick a folder for it.".into(),
        });
    }
    let path = match typed.find().await {
        // Asked for twice.
        Ok((_, Some((known, _)))) if known == id => return None,
        Ok((_, Some((_, name)))) => {
            return Some(format!("That folder is a project already: {name}."));
        }
        Ok((path, None)) => path,
        Err(problem) => return Some(problem),
    };
    let made = engine.new_project(id, path, name).await;
    made.err().map(|error| why(&error, CANT_DO))
}

pub(crate) async fn make_folder(path: String, home: PathBuf, is_phone: bool) -> Problem {
    if is_phone {
        return Some(ONLY_ON_THE_HOST.into());
    }
    off_thread(move || folders::make(&path, &home))
        .await
        .unwrap_or_else(|| Some(CANT_DO.into()))
}

/// A folder on a disk that isn't there any more may never answer.
pub(crate) async fn look(
    path: Option<String>,
    home: PathBuf,
    recent: Vec<PathBuf>,
    is_phone: bool,
) -> Folders {
    let place = path
        .as_deref()
        .map_or_else(|| home.clone(), |path| folders::whole(path, &home));
    // Each by itself: one that doesn't answer keeps nobody from the others.
    let used = recent.iter().take(MAX_USED).cloned().map(|path| {
        let home = home.clone();
        let one = off_thread(move || folders::used(&path, &home));
        async { tokio::time::timeout(USED_TIME, one).await.ok()?? }
    });
    let used = path.is_none().then(|| futures::future::join_all(used));
    let used = futures::future::OptionFuture::from(used);
    let name = folders::short(&place, &home);
    let look = {
        let (path, home) = (path.clone(), home.clone());
        off_thread(move || folders::look(path.as_deref(), &home, &recent, is_phone))
    };
    let (look, used) = futures::join!(tokio::time::timeout(LOOK_TIME, look), used);
    let mut look = match look {
        Ok(Some(folders)) => folders,
        _ => Folders {
            path: Some(place.to_string_lossy().into_owned()),
            problem: Some(format!("{name} doesn\u{2019}t answer.")),
            ..Folders::default()
        },
    };
    look.recent = used.map(|used| {
        let there = used.into_iter().flatten();
        there.take(folders::MAX_RECENT).collect()
    });
    look
}

pub(crate) async fn take_part(
    files: Arc<Mutex<Files>>,
    device: String,
    part: FilePart,
    now: Now,
) -> FileState {
    let took = off_thread(move || files::take(&files, &device, &part, now));
    took.await.unwrap_or(FileState {
        have: 0,
        problem: None,
    })
}

/// The models and modes of an agent.
pub(crate) async fn offers(
    engine: &dyn Engine,
    harness: HarnessId,
) -> (Vec<ModelInfo>, Vec<ModeInfo>) {
    let refresh = false;
    match engine.ask(Request::ListModels { harness, refresh }).await {
        Ok(Response::Models { models, modes }) => (models, modes),
        _ => Default::default(),
    }
}

/// `None`: it broke.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}
