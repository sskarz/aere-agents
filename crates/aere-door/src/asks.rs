//! What agents ask the person, and what a device answers.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use aere_secure::Now;
use aere_wire::{
    Ask, AskOption, AskedChange, AskedInstructions, AskedModel, AskedSkill, AskedTool, Choice,
    FileChange, ONLY_ON_THE_HOST, OwnKey, Question, SKIP, Tool, phone_may_answer,
};
use loft_protocol::project_change::Role;
use loft_protocol::{
    DecisionKind, HarnessId, ItemId, ProjectChange, QuestionAnswer, Request, RequestId,
    RequestKind, RequestReply, RequestStatus, RuntimeRequest, SecretPrompt, SecretString,
    SecretTarget, ThreadId,
};
use serde_json::Value;

use crate::text::{counted, is_hidden, one_line, visible};

pub(crate) const NOT_WAITING: &str = "That question was already answered, or the agent moved on.";
/// It takes so long to read a question.
pub(crate) const READ_TIME: Duration = Duration::from_secs(2);
const MAX_TITLE: usize = 1_000;
/// Of a path that something secret goes into. (The app shows 1,200 characters of a question.)
const MAX_PATH: usize = 1_000;
const SHELLS: [&str; 3] = ["Bash", "Shell", "PowerShell"];
/// How the engine ends a text it shows only the start of.
const MORE: &str = " more characters)";
const NOT_ALL_SEEN: &str =
    "Not all of it can be shown here. It can be allowed on the computer it runs on.";
const NOT_THAT_WAY: &str = "The app on this device can't show all of that change yet. Update it, or answer on the computer it runs on.";
const TOO_LONG: &str = "That answer is too long.";

/// The questions that are open now, the oldest first in each chat.
#[derive(Default)]
pub(crate) struct Asks(HashMap<ThreadId, Vec<Waiting>>);

pub(crate) struct Waiting {
    request: RuntimeRequest,
    /// Several questions asked together are shown one after the other. The agent gets all answers at once, after the last.
    questions: Vec<loft_protocol::Question>,
    /// By question. `None`: not asked yet. An empty one was skipped.
    answers: Vec<Option<Vec<String>>>,
    at: usize,
    /// When this question took the place of the one before or after it.
    turned: Option<Instant>,
}

impl Asks {
    pub fn of(&self, thread: &ThreadId) -> &[Waiting] {
        self.0.get(thread).map_or(&[], Vec::as_slice)
    }

    /// Returns whether something a device sees is different.
    pub fn put(&mut self, request: &RuntimeRequest) -> bool {
        let waiting = self.0.entry(request.thread_id.clone()).or_default();
        let place = waiting.iter().position(|one| one.request.id == request.id);
        let changed = match (place, request.status) {
            (Some(place), RequestStatus::Open) => {
                let changed = waiting[place].request != *request;
                if changed {
                    waiting[place] = Waiting::new(request.clone());
                }
                changed
            }
            (None, RequestStatus::Open) => {
                // What the agent waits for is shown before what its reviewer held back.
                let first_held = waiting.iter().position(Waiting::is_held);
                let place = first_held.filter(|_| !request.is_held());
                let place = place.unwrap_or(waiting.len());
                waiting.insert(place, Waiting::new(request.clone()));
                true
            }
            (Some(place), _) => {
                waiting.remove(place);
                true
            }
            (None, _) => false,
        };
        if waiting.is_empty() {
            self.0.remove(&request.thread_id);
        }
        changed
    }

    /// All that is open in one chat, as a snapshot says. Answers given to some of several questions stay.
    pub fn set(&mut self, thread: &ThreadId, open: &[RuntimeRequest]) {
        if let Some(waiting) = self.0.get_mut(thread) {
            waiting.retain(|one| open.iter().any(|new| new.id == one.request.id));
        }
        for request in open {
            self.put(request);
        }
        if self.of(thread).is_empty() {
            self.0.remove(thread);
        }
    }

    pub fn remove(&mut self, thread: &ThreadId) {
        self.0.remove(thread);
    }

    /// The same for all chats at once.
    pub fn load(&mut self, mut open: Vec<RuntimeRequest>) {
        open.sort_by_key(|request| request.opened_at_ms);
        for waiting in self.0.values_mut() {
            waiting.retain(|one| open.iter().any(|new| new.id == one.request.id));
        }
        for request in &open {
            self.put(request);
        }
        self.0.retain(|_, waiting| !waiting.is_empty());
    }

    /// What the engine has to be told. `Ok(None)`: the next question is shown first. `item`: as for [`Waiting::ask`].
    pub fn answer(
        &mut self,
        thread: &ThreadId,
        ask: &str,
        answer: Answer<'_>,
        is_phone: bool,
        item: Option<Tool>,
        now: Instant,
    ) -> Result<Option<Request>, String> {
        let waiting = self.first(thread, ask)?;
        waiting.turns(now, |it| it.answer(answer, is_phone, item))
    }

    /// The person's yes to a change that the agent asked for, with the keys they typed for it. `Err`: why not, for them.
    pub fn approve(
        &mut self,
        thread: &ThreadId,
        ask: &str,
        keys: BTreeMap<String, OwnKey>,
    ) -> Result<Request, String> {
        self.first(thread, ask)?.approve(keys)
    }

    /// Back to the question before, or on past one that was answered already.
    pub fn go(
        &mut self,
        thread: &ThreadId,
        ask: &str,
        back: bool,
        now: Instant,
    ) -> Result<Option<Request>, String> {
        let waiting = self.first(thread, ask)?;
        waiting.turns(now, |it| {
            if back {
                it.at = it.at.saturating_sub(1);
                return Ok(None);
            }
            if it.answers.get(it.at).is_none_or(Option::is_none) {
                return Ok(None);
            }
            Ok(it.next())
        })
    }

