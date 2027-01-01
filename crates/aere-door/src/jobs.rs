// Changed for Aere Agents.
//! What a device asked for, told to the engine step by step. Each answers `None` when it is done, or why it wasn't, in words for the
//! person who is somewhere else.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use aere_secure::Now;
use aere_wire::{
    Card, CardKind, FilePart, FileState, Folders, Id, Question, SKIP, START_ALL, UNDO,
};
use loft_protocol::{
    CardPress, ErrorBody, ErrorCode, HarnessId, HarnessStatus, ItemBody, ItemId, MessageFrom,
    ModeInfo, ModelInfo, NewIcon, Pay, PermissionMode, ProjectId, QueuedMessage, Request,
    RequestId, RequestStatus, Response, Snapshot, Stamp, Thread, ThreadId, ThreadStatus, Topic,
    TurnStatus, folder_name,
};

use crate::agents::{self, Agent, MODE, MODEL, OWN, Picker, THINKING};
use crate::asks::NOT_WAITING;
use crate::chat::{self, engine_id};
use crate::engine::{Engine, Made, NewChat, NewProject};
use crate::files::{self, Files, NOT_THERE};
use crate::folders;
use crate::text::{agent_name, one_line};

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
/// For an agent's program to say its version, or how it is signed in. One that doesn't isn't ready.
pub(crate) const PROBE_TIME: Duration = Duration::from_secs(30);
const LOOK_TIME: Duration = Duration::from_secs(6);
const USED_TIME: Duration = Duration::from_secs(1);
/// Of the folders used last, those that are looked at. Some may be gone.
const MAX_USED: usize = 2 * folders::MAX_RECENT;