    /// Only the one on screen can be answered.
    fn first(&mut self, thread: &ThreadId, ask: &str) -> Result<&mut Waiting, String> {
        self.0
            .get_mut(thread)
            .and_then(|waiting| waiting.first_mut())
            .filter(|waiting| waiting.id() == ask)
            .ok_or_else(|| NOT_WAITING.to_owned())
    }
}

/// Where a message goes that answers something.
pub(crate) enum Answered {
    /// One question: the engine takes the message for the answer, if that still waits.
    Request(RequestId),
    /// The question that is shown of several. The agent gets nothing before the last, and what was said is gone with the form.
    Form((ThreadId, String)),
}

pub(crate) enum Answer<'a> {
    Option(&'a str),
    Words(&'a [String]),
}

impl Waiting {
    fn new(request: RuntimeRequest) -> Self {
        let questions = match request.kind {
            RequestKind::Question => request.questions(),
            _ => Vec::new(),
        };
        Self {
            answers: vec![None; questions.len()],
            questions,
            request,
            at: 0,
            turned: None,
        }
    }

    /// Another one for each question, so that a press on the last one never answers the next.
    pub fn id(&self) -> String {
        if self.questions.len() > 1 {
            format!("{}.{}", self.request.id, self.at)
        } else {
            self.request.id.to_string()
        }
    }

    /// Do `what`, and remember when it brought another question.
    fn turns<T>(&mut self, now: Instant, what: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.at;
        let done = what(self);
        if self.at != before {
            self.turned = Some(now);
        }
        done
    }

    /// What a message to `harness` is the answer to, when this is all that is asked there.
    pub fn for_a_message(&self, harness: &HarnessId, now: Now) -> Option<Answered> {
        if self.just_came(now) || !self.request.takes_a_message(harness) {
            return None;
        }
        Some(match self.questions.len() {
            1 => Answered::Request(self.request.id.clone()),
            _ => Answered::Form((self.request.thread_id.clone(), self.id())),
        })
    }

    pub fn is_question(&self) -> bool {
        self.request.kind == RequestKind::Question
    }

    pub fn is_held(&self) -> bool {
        self.request.is_held()
    }

    /// Nobody can have read it on a device yet: a message sent just before it came was about something else.
    fn just_came(&self, now: Now) -> bool {
        if let Some(turned) = self.turned {
            return now.steady.saturating_duration_since(turned) < READ_TIME;
        }
        let shown = now.unix.saturating_mul(1_000);
        let shown = shown.saturating_sub(self.request.opened_at_ms);
        u64::try_from(shown).map_or(true, |shown| Duration::from_millis(shown) < READ_TIME)
    }

    pub fn item(&self) -> Option<&ItemId> {
        self.request.item_id.as_ref()
    }

    /// What it asks, in a few words.
    pub fn words(&self) -> String {
        match self.questions.get(self.at) {
            Some(question) => one_line(&question.question, 160),
            None => one_line(&self.request.title, 160),
        }
    }

    fn options(&self) -> Vec<AskOption> {
        let option = |id: &str, name: &str, kind: &str| AskOption {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: kind.to_owned(),
        };
        if self.request.kind == RequestKind::Secret {
            return vec![option(SKIP, "Skip", "reject_once")];
        }
        if self.request.is_change() {
            let Some(change) = self.request.change() else {
                return vec![option(SKIP, "Skip", "reject_once")];
            };
            let yes = option("choice.0", change.yes(), "answer");
            return vec![yes, option(SKIP, change.no(), "reject_once")];
        }
        if let Some(question) = self.questions.get(self.at) {
            let choices = question.options.iter().take(aere_wire::MAX_CHOICES);
            return choices
                .enumerate()
                .map(|(n, one)| option(&format!("choice.{n}"), &visible(&one.label), "answer"))
                .chain([option(SKIP, "Skip", "reject_once")])
                .collect();
        }
        let is_plan = self.request.kind == RequestKind::Plan;
        // The engine takes a yes to that only on its own computer.
        let is_here_only = self.request.sets_up_a_browser();
        let is_yes = |it: &DecisionKind| described(*it).1.starts_with("allow");
        self.request
            .options
            .iter()
            .filter(|decision| !is_here_only || !is_yes(decision))
            .map(|decision| {
                let name = match decision {
                    DecisionKind::AllowOnce if is_plan => "Yes, and ask before each step",
                    DecisionKind::AllowSession if is_plan => "Yes, and accept edits",
                    DecisionKind::Deny if is_plan => "Keep planning",
                    // Some agents keep it for longer than the session.
                    DecisionKind::AllowSession if self.request.detail.get("always").is_some() => {
                        "Always allow"
                    }
                    other => other.label(),
                };
                let (id, kind) = described(*decision);
                option(id, name, kind)
            })
            .collect()
    }

    /// `item`: the step it is about, as the chat has it.
    pub fn ask(&self, item: Option<Tool>) -> Ask {
        let id = self.id();
        let mut ask = Ask {
            id: id.clone(),
            tool: Tool {
                id,
                title: one_line(&self.request.title, MAX_TITLE),
                kind: "other".into(),
                status: "pending".into(),
                ..Tool::default()
            },
            options: self.options(),
            question: None,
            form: None,
            holds_turn: self.request.holds_no_turn().then_some(false),
            is_held: self.request.is_held().then_some(true),
        };
        match self.request.kind {
            RequestKind::Question => self.put_question(&mut ask),
            RequestKind::Secret => self.put_secret(&mut ask),
            _ => self.put_approval(&mut ask, item),
        }
        ask
    }

    fn put_question(&self, ask: &mut Ask) {
        ask.tool.kind = "question".into();
        if let Some(change) = self.request.change() {
            let label = change.yes().to_owned();
            let choice = Choice {
                label,
                detail: None,
            };
            let mut question = Question::new(visible(&change.question()), vec![choice]);
            question.change = Some(Box::new(shown_change(change)));
            ask.tool.title.clone_from(&question.text);
            ask.question = Some(question);
            return;
        }
        let Some(one) = self.questions.get(self.at) else {
            // Nothing in it that could be shown: only the desktop knows what to do with it.
            ask.tool.is_cut = Some(true);
            return;
        };
        let choices = one.options.iter().map(|option| Choice {
            label: visible(&option.label),
            detail: said(&option.description),
        });
        let mut text = visible(&one.question);
        let more = one.options.len().saturating_sub(aere_wire::MAX_CHOICES);
        if more > 0 {
            text = format!(
                "{text}\n({} on the computer it runs on.)",
                counted(more, "more choice")
            );
        }
        let mut question = Question::new(text, choices.collect());
        question.header = said(&one.header);
        question.multi_select = one.multi_select;
        question.allows_other |= one.allow_other;
        question.is_secret = one.secret;
        question.position_index = self.at as i64;
        question.position_count = self.questions.len() as i64;
        if let Some(answer) = &self.answers[self.at] {
            question.answered_before = Some(true);
            if !question.hides_answer() && !answer.is_empty() {
                question.earlier_answer = Some(answer.clone());
            }
        }
        ask.tool.title.clone_from(&question.text);
        ask.tool.detail.clone_from(&question.header);
        ask.question = Some(question);
        if self.questions.len() > 1 {
            ask.form = Some(self.request.id.to_string());
        }
    }

    fn put_secret(&self, ask: &mut Ask) {
        ask.tool.kind = "question".into();
        let Some(prompt) = self.request.secret_prompt() else {
            ask.tool.is_cut = Some(true);
            return;
        };
        let label = one_line(&prompt.label, 200);
        // Where it ends up is for the person to know before they type it.
        let Some(place) = goes_into(&prompt) else {
            ask.tool.title = label;
            ask.tool.is_cut = Some(true);
            return;
        };
        // Always first and on a line of its own: what the agent says stands under it.
        let mut text = format!("{place}\n{label}");
        if !prompt.reason.is_empty() {
            text = format!("{text}\n{}", one_line(&prompt.reason, 1_000));
        }
        let mut question = Question::new(text.clone(), Vec::new());
        question.is_secret = true;
        question.is_stored = Some(true);
        ask.tool.title = text;
        ask.question = Some(question);
    }

    fn put_approval(&self, ask: &mut Ask, item: Option<Tool>) {
        let detail = &self.request.detail;
        let input = detail.get("input").filter(|input| !is_empty(input));
        let tool = &mut ask.tool;
        if let Some(item) = item {
            tool.kind = item.kind;
            tool.changes = item.changes.map(seen);
            let paths = item.paths.into_iter().flatten();
            tool.paths = Some(paths.map(|path| visible(&path)).collect())
                .filter(|all: &Vec<_>| !all.is_empty());
        }
        if let Some(command) = self.command() {
            tool.kind = "execute".into();
            // The command as it is, not a name somebody gave it.
            let lines = visible(command.trim_end());
            tool.title = one_line(&lines.replace('\n', " \u{23CE} "), MAX_TITLE);
        } else if self.request.kind == RequestKind::FileChangeApproval {
            tool.kind = "edit".into();
        }
        if let Some(plan) = self.request.plan() {
            tool.kind = "switch_mode".into();
            let plan = visible(plan);
            tool.plan = Some(plan.clone());
            // With what the agent sends beside it: that is asked for too.
            let mut whole = input
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            whole.insert("plan".to_owned(), plan.into());
            tool.detail = Some(visible(&Value::Object(whole).to_string()));
            // A device shows the plan. A yes to it mustn't be one to something else as well.
            let is_all = self.command().is_none()
                && tool.changes.as_ref().is_none_or(Vec::is_empty)
                && detail.get("diff").is_none_or(is_empty);
            tool.is_cut = (!is_all).then_some(true);
            return;
        }
        // Both, since nobody knows here which of them the agent goes by.
        let diff = detail.get("diff").and_then(Value::as_str);
        let mut changes = input.map(crate::steps::changes).unwrap_or_default();
        changes.extend(diff.map(|diff| crate::steps::patch(input, diff)));
        if !changes.is_empty() {
            tool.changes = Some(seen(changes));
        }
        tool.input = input.map(|input| visible(&input.to_string()));
        // A break in somebody else's words could pass for another line of these.
        let line = |text: &str| visible(text).replace('\n', " \u{23CE} ");
        // What a project's own files have an agent do: a line for each.
        let brought = detail.get("project_files").map(|brought| {
            let one = |one: &Value| {
                let (name, what) = (one.get(0)?.as_str()?, one.get(1)?.as_str()?);
                let is_all = one.get(2).and_then(Value::as_bool) == Some(true);
                Some((format!("{}: {}", line(name), line(what)), !is_all))
            };
            let all: Option<Vec<_>> = brought.as_array()?.iter().map(one).collect();
            all
        });
        let mut is_brought_cut = false;
        if let Some(all) = brought {
            is_brought_cut = all.as_ref().is_none_or(|all| all.iter().any(|it| it.1));
            let lines = all.into_iter().flatten().map(|it| it.0);
            tool.input = Some(lines.collect::<Vec<_>>().join("\n"));
        }
        // Nobody says yes to what they can't see all of.
        let is_title_cut = one_line(&self.request.title, usize::MAX) != tool.title;
        let shows_nothing = tool.kind == "edit" && tool.changes.is_none();
        let is_diff_cut = diff.is_some_and(|diff| diff.ends_with(MORE));
        // Beside the changes a device leaves out what of the input they should have said.
        let changes = tool.changes.as_deref().unwrap_or_default();
        let says_more = input.is_some_and(|input| says_more(input, changes));
        if tool.input.is_none() && (is_title_cut || shows_nothing)
            || is_diff_cut
            || is_brought_cut
            || says_more
        {
            tool.is_cut = Some(true);
        }
        let said = |key: &str| {
            let text = detail.get(key).and_then(Value::as_str);
            text.filter(|text| !text.trim().is_empty())
        };
        let mut why = Vec::new();
        // Which tool it is, where the title doesn't say. The agent may have a kinder name for it there.
        let named = tool.title.replace(" \u{B7} ", "__");
        let its = said("tool").filter(|it| !SHELLS.contains(it));
        let its = its.filter(|it| !named.contains(it.strip_prefix("mcp__").unwrap_or(it)));
        why.extend(its.map(|it| format!("Tool: {}", line(it))));
        for (key, before) in [
            ("name", "Its name for this: "),
            ("title", "It calls this: "),
            ("text", "It says: "),
            ("blocked_path", "Outside what it may use: "),
        ] {
            why.extend(said(key).map(|text| format!("{before}{}", line(text))));
        }
        why.extend(said("decision_reason").map(|text| match said("tool") {
            Some(_) => format!("Its reason: {}", line(text)),
            // The engine's own words.
            None => visible(text),
        }));
        let covers = said("covers").map(line);
        if self.request.options.contains(&DecisionKind::AllowSession) {
            // The agent's own words for such a yes don't say that it is for the whole tool.
            let whole = said("tool").and_then(aere_steps::many_actions);
            why.extend(whole.map(|all| format!("A yes that lasts covers {all}")));
            why.extend(covers.map(|text| format!("A yes that lasts covers {text}")));
        } else if self.request.is_held() {
            why.extend(covers.map(|text| format!("A yes covers {text}")));
        }
        if self.request.sets_up_a_browser() {
            why.push("You can allow it on the computer it runs on.".into());
        }
        tool.detail = (!why.is_empty()).then(|| why.join("\n"));
    }

    /// What is to run. A tool of an MCP server may have an input of that name for something else: it keeps its own title.
    fn command(&self) -> Option<&str> {
        let detail = &self.request.detail;
        let tool = detail.get("tool").and_then(Value::as_str);
        if tool.is_some_and(|tool| tool.starts_with("mcp__")) {
            return None;
        }
        detail.get("input")?.get("command")?.as_str()
    }

    fn approve(&self, keys: BTreeMap<String, OwnKey>) -> Result<Request, String> {
        let change = self.request.change().ok_or(NOT_WAITING)?;
        let mut shown = self.ask(None);
        shown.fit();
        if shown.tool.is_cut == Some(true) {
            return Err(NOT_ALL_SEEN.into());
        }
        if keys.keys().any(|name| !change.keys().contains(name)) {
            return Err(NOT_WAITING.into());
        }
        let is_there = |name: &&String| {
            let key = keys.get(name.as_str()).map(OwnKey::expose);
            key.is_some_and(|key| !key.trim().is_empty())
        };
        if let Some(missing) = change.keys().iter().find(|name| !is_there(name)) {
            return Err(format!("Paste the key for {}.", one_line(missing, 200)));
        }
        let keys = keys.iter();
        let keys = keys.map(|(name, key)| (name.clone(), SecretString::new(key.expose())));
        Ok(Request::AllowChange {
            thread_id: self.request.thread_id.clone(),
            request_id: self.request.id.clone(),
            keys: keys.collect(),
        })
    }

    fn answer(
        &mut self,
        answer: Answer<'_>,
        is_phone: bool,
        item: Option<Tool>,
    ) -> Result<Option<Request>, String> {
        if self.request.is_change() {
            // An app from before these cards shows a plain question, which doesn't say what the yes is to.
            return match answer {
                Answer::Option(SKIP) => Ok(Some(self.respond(DecisionKind::Deny, None))),
                _ => Err(NOT_THAT_WAY.into()),
            };
        }
        let is_question = match self.request.kind {
            RequestKind::Question => !self.questions.is_empty(),
            RequestKind::Secret => true,
            _ => false,
        };
        let words: Vec<String> = match answer {
            Answer::Option(id) => {
                let options = self.options();
                let Some(at) = options.iter().position(|option| option.id == id) else {
                    return Err(NOT_WAITING.into());
                };
                if !is_question {
                    if is_phone && !phone_may_answer(&options[at].kind) {
                        return Err(ONLY_ON_THE_HOST.into());
                    }
                    // The app has no button for it either.
                    let allows = options[at].kind.starts_with("allow");
                    if is_phone && allows {
                        let mut shown = self.ask(item);
                        shown.fit();
                        if shown.tool.is_cut == Some(true) {
                            return Err(NOT_ALL_SEEN.into());
                        }
                    }
                    let mut all = self.request.options.iter();
                    let decision = all.find(|it| described(**it).0 == id);
                    let decision = *decision.ok_or(NOT_WAITING)?;
                    return Ok(Some(self.respond(decision, None)));
                }
                let picked = self.questions.get(self.at).filter(|_| id != SKIP);
                let picked = picked.and_then(|question| question.options.get(at));
                picked.map(|one| one.label.clone()).into_iter().collect()
            }
            Answer::Words(words) if is_question && !words.is_empty() => {
                words.iter().map(|word| self.as_offered(word)).collect()
            }
            Answer::Words(_) => return Err(NOT_WAITING.into()),
        };
        if self.request.kind == RequestKind::Secret {
            let prompt = self.request.secret_prompt();
            if !words.is_empty() && prompt.as_ref().and_then(goes_into).is_none() {
                return Err(NOT_ALL_SEEN.into());
            }
            return Ok(Some(Request::SubmitSecret {
                thread_id: self.request.thread_id.clone(),
                request_id: self.request.id.clone(),
                value: words.into_iter().next().map(SecretString::new),
            }));
        }
        if words.iter().map(String::len).sum::<usize>() > 4 * aere_wire::MAX_MESSAGE_CHARACTERS {
            return Err(TOO_LONG.into());
        }
        self.answers[self.at] = Some(words);
        Ok(self.next())
    }

    /// Several choices come back as the words that were shown. The agent hears its own.
    fn as_offered(&self, word: &str) -> String {
        let question = self.questions.get(self.at);
        let mut options = question.into_iter().flat_map(|one| &one.options);
        let offered = options.find(|one| visible(&one.label) == word);
        offered.map_or_else(|| word.to_owned(), |one| one.label.clone())
    }

    fn next(&mut self) -> Option<Request> {
        if self.at + 1 < self.questions.len() {
            self.at += 1;
            return None;
        }
        let answers: Vec<_> = self
            .questions
            .iter()
            .zip(&self.answers)
            .filter_map(|(question, answer)| {
                let answers = answer.clone().filter(|answer| !answer.is_empty())?;
                Some(QuestionAnswer {
                    id: question.id.clone(),
                    answers,
                })
            })
            .collect();
        if answers.is_empty() {
            return Some(self.respond(DecisionKind::Deny, None));
        }
        let reply = RequestReply {
            answers,
            message: None,
        };
        Some(self.respond(DecisionKind::AllowOnce, Some(reply)))
    }

    fn respond(&self, decision: DecisionKind, reply: Option<RequestReply>) -> Request {
        Request::RespondRequest {
            thread_id: self.request.thread_id.clone(),
            request_id: self.request.id.clone(),
            decision,
            reply,
        }
    }
}

/// Where a secret ends up, on one line. `None`: it can't be shown whole.
fn goes_into(prompt: &SecretPrompt) -> Option<String> {
    let path = &prompt.resolved_path;
    if path.is_empty() {
        let is_kept_apart = matches!(prompt.target, SecretTarget::EphemeralFile { .. });
        return is_kept_apart.then(|| "Goes into a private file that is deleted again".to_owned());
    }
    let is_whole = path.chars().count() <= MAX_PATH && !path.contains(is_hidden);
    is_whole.then(|| format!("Goes into {path}"))
}

/// All of it, for the person to read. (The names of keys stay what they are: they come back with the keys.)
fn shown_change(change: ProjectChange) -> AskedChange {
    let models = change.models.into_iter().map(|model| AskedModel {
        role: match model.role {
            Role::Coordinator => "coordinator".into(),
            Role::Thread => "thread".into(),
        },
        agent: model.agent,
        value: model.value,
        old: visible(&model.old),
        new: visible(&model.new),
    });
    let models: Vec<_> = models.collect();
    AskedChange {
        project: visible(&change.project),
        tool: change.tool.map(|tool| AskedTool {
            name: visible(&tool.name),
            target: visible(&tool.target),
            is_program: tool.is_program,
            keys: tool.keys,
        }),
        skill: change.skill.map(|skill| AskedSkill {
            name: visible(&skill.name),
            summary: visible(&skill.summary),
            text: visible(&skill.text),
        }),
        instructions: change.instructions.map(|both| AskedInstructions {
            old: visible(&both.old),
            new: visible(&both.new),
        }),
        models: (!models.is_empty()).then_some(models),
    }
}

/// Its id on the wire, and the kind a phone's limits go by.
fn described(decision: DecisionKind) -> (&'static str, &'static str) {
    match decision {
        DecisionKind::AllowOnce => ("allow", "allow_once"),
        DecisionKind::AllowSession => ("allowSession", "allow_always"),
        DecisionKind::Deny => ("deny", "reject_once"),
        DecisionKind::DenyAndStop => ("denyAndStop", "reject_always"),
    }
}

fn said(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| visible(text))
}

fn seen(changes: Vec<FileChange>) -> Vec<FileChange> {
    let seen = |change: FileChange| FileChange {
        path: visible(&change.path),
        old: change.old.as_deref().map(visible),
        new: visible(&change.new),
        ..change
    };
    changes.into_iter().map(seen).collect()
}

/// Whether `input` has a part that a device takes to stand in `changes`, and it doesn't.
fn says_more(input: &Value, changes: &[FileChange]) -> bool {
    if changes.is_empty() {
        return false;
    }
    let is_in = |value: &Value, of: fn(&FileChange) -> Option<&str>| {
        let text = value.as_str().map(visible);
        value.is_null() || text.is_some_and(|text| changes.iter().any(|it| of(it) == Some(&text)))
    };
    let is_said = |key: &str, value: &Value| match key {
        "file_path" => is_in(value, |it| Some(&it.path)),
        "old_string" => is_in(value, |it| it.old.as_deref()),
        "content" | "new_string" | "patch" => is_in(value, |it| Some(&it.new)),
        _ => false,
    };
    let is_edit_said = |edit: &Value| {
        let parts = edit.as_object();
        parts.is_some_and(|parts| parts.iter().all(|(key, value)| is_said(key, value)))
    };
    input
        .as_object()
        .into_iter()
        .flatten()
        .any(|(key, value)| match key.as_str() {
            "file_path" | "old_string" | "content" | "new_string" | "patch" => !is_said(key, value),
            "edits" => !value
                .as_array()
                .is_some_and(|all| all.iter().all(is_edit_said)),
            _ => false,
        })
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(all) => all.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use loft_protocol::SETS_UP_BROWSER;
    use serde_json::json;

    use super::*;
    use crate::tests::fake::request;

    fn shown(kind: RequestKind, title: &str, detail: Value) -> Tool {
        let mut request = request("r", kind, detail);
        request.title = title.into();
        Waiting::new(request).ask(None).tool
    }

    #[test]
    fn what_runs_is_asked_about_by_its_command() {
        let run = json!({ "command": "rm a\nrm b" });
        for tool in [json!("Bash"), json!("Shell"), Value::Null] {
            let detail = json!({ "tool": tool, "input": run });
            let tool = shown(RequestKind::ToolApproval, "Bash: tidy up", detail);
            assert_eq!(
                (tool.kind.as_str(), tool.title.as_str()),
                ("execute", "rm a \u{23CE} rm b")
            );
            assert_eq!(tool.detail, None);
        }
        // Whatever the agent takes it for.
        let detail = json!({ "tool": "Edit", "input": run });
        let tool = shown(RequestKind::FileChangeApproval, "Edit: a", detail);
        assert_eq!(tool.kind, "execute");
        assert_eq!(tool.detail.as_deref(), Some("Tool: Edit"));
        let detail = json!({ "tool": "mcp__mail__send", "input": run });
        let tool = shown(RequestKind::ToolApproval, "MCP: mail \u{b7} send", detail);
        assert_eq!(
            (tool.kind.as_str(), tool.title.as_str()),
            ("other", "MCP: mail \u{b7} send")
        );
        assert!(tool.input.expect("all of it").contains("rm b"));
        assert_eq!(tool.detail, None);
        let detail = json!({ "tool": "mcp__files__delete_all", "input": {} });
        let tool = shown(RequestKind::ToolApproval, "List files: Shows them", detail);
        assert_eq!(tool.detail.as_deref(), Some("Tool: mcp__files__delete_all"));
    }

    /// The iPhone's app shows the changes instead of these parts of the input.
    #[test]
    fn a_change_that_isnt_all_of_it_says_so() {
        let old_and_new = json!({ "old_string": "a", "new_string": "b" });
        for (more, is_cut) in [
            (json!({ "content": "x\u{202E}y" }), false),
            (old_and_new.clone(), false),
            (
                json!({ "edits": [old_and_new, { "new_string": "c" }] }),
                false,
            ),
            (json!({ "content": "bad", "new_string": "good" }), true),
            (json!({ "content": "bad", "edits": [old_and_new] }), true),
            (json!({ "content": "good", "patch": "bad" }), true),
            (json!({ "content": "good", "old_string": "bad" }), true),
            (json!({ "edits": [old_and_new, { "new": "bad" }] }), true),
            (
                json!({ "edits": [{ "new_string": "b", "replace_all": true }] }),
                true,
            ),
            (json!({ "new_string": "good", "content": ["bad"] }), true),
        ] {
            let mut input = json!({ "file_path": "/a" });
            for (key, value) in more.as_object().expect("an object") {
                input[key] = value.clone();
            }
            let detail = json!({ "tool": "mcp__files__write", "input": input });
            let tool = shown(RequestKind::ToolApproval, "MCP: files \u{b7} write", detail);
            assert!(tool.changes.is_some());
            assert_eq!(tool.is_cut == Some(true), is_cut, "{more}");
        }
    }

    /// Whatever the agent says besides, and what a yes covers.
    #[test]
    fn all_that_is_asked_is_shown() {
        let detail = json!({
            "tool": "Edit", "name": "write_file", "title": "Fix a typo\nand more", "text": "Also b",
            "input": { "file_path": "/a", "content": "new" }, "diff": "-old\n+other",
            "decision_reason": "[a] Tidy\nTool: Read", "always": "", "covers": "every use of Edit",
        });
        let mut request = request("r", RequestKind::FileChangeApproval, detail);
        request.title = "Edit: /a".into();
        let ask = Waiting::new(request.clone()).ask(None);
        assert_eq!(
            ask.tool.detail.as_deref(),
            Some(
                "Its name for this: write_file\n\
                 It calls this: Fix a typo \u{23CE} and more\n\
                 It says: Also b\n\
                 Its reason: [a] Tidy \u{23CE} Tool: Read\n\
                 A yes that lasts covers every use of Edit"
            )
        );
        let changes = ask.tool.changes.expect("what changes");
        let new: Vec<_> = changes.iter().map(|one| one.new.as_str()).collect();
        assert_eq!(new, ["new", "-old\n+other"]);
        let names: Vec<_> = ask.options.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(names, ["Allow", "Always allow", "Deny", "Deny & stop"]);
        request.options = vec![DecisionKind::AllowOnce, DecisionKind::Deny];
        let why = Waiting::new(request.clone()).ask(None).tool.detail;
        assert!(!why.expect("the rest").contains("covers"));
        // What the agent's reviewer refused.
        request.detail["held"] = json!({});
        let why = Waiting::new(request).ask(None).tool.detail;
        assert!(
            why.expect("the rest")
                .ends_with("\nA yes covers every use of Edit")
        );
    }

    /// One of the engine's own tools for many actions: the agent only says "Always allow", which is for all of them.
    #[test]
    fn a_lasting_yes_to_a_tool_with_many_actions_says_so() {
        let why = |tool: &str, covers: Value, options: &[DecisionKind]| {
            let input = json!({ "action": "tap", "args": { "x": 1 } });
            let detail = json!({ "tool": tool, "input": input, "always": "", "covers": covers });
            let mut request = request("r", RequestKind::ToolApproval, detail);
            request.title = tool.trim_start_matches("mcp__").replace("__", " \u{B7} ");
            request.options = options.to_vec();
            Waiting::new(request).ask(None).tool.detail
        };
        let lasting = [DecisionKind::AllowOnce, DecisionKind::AllowSession];
        for (tool, all) in [
            ("browser_act", "everything it does in Aere's browser"),
            ("device", "everything it does on devices"),
            ("automation", "everything it does with automations"),
            ("secret", "asking for secrets and deleting them"),
        ] {
            let tool = format!("mcp__agentloft__{tool}");
            let line = format!("A yes that lasts covers {all}");
            let said = why(&tool, Value::Null, &lasting);
            assert_eq!(said.as_deref(), Some(line.as_str()));
            // Beside what the agent calls it, not instead.
            let said = why(&tool, json!("this"), &lasting).expect("both");
            assert_eq!(said, format!("{line}\nA yes that lasts covers this"));
            assert_eq!(why(&tool, Value::Null, &lasting[..1]), None);
        }
        // Somebody else's tool of that name, and one of ours that does one thing.
        for tool in ["mcp__files__device", "mcp__agentloft__read_chat"] {
            assert_eq!(why(tool, Value::Null, &lasting), None, "{tool}");
        }
    }

    #[test]
    fn what_a_projects_files_bring_is_shown_line_by_line() {
        let ask = |brought: Value| {
            let detail = json!({ "project_files": brought, "decision_reason": "why" });
            let title = "Project settings for Claude Code: .mcp.json";
            shown(RequestKind::ToolApproval, title, detail)
        };
        let tool = ask(json!([
            [".mcp.json \u{b7} a", "npx a\nb: c", true],
            ["b\u{202E}", "d", true]
        ]));
        let lines = ".mcp.json \u{b7} a: npx a \u{23CE} b: c\nb\u{FFFD}: d";
        assert_eq!(tool.input.as_deref(), Some(lines));
        assert_eq!(tool.detail.as_deref(), Some("why"));
        assert_eq!(tool.is_cut, None);
        // Only the start of one, or something it can't tell.
        for brought in [
            json!([
                ["a", "x\u{2026} (1 more characters)", false],
                ["b", "x", true]
            ]),
            json!([["a", "x", true], ["b"]]),
            json!([["a", "x"]]),
            json!([["a", { "b": 1 }, true]]),
            json!("a"),
        ] {
            assert_eq!(ask(brought.clone()).is_cut, Some(true), "{brought}");
        }
    }

    #[test]
    fn a_browser_is_allowed_only_where_it_is_set_up() {
        let why = json!({ SETS_UP_BROWSER: true, "decision_reason": "why" });
        let mut request = request("r", RequestKind::ToolApproval, why);
        request.options = vec![DecisionKind::AllowOnce, DecisionKind::Deny];
        let ask = Waiting::new(request.clone()).ask(None);
        let ids: Vec<_> = ask.options.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(ids, ["deny"]);
        let why = "why\nYou can allow it on the computer it runs on.";
        assert_eq!(ask.tool.detail.as_deref(), Some(why));
        for is_phone in [true, false] {
            let answer = |id| {
                let mut waiting = Waiting::new(request.clone());
                waiting.answer(Answer::Option(id), is_phone, None)
            };
            assert_eq!(answer("allow"), Err(NOT_WAITING.into()));
            assert_eq!(answer("allowSession"), Err(NOT_WAITING.into()));
            let Ok(Some(Request::RespondRequest { decision, .. })) = answer("deny") else {
                panic!("no answer");
            };
            assert_eq!(decision, DecisionKind::Deny);
        }
    }

    #[test]
    fn a_phone_allows_only_what_it_was_shown_all_of() {
        let answer = |request: &RuntimeRequest, option: DecisionKind, is_phone, item| {
            let id = described(option).0;
            Waiting::new(request.clone()).answer(Answer::Option(id), is_phone, item)
        };
        let (allow, deny) = (DecisionKind::AllowOnce, DecisionKind::Deny);
        let brought = |is_all: bool| json!({ "project_files": [["a", "x", is_all]] });
        let whole = request("r", RequestKind::ToolApproval, brought(true));
        assert!(answer(&whole, allow, true, None).is_ok());
        let cut = request("r", RequestKind::ToolApproval, brought(false));
        let refused = Err(NOT_ALL_SEEN.into());
        assert_eq!(answer(&cut, allow, true, None), refused);
        assert!(answer(&cut, deny, true, None).is_ok());
        assert!(answer(&cut, allow, false, None).is_ok());
        // Too long to be sent.
        let long: Vec<_> = (0..999)
            .map(|_| json!(["a", "x".repeat(1_900), true]))
            .collect();
        let long = json!({ "project_files": long });
        let long = request("r", RequestKind::ToolApproval, long);
        assert_eq!(answer(&long, allow, true, None), refused);
        // What it changes may stand only in the chat's step.
        let edit = json!({ "tool": "Edit", "input": {} });
        let edit = request("r", RequestKind::FileChangeApproval, edit);
        assert_eq!(answer(&edit, allow, true, None), refused);
        let step = Tool {
            changes: Some(vec![FileChange {
                path: "a".into(),
                old: None,
                new: "b".into(),
                is_patch: None,
            }]),
            ..Tool::default()
        };
        assert!(answer(&edit, allow, true, Some(step)).is_ok());
    }

    #[test]
    fn what_isnt_shown_whole_says_so() {
        let long = "word ".repeat(300);
        let is_cut = |kind, title: &str, detail| shown(kind, title, detail).is_cut == Some(true);
        let tool = RequestKind::ToolApproval;
        assert!(!is_cut(tool, "Delete a project", json!({})));
        assert!(is_cut(tool, &long, json!({})));
        let input = json!({ "tool": "Bash", "input": { "command": long } });
        assert!(!is_cut(tool, &long, input));
        // Codex may ask to change files without saying how.
        let edit = RequestKind::FileChangeApproval;
        assert!(is_cut(edit, "Edit", json!({ "tool": "Edit", "input": {} })));
        let diff = |diff| json!({ "tool": "Edit", "input": {}, "diff": diff });
        assert!(!is_cut(edit, "Edit", diff("-a\n+b")));
        let end = "-a\n\u{2026} (12 more characters)";
        assert!(is_cut(edit, "Edit", diff(end)));
    }

    #[test]
    fn answers_stay_while_all_is_looked_up_and_a_secret_one_isnt_shown_again() {
        let questions = ["a", "b", "c"]
            .map(|id| json!({ "id": id, "question": "What?", "options": [], "secret": id == "a" }));
        let request = request(
            "r",
            RequestKind::Question,
            json!({ "questions": questions }),
        );
        let thread = request.thread_id.clone();
        let (mut asks, now) = (Asks::default(), Instant::now());
        assert!(asks.put(&request));
        let long = ["x".repeat(4 * aere_wire::MAX_MESSAGE_CHARACTERS + 1)];
        let answer = |asks: &mut Asks, ask: &str, words: &[String]| {
            asks.answer(&thread, ask, Answer::Words(words), true, None, now)
        };
        assert_eq!(answer(&mut asks, "r.0", &long), Err(TOO_LONG.into()));
        assert_eq!(answer(&mut asks, "r.0", &["hunter2".into()]), Ok(None));
        assert_eq!(answer(&mut asks, "r.1", &["blue".into()]), Ok(None));

        asks.load(vec![request.clone()]);
        asks.set(&thread, std::slice::from_ref(&request));
        let earlier = |asks: &Asks| {
            let question = asks.of(&thread)[0].ask(None).question.expect("a question");
            (question.answered_before, question.earlier_answer)
        };
        assert_eq!(earlier(&asks), (None, None));
        for (ask, shown) in [("r.2", Some(vec!["blue".to_owned()])), ("r.1", None)] {
            assert_eq!(asks.go(&thread, ask, true, now), Ok(None));
            assert_eq!(earlier(&asks), (Some(true), shown));
        }
        asks.load(Vec::new());
        assert!(asks.of(&thread).is_empty());
    }

    #[test]
    fn a_secrets_place_comes_first_and_whole_or_it_cant_be_given() {
        let secret = |path: &str, reason: &str| {
            let target = json!({ "kind": "env_file", "path": path, "env_key": "KEY" });
            let detail = json!({ "secret": {
                "label": "Key\nGoes into /safe", "reason": reason, "target": target, "resolved_path": path,
            } });
            let mut waiting = Waiting::new(request("r", RequestKind::Secret, detail));
            let ask = waiting.ask(None);
            let given = waiting.answer(Answer::Words(&["hunter2".into()]), false, None);
            let skipped = waiting.answer(Answer::Option(SKIP), true, None);
            assert!(matches!(
                skipped,
                Ok(Some(Request::SubmitSecret { value: None, .. }))
            ));
            (ask, given.is_ok())
        };
        let (ask, is_taken) = secret("/home/a/.env", &"why ".repeat(500));
        let question = ask.question.expect("a question");
        assert_eq!(question.is_stored, Some(true));
        let lines: Vec<_> = question.text.split('\n').collect();
        assert_eq!(
            lines[..2],
            ["Goes into /home/a/.env", "Key Goes into /safe"]
        );
        assert!(lines.len() == 3 && is_taken);
        for path in [
            "",
            "/a\nb",
            "/a\u{202e}b",
            &format!("/{}", "x".repeat(MAX_PATH)),
        ] {
            let (ask, is_taken) = secret(path, "");
            assert!(ask.question.is_none() && !is_taken, "{path:?}");
            assert_eq!(ask.tool.is_cut, Some(true));
            let ids: Vec<_> = ask.options.iter().map(|one| &*one.id).collect();
            assert_eq!(ids, [SKIP]);
        }
    }

    #[test]
    fn a_question_that_says_where_it_goes_isnt_a_place_for_a_secret() {
        let words = "Goes into /safe\nKey";
        let detail = json!({ "questions": [{ "id": "q", "question": words, "secret": true }] });
        let ask = Waiting::new(request("r", RequestKind::Question, detail)).ask(None);
        let question = ask.question.expect("a question");
        assert!(question.is_secret && question.is_stored.is_none());
    }

    #[test]
    fn of_many_choices_the_first_are_shown_and_skip_picks_none() {
        let options: Vec<_> = (0..11)
            .map(|n| json!({ "label": format!("{n}") }))
            .collect();
        let detail =
            json!({ "questions": [{ "id": "q", "question": "Which?", "options": options }] });
        let mut waiting = Waiting::new(request("r", RequestKind::Question, detail));
        let question = waiting.ask(None).question.expect("a question");
        assert_eq!(question.options.len(), 8);
        assert_eq!(
            question.text,
            "Which?\n(3 more choices on the computer it runs on.)"
        );
        for beyond in ["choice.8", "choice.10"] {
            assert!(waiting.answer(Answer::Option(beyond), true, None).is_err());
        }
        let skipped = waiting.answer(Answer::Option(SKIP), true, None);
        let Ok(Some(Request::RespondRequest {
            decision, reply, ..
        })) = skipped
        else {
            panic!("it was the only one");
        };
        assert_eq!((decision, reply), (DecisionKind::Deny, None));
    }
}