/// Its words may be the engine's own, for a person who sits there: only those about the agent help one who doesn't.
pub(crate) fn why(error: &ErrorBody, otherwise: &str) -> String {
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

/// `None` as an answer, whatever became of it: a turn that ended meanwhile needn't be stopped, and what works on without
/// one isn't.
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

/// `answers`: the question that was shown there as it was sent.
pub(crate) async fn send(
    engine: Arc<dyn Engine>,
    thread: Thread,
    message: Message,
    answers: Option<RequestId>,
) -> Problem {
    send_or_leave(engine, thread, message, answers, false).await
}

/// `or_not_at_all`: a message that can't go now isn't left in line there either.
async fn send_or_leave(
    engine: Arc<dyn Engine>,
    thread: Thread,
    message: Message,
    answers: Option<RequestId>,
    or_not_at_all: bool,
) -> Problem {
    let attachments = message
        .received()
        .attachments(&message.device, &message.files);
    let Some(attachments) = attachments else {
        return Some(NOT_THERE.into());
    };
    let thread_id = thread.id.clone();
    let was_away = thread.status == ThreadStatus::Archived;
    if was_away {
        let thread_id = thread_id.clone();
        if let Err(error) = engine.ask(Request::UnarchiveThread { thread_id }).await {
            return Some(why(&error, CANT_TAKE));
        }
    }
    let request = Request::Enqueue {
        thread_id: thread_id.clone(),
        text: message.text.clone(),
        attachments,
        answers,
        reply: None,
    };
    let not_taken = match engine.ask(request).await {
        Err(error) => Some(error),
        // It waits behind others.
        Ok(Response::Ok) => match go_on(&*engine, thread_id.clone()).await {
            Err(stuck) if or_not_at_all && stuck.text == message.text => {
                let (thread_id, id) = (thread_id.clone(), stuck.id);
                let out = engine.ask(Request::Dequeue { thread_id, id }).await;
                // (Else it went meanwhile.)
                out.is_ok().then_some(stuck.error)
            }
            _ => None,
        },
        Ok(_) => None,
    };
    if let Some(error) = not_taken {
        if was_away {
            let force = false;
            let away = Request::ArchiveThread { thread_id, force };
            engine.ask(away).await.ok();
        }
        return Some(why(&error, CANT_TAKE));
    }
    message.received().are_done(&message.device, &message.files);
    None
}

/// As with every chat that a phone begins: what makes one ask first that never does.
fn ask_first(engine: &dyn Engine, thread: &Thread) -> Option<Request> {
    // Its mode is the usual one, or was picked here already. As it is by itself, the agent may never ask.
    let is_usual = || engine.usual(&thread.harness).mode.is_none();
    let never_asks = match thread.permission_mode {
        None => !is_usual(),
        Some(mode) => mode == PermissionMode::FullAccess || thread.mode_unsure && !thread.mode_open,
    };
    let first = agents::level_value(PermissionMode::AskAll);
    agents::set(thread, MODE, &first).filter(|_| never_asks)
}

/// The agent that goes on with a chat, as the person picked it.
pub(crate) struct Next {
    pub agent: HarnessId,
    /// As far as it is known.
    pub offers: Offers,
    pub picks: BTreeMap<String, String>,
    pub picker: Picker,
    /// For a coordinator: the model that its project has for that agent until now.
    pub had: Option<String>,
}

/// What was picked of it. A model or an amount of thinking by its value, a mode as well.
struct Picked {
    model: Option<String>,
    effort: Option<String>,
    mode: Option<String>,
}

impl Next {
    /// `Err`: one of the picks isn't there, or takes a person who was warned.
    async fn picked(&self, engine: &dyn Engine) -> Result<Picked, String> {
        let (offered, _) = offered(engine, &self.agent, &self.offers, &self.picks).await;
        if let Some(problem) = agents::problem(&self.picks, &offered, &self.agent, self.picker) {
            return Err(problem);
        }
        // One of those that are gone answers differently only for a mode.
        let picked = |id: &str| {
            let option = offered.iter().find(|option| option.id == id)?;
            let value = self.picks.get(id)?;
            let is_there = option.choices.iter().any(|choice| choice.value == *value);
            is_there.then(|| value.clone())
        };
        let named = |id| picked(id).filter(|value| value != agents::USUAL);
        Ok(Picked {
            model: named(MODEL),
            effort: named(THINKING),
            mode: picked(MODE),
        })
    }
}

/// What a new chat with `agent` can be, as [`Agent::options`], and its usual mode. What isn't known of `offers` and was picked is asked for.
async fn offered(
    engine: &dyn Engine,
    kind: &HarnessId,
    known: &Offers,
    picks: &BTreeMap<String, String>,
) -> (Vec<aere_wire::PickOption>, Option<PermissionMode>) {
    let mut agent = Agent {
        models: known.models.clone(),
        modes: known.modes.clone(),
        ..Agent::default()
    };
    let is_unknown = |(option, value): (&String, &String)| match option.as_str() {
        MODE => agent.modes.is_empty() && value != OWN,
        _ => agent.models.is_empty(),
    };
    if picks.iter().any(is_unknown) {
        let offers = offers(engine, kind.clone()).await;
        (agent.models, agent.modes) = (offers.models, offers.modes);
    }
    let usual = engine.usual(kind);
    (agent.options(kind, None, &usual), usual.mode)
}

/// Why another agent can't go on with a chat now.
struct Busy {
    why: String,
    /// `None`: it is gone.
    thread: Option<Box<Thread>>,
}

/// Only one at rest, where nothing of the person's waits. (What agents wrote there goes to whichever agent goes on.)
async fn at_rest(engine: &dyn Engine, chat: &ThreadId) -> Result<Thread, Busy> {
    let looked = engine.look(Topic::Thread(chat.clone())).await;
    let Ok(Snapshot::Thread {
        thread,
        turns,
        requests,
        queue,
        ..
    }) = looked
    else {
        let why = GONE.into();
        return Err(Busy { why, thread: None });
    };
    let is_idle = matches!(
        thread.status,
        ThreadStatus::Idle | ThreadStatus::Error | ThreadStatus::Archived
    );
    let is_busy = turns.iter().any(|turn| turn.status == TurnStatus::Running);
    let is_asked = requests.iter().any(|one| one.status == RequestStatus::Open);
    if !is_idle || is_busy || is_asked || thread.is_waiting() {
        let name = agent_name(thread.harness.as_str());
        let why = format!(
            "{name} is still at work in that chat. Stop it first, or wait until it is done."
        );
        let thread = Some(Box::new(thread));
        return Err(Busy { why, thread });
    }
    if queue.iter().any(|one| one.is_persons()) {
        let (why, thread) = (MESSAGE_WAITS.into(), Some(Box::new(thread)));
        return Err(Busy { why, thread });
    }
    // (It would be lost: only the agent that asked can hear it, once somebody writes to it.)
    if (queue.iter()).any(|one| one.from == Some(MessageFrom::Allowed)) {
        let name = agent_name(thread.harness.as_str());
        let why =
            format!("{name} hasn\u{2019}t heard yet what you allowed there. Write to it first.");
        let thread = Some(Box::new(thread));
        return Err(Busy { why, thread });
    }
    Ok(thread)
}

/// Another agent does the work in a project's chat from `message` on. The chat stays the same one, and the agent that was there comes back if
/// the message can't be sent.
pub(crate) async fn hand_on(
    engine: Arc<dyn Engine>,
    chat: ThreadId,
    next: Next,
    message: Message,
) -> Problem {
    if !message.has_all() {
        return Some(NOT_THERE.into());
    }
    let picked = match next.picked(&*engine).await {
        Ok(picked) => picked,
        Err(problem) => return Some(problem),
    };
    let before = match at_rest(&*engine, &chat).await {
        Ok(thread) => thread,
        // It has the chat already, picked there meanwhile or with the message before this one, and may be at work.
        Err(Busy {
            thread: Some(thread),
            ..
        }) if thread.harness == next.agent => *thread,
        Err(busy) => return Some(busy.why),
    };
    let set = |harness: HarnessId, model, effort| Request::SetThreadHarness {
        thread_id: chat.clone(),
        harness,
        model,
        effort,
    };
    let is_other = before.harness != next.agent;
    let mut thread = before.clone();
    let mut requests = Vec::new();
    if !is_other {
        // (Of one that isn't there any more nothing is told.)
        let is_new = |id: &str, new: &Option<String>, now: &Option<String>| {
            let is_usual = next.picks.get(id).is_some_and(|it| it == agents::USUAL);
            (new.is_some() || is_usual) && new != now
        };
        // The model first: the thinking is the model's own.
        for (id, new, now) in [
            (MODEL, &picked.model, &before.model),
            (THINKING, &picked.effort, &before.effort),
        ] {
            if is_new(id, new, now) {
                let value = new.as_deref().unwrap_or(agents::USUAL);
                requests.extend(agents::set(&before, id, value));
            }
        }
    } else {
        let to = set(next.agent.clone(), picked.model, picked.effort);
        thread = match engine.ask(to).await {
            Ok(Response::Thread { thread }) => thread,
            Ok(_) => return Some(CANT_DO.into()),
            Err(error) => return Some(why(&error, CANT_DO)),
        };
    }
    let mode = match &picked.mode {
        Some(mode) => agents::set(&thread, MODE, mode),
        // It is as a chat that is begun with it.
        None if is_other && next.picker.is_phone => ask_first(&*engine, &thread),
        None => None,
    };
    requests.extend(mode);
    let mut problem = ask_all(&*engine, requests).await;
    if problem.is_none() {
        problem = send_or_leave(engine.clone(), thread, message, None, is_other).await;
    }
    if problem.is_some() && is_other {
        // (The engine writes down if that fails too.)
        engine.goes_back(before, next.had).await.ok();
    }
    problem
}

/// One after the other, until one isn't taken.
async fn ask_all(engine: &dyn Engine, requests: Vec<Request>) -> Problem {
    for request in requests {
        if let Err(error) = engine.ask(request).await {
            return Some(why(&error, CANT_DO));
        }
    }
    None
}

/// To the project's own chat, which is made if there is none yet.
pub(crate) async fn send_to_coordinator(
    engine: Arc<dyn Engine>,
    project_id: ProjectId,
    harness: HarnessId,
    is_phone: bool,
    message: Message,
    answers: Option<RequestId>,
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
    if is_phone
        && !thread.is_started()
        && let Some(request) = ask_first(&*engine, &thread)
        && let Err(error) = engine.ask(request).await
    {
        return Some(why(&error, CANT_START));
    }
    send(engine, thread, message, answers).await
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

/// The person's yes to what an agent wants to change about its project.
pub(crate) async fn approve(engine: Arc<dyn Engine>, yes: Request) -> Problem {
    let error = engine.ask(yes).await.err()?;
    Some(match error.code {
        ErrorCode::NotFound => NOT_WAITING.into(),
        _ => why(&error, CANT_DO),
    })
}

/// What an agent changed about a project is undone, or put back. What is still to be done then is said too (its key is gone).
pub(crate) async fn set_undone(
    engine: Arc<dyn Engine>,
    project_id: ProjectId,
    change: Id,
    is_undone: bool,
) -> Problem {
    let request = Request::SetChangeUndone {
        project_id,
        id: engine_id(change),
        is_undone,
    };
    match engine.ask(request).await {
        Ok(Response::ChangeSet { left }) => left.map(|left| one_line(&left, 300)),
        Ok(_) => None,
        Err(error) => Some(why(&error, CANT_DO)),
    }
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
        CardKind::Plan { .. } => {
            let step = match action.as_deref() {
                Some(START_ALL) => Some(None),
                action => {
                    let at = action.and_then(|action| action.strip_prefix("start."));
                    at.and_then(|at| at.parse().ok()).map(Some)
                }
            };
            let Some(step) = step.filter(|_| chat.is_coordinator()) else {
                return Some(CANT_DO.into());
            };
            let request = Request::StartPlanned {
                project_id: chat.project_id,
                card: ItemId(engine_id(id)),
                step,
            };
            let error = engine.ask(request).await.err()?;
            return Some(match error.code {
                // The project has enough threads.
                ErrorCode::Unsupported => one_line(&error.message, 300),
                _ => why(&error, CANT_DO),
            });
        }
        CardKind::ProjectChange {
            project,
            record: Some(record),
            ..
        } if action.as_deref() == Some(UNDO) => {
            if engine_id(project) != chat.project_id.0 {
                return Some(GONE.into());
            }
            return set_undone(engine, chat.project_id, record, true).await;
        }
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
/// agent wrote never goes this way: sent like that it would have the person's word. `Err`: the first of them can't go.
async fn go_on(engine: &dyn Engine, thread_id: ThreadId) -> Result<(), Stuck> {
    let Ok(Snapshot::Thread { turns, queue, .. }) =
        engine.look(Topic::Thread(thread_id.clone())).await
    else {
        return Ok(());
    };
    let is_busy = turns.iter().any(|turn| turn.status == TurnStatus::Running);
    let first = queue.into_iter().find(|one| one.is_persons());
    if let Some(QueuedMessage { id, text, .. }) = first.filter(|_| !is_busy) {
        let sent = engine.ask(Request::SendQueued { thread_id, id }).await;
        sent.map_err(|error| Stuck { id, text, error })?;
    }
    Ok(())
}

/// A message that stays in line, and why.
struct Stuck {
    id: u64,
    text: String,
    error: ErrorBody,
}

pub(crate) struct Start {
    pub id: ThreadId,
    pub place: Place,
    pub agent: HarnessId,
    /// The chat outside projects whose work it goes on with, in that one's folder.
    pub goes_on_from: Option<ThreadId>,
    /// As far as they are known. Empty: the agent is asked.
    pub offers: Offers,
    pub picks: BTreeMap<String, String>,
    pub own_copy: Option<bool>,
    pub picker: Picker,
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
    pub async fn find(self) -> Result<(String, Option<(ProjectId, String)>), String> {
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
    let (offered, usual) = offered(&*engine, &start.agent, &start.offers, &start.picks).await;
    if let Some(problem) = agents::problem(&start.picks, &offered, &start.agent, start.picker) {
        return Some(problem);
    }
    let (project, folder) = match start.place {
        Place::Nowhere => (None, None),
        Place::Project(id) => (Some(id), None),
        Place::Folder(typed) => match typed.find().await {
            Err(problem) => return Some(problem),
            // (A project has it too: this chat is outside all of them anyway.)
            Ok((path, _)) => (None, Some(path)),
        },
    };
    let set_up = SetUp {
        offered,
        usual,
        picks: start.picks,
        is_phone: start.picker.is_phone,
        // (Outside projects that is settled once it is made.)
        own_copy: start.own_copy.filter(|_| project.is_some()),
        agent: start.agent.clone(),
        goes_on: start.goes_on_from.is_some(),
    };
    let new = NewChat {
        id: start.id,
        project,
        agent: start.agent,
        folder,
        is_own_copy: start.own_copy.unwrap_or(true),
    };
    let before = start.goes_on_from;
    let made = match &before {
        None => engine.new_chat(new).await,
        Some(before) => {
            // Made already, whatever has become of the one before since.
            if let Ok(Snapshot::Thread { thread, .. }) =
                engine.look(Topic::Thread(new.id.clone())).await
            {
                return begun(engine, thread, start.message, set_up, Some(before)).await;
            }
            match at_rest(&*engine, before).await {
                Ok(thread) if thread.status == ThreadStatus::Archived => {
                    return Some(GONE.into());
                }
                Ok(_) => engine.goes_on(new.id, before.clone(), new.agent).await,
                Err(busy) => return Some(busy.why),
            }
        }
    };
    let thread = match made {
        Ok(Made::New(thread)) => thread,
        Ok(Made::There(thread)) => {
            return begun(engine, thread, start.message, set_up, before.as_ref()).await;
        }
        Err(error) => return Some(why(&error, CANT_START)),
    };
    let requests = set_up.requests(&*engine, &thread);
    let mut problem = ask_all(&*engine, requests).await;
    let id = thread.id.clone();
    if problem.is_none() {
        problem = send(engine.clone(), thread, start.message, None).await;
    }
    if problem.is_some() {
        // Without its first message, or set up otherwise than the person meant, it is nothing. The device can ask again.
        engine
            .ask(Request::DeleteThread { thread_id: id })
            .await
            .ok();
    } else if let Some(before) = &before {
        went_on(&*engine, before, id).await;
    }
    problem
}

/// The work of `before` goes on in `id`. (Left open it is only in the way, unless somebody wrote there meanwhile.)
async fn went_on(engine: &dyn Engine, before: &ThreadId, id: ThreadId) {
    if at_rest(engine, before).await.is_ok() {
        // (The engine writes down if that fails.)
        engine.went_on(before.clone(), id).await.ok();
    }
}

/// How a chat is to be before its first message.
struct SetUp {
    offered: Vec<aere_wire::PickOption>,
    usual: Option<PermissionMode>,
    picks: BTreeMap<String, String>,
    is_phone: bool,
    own_copy: Option<bool>,
    /// The one whose models and modes those are.
    agent: HarnessId,
    /// With the work of another chat.
    goes_on: bool,
}

impl SetUp {
    fn requests(&self, engine: &dyn Engine, thread: &Thread) -> Vec<Request> {
        let mut requests = Vec::new();
        if let Some(worktree) = self.own_copy {
            requests.push(Request::SetThreadWorkspace {
                thread_id: thread.id.clone(),
                worktree,
                base: None,
            });
        }
        // The model first: the thinking is the model's own.
        for option in &self.offered {
            let picked = self.picks.get(&option.id).filter(|value| {
                let mut choices = option.choices.iter();
                // A new chat is as the agent is by itself without being told. (One that goes on has the mode of the one before.)
                let is_so = !self.goes_on && **value == OWN && option.value == OWN;
                !is_so && choices.any(|choice| choice.value == **value)
            });
            requests.extend(picked.and_then(|value| agents::set(thread, &option.id, value)));
        }
        if self.is_phone && !self.picks.contains_key(MODE) {
            if self.goes_on {
                requests.extend(ask_first(engine, thread));
            } else if self.usual == Some(PermissionMode::FullAccess) {
                let first = agents::level_value(PermissionMode::AskAll);
                requests.extend(agents::set(thread, MODE, &first));
            }
        }
        requests
    }
}

/// The device asks for a chat that is there: it didn't hear the answer, or the person wrote more meanwhile.
async fn begun(
    engine: Arc<dyn Engine>,
    thread: Thread,
    message: Message,
    set_up: SetUp,
    before: Option<&ThreadId>,
) -> Problem {
    let looked = engine.look(Topic::Thread(thread.id.clone())).await;
    let Ok(Snapshot::Thread { items, queue, .. }) = looked else {
        // It may have been said.
        return Some(CANT_TAKE.into());
    };
    let mut said = items.iter().filter_map(|item| match &item.body {
        ItemBody::UserMessage { text, .. } => Some(text),
        _ => None,
    });
    let is_bare = said.clone().next().is_none() && queue.is_empty() && !thread.is_started();
    let is_said =
        said.any(|text| *text == message.text) || queue.iter().any(|one| one.text == message.text);
    let id = thread.id.clone();
    // This engine stopped before it was set up as it was meant to be.
    if is_bare && !is_said {
        let requests = if thread.harness == set_up.agent {
            set_up.requests(&*engine, &thread)
        } else {
            // Another one was picked there meanwhile.
            let first = ask_first(&*engine, &thread);
            first.filter(|_| set_up.is_phone).into_iter().collect()
        };
        let problem = ask_all(&*engine, requests).await;
        if problem.is_some() {
            return problem;
        }
    }
    if !is_said {
        let problem = send(engine.clone(), thread, message, None).await;
        if problem.is_some() {
            return problem;
        }
    }
    // (Or before it had put away the other one.)
    if let Some(before) = before {
        went_on(&*engine, before, id).await;
    }
    None
}

/// As it travels: the name of a stamp, or "picture", a line end and the picture. One that isn't known is as if none was picked.
fn new_icon(icon: &str) -> Option<NewIcon> {
    match icon.split_once('\n') {
        Some(("picture", data)) => Some(NewIcon::Picture {
            data: data.to_owned(),
        }),
        _ => Some(NewIcon::Stamp {
            stamp: Stamp::named(icon)?,
        }),
    }
}

pub(crate) async fn add_project(
    engine: Arc<dyn Engine>,
    id: ProjectId,
    typed: Typed,
    name: Option<String>,
    icon: Option<String>,
) -> Problem {
    let name = name
        .map(|name| one_line(&name, 80))
        .filter(|name| !name.is_empty());
    let folder = if typed.path.trim().is_empty() {
        None
    } else {
        match typed.find().await {
            // Asked for twice.
            Ok((_, Some((known, _)))) if known == id => return None,
            Ok((_, Some((_, name)))) => {
                return Some(format!("That folder is a project already: {name}."));
            }
            Ok((path, None)) => Some(path),
            Err(problem) => return Some(problem),
        }
    };
    let name = name.or_else(|| folder.as_deref().map(|it| folder_name(it).to_owned()));
    let Some(name) = name else {
        return Some("A project needs a name.".into());
    };
    let new = NewProject {
        id,
        name,
        folder,
        icon: icon.as_deref().and_then(new_icon),
    };
    let made = engine.new_project(new).await;
    made.err().map(|error| why(&error, CANT_DO))
}

pub(crate) async fn make_folder(path: String, home: PathBuf, is_phone: bool) -> Problem {
    off_thread(move || folders::make(&path, &home, is_phone))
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
#[derive(Clone, Default)]
pub(crate) struct Offers {
    pub models: Vec<ModelInfo>,
    pub modes: Vec<ModeInfo>,
    /// Chats that something else pays for than those models say.
    pub chats: BTreeMap<ThreadId, Option<Pay>>,
}

/// `None`: its program didn't say.
pub(crate) async fn status(engine: &dyn Engine, harness: HarnessId) -> Option<HarnessStatus> {
    let asked = engine.ask(Request::ProbeHarness { harness });
    match tokio::time::timeout(PROBE_TIME, asked).await {
        Ok(Ok(Response::HarnessStatus { status })) => Some(status),
        _ => None,
    }
}

pub(crate) async fn offers(engine: &dyn Engine, harness: HarnessId) -> Offers {
    let refresh = false;
    match engine.ask(Request::ListModels { harness, refresh }).await {
        Ok(Response::Models {
            models,
            modes,
            chats,
        }) => Offers {
            models,
            modes,
            chats,
        },
        _ => Default::default(),
    }
}

/// `None`: it broke.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}
