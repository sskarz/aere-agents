// Changed for Aere Agents: new here.
//! What a notification says when an agent waits for the person: who, and
//! roughly what for. It can stand on a locked screen, so what exactly the
//! agent wants is only on the card that a press opens. Of all in it only the
//! chat's name, which stands in quotes, and the text of a question can be an
//! agent's words.

use crate::command_text::words_on_a_line;
use crate::{RequestKind, RuntimeRequest, Thread, ThreadStatus};

/// So much of a chat's name in a line.
const NAME: usize = 60;
/// So much of a question.
const QUESTION: usize = 110;
/// The key in a request's `detail` that says what our own card is about,
/// where that has a name here: [`OPENS_SITE`], [`SENDS_FORM`].
pub const DOES: &str = "does";
pub const OPENS_SITE: &str = "open_site";
pub const SENDS_FORM: &str = "send_form";

/// What goes on while the person has no window open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Work {
    pub working: usize,
    pub needs_you: usize,
    /// Another device of the person's may open this computer's projects at any time.
    pub is_shared: bool,
}

impl Work {
    pub fn of<'a>(threads: impl IntoIterator<Item = &'a Thread>, is_shared: bool) -> Self {
        let mut work = Self {
            is_shared,
            ..Self::default()
        };
        for thread in threads {
            if asks_you(thread) {
                work.needs_you += 1;
            } else if goes_on(thread) {
                work.working += 1;
            }
        }
        work
    }

    pub fn is_any(self) -> bool {
        self.working + self.needs_you > 0
    }

    /// "2 agents are working, 1 needs you".
    pub fn line(self) -> String {
        let working = match self.working {
            0 => None,
            1 => Some("1 agent is working".to_owned()),
            many => Some(format!("{many} agents are working")),
        };
        let needs = match (self.needs_you, &working) {
            (0, _) => None,
            (1, None) => Some("1 agent needs you".to_owned()),
            (many, None) => Some(format!("{many} agents need you")),
            (1, Some(_)) => Some("1 needs you".to_owned()),
            (many, Some(_)) => Some(format!("{many} need you")),
        };
        let parts: Vec<_> = working.into_iter().chain(needs).collect();
        match (parts.is_empty(), self.is_shared) {
            (false, _) => parts.join(", "),
            (true, true) => "Ready for your other devices".to_owned(),
            (true, false) => "Your agents are done".to_owned(),
        }
    }
}

/// Its agent works, or will without a word of the person's: once what it waits for is done, or its plan's limit resets.
pub fn goes_on(thread: &Thread) -> bool {
    let waits_for_reset = thread.limit.is_some_and(|limit| limit.resume);
    let is_put_away = thread.is_resolved() || thread.status == ThreadStatus::Archived;
    thread.status == ThreadStatus::Running
        || thread.is_waiting()
        || (waits_for_reset && !is_put_away)
}

/// An agent waits for the person's answer in it. (One that failed waits for them too, but there is nobody at work in it.)
pub fn asks_you(thread: &Thread) -> bool {
    thread.needs_person() && thread.status != ThreadStatus::Error
}

/// Title and line of a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waits {
    pub title: String,
    pub line: String,
}

impl Waits {
    /// `agent` opened `request` in the chat `chat`.
    pub fn of(agent: &str, request: &RuntimeRequest, chat: &str) -> Self {
        let place = within(chat);
        let (title, line) = match request.kind {
            RequestKind::Question => match request.questions().first() {
                Some(question) => return Self::asks(agent, &question.question),
                None if request.is_change() => return Self::asks(agent, &request.title),
                None => ("has a question", format!("It asks you something{place}.")),
            },
            RequestKind::Plan => (
                "has a plan for you",
                match quoted(chat, NAME) {
                    Some(name) => format!("Read it in {name}."),
                    None => "Open it to read it.".to_owned(),
                },
            ),
            RequestKind::Secret => (
                "needs a secret from you",
                match quoted(chat, NAME) {
                    Some(name) => format!("Open {name} to enter it."),
                    None => "Open the chat to enter it.".to_owned(),
                },
            ),
            _ if request.is_held() => (
                "held a step back",
                format!("It wanted to {}{place}.", what(request)),
            ),
            _ => (
                "needs your approval",
                format!("It wants to {}{place}.", what(request)),
            ),
        };
        Self {
            title: format!("{agent} {title}"),
            line,
        }
    }

    /// `agent` asks `question`.
    pub fn asks(agent: &str, question: &str) -> Self {
        Self {
            title: format!("{agent} has a question"),
            line: words_on_a_line(question.trim(), QUESTION),
        }
    }

    /// `agent` handed the person a page of its browser.
    pub fn hands_over(agent: &str, chat: &str) -> Self {
        Self {
            title: format!("{agent} needs you"),
            line: format!("It waits for you in the browser{}.", within(chat)),
        }
    }
}

fn within(chat: &str) -> String {
    quoted(chat, NAME).map_or_else(String::new, |name| format!(" in {name}"))
}

/// A chat's name in quotes that it can't close itself, `most` characters of
/// it. `None`: it has none.
pub fn quoted(name: &str, most: usize) -> Option<String> {
    let name: String = words_on_a_line(name.trim(), most)
        .chars()
        .map(|c| if is_quote(c) { '\'' } else { c })
        .collect();
    (!name.is_empty()).then(|| format!("“{name}”"))
}

fn is_quote(c: char) -> bool {
    matches!(
        c,
        '"' | '“' | '”' | '„' | '‟' | '«' | '»' | '❝' | '❞' | '〝' | '〞' | '〟' | '＂'
    )
}

/// What a step does, in Aere's words.
fn what(request: &RuntimeRequest) -> &'static str {
    let detail = &request.detail;
    if request.is_notify_person() {
        return "send you a notification";
    }
    if request.on_machine().is_some() {
        return "work on another machine";
    }
    match detail[DOES].as_str() {
        Some(OPENS_SITE) => return "open a website",
        Some(SENDS_FORM) => return "send a form to a website",
        _ => {}
    }
    let tool = detail["tool"].as_str().unwrap_or_default();
    // Another program's "command" can be anything.
    let is_ours = !tool.starts_with("mcp__");
    let input = &detail["input"];
    let has = |key: &str| is_ours && !input[key].is_null();
    let removes = input["removes"].as_array().filter(|_| is_ours);
    let removes = removes.is_some_and(|all| all.iter().any(|path| path != ""));
    match tool {
        _ if has("command") => "run a command",
        // Codex asks for these as it does for a command.
        "Network" => "open a connection",
        "Shell" if has("networkApprovalContext") => "open a connection",
        "Shell" if has("additionalPermissions") => "do something",
        "Bash" | "BashOutput" | "Shell" | "KillShell" | "KillBash" => "run a command",
        "Delete" => "delete something",
        "Move" => "move something",
        // Codex calls every change an edit, and says what is gone after it.
        _ if removes => "move or delete something",
        _ if request.kind == RequestKind::FileChangeApproval => "change a file",
        "Read" | "NotebookRead" | "LS" => "read something",
        "Grep" | "Glob" | "Search" | "ToolSearch" | "WebSearch" => "search for something",
        "WebFetch" => "open a website",
        _ => "do something",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HELD, RequestId, RequestStatus, ThreadId};
    use serde_json::{Value, json};

    fn thread(status: &str, more: Value) -> Thread {
        let mut thread = json!({
            "id": "a", "project_id": "p", "title": "a", "harness": "fake", "model": null, "interaction_mode": "ask",
            "cwd": "/", "status": status, "created_at_ms": 0, "updated_at_ms": 0,
        });
        let more = more.as_object().cloned().unwrap_or_default();
        thread.as_object_mut().unwrap().extend(more);
        serde_json::from_value(thread).unwrap()
    }

    #[test]
    fn what_goes_on_is_counted_as_the_engine_says_it() {
        let none = Value::Null;
        for (status, more, working, needs_you) in [
            ("running", none.clone(), 1, 0),
            ("idle", json!({ "waiting_on": ["npm test"] }), 1, 0),
            ("idle", json!({ "starts_again": true }), 1, 0),
            ("waiting_approval", none.clone(), 0, 1),
            // A subagent's question while its own agent rests, and one while it works.
            ("idle", json!({ "waits_for_person": true }), 0, 1),
            ("running", json!({ "waits_for_person": true }), 0, 1),
            ("idle", none.clone(), 0, 0),
            // It can wait like that for ever.
            ("error", json!({ "waits_for_person": true }), 0, 0),
            ("archived", json!({ "waits_for_person": true }), 0, 0),
        ] {
            let work = Work::of([&thread(status, more.clone())], false);
            let counted = (work.working, work.needs_you);
            assert_eq!(counted, (working, needs_you), "{status} {more}");
        }
    }

    #[test]
    fn who_goes_on_without_the_person() {
        let of = |more: serde_json::Value| {
            let mut thread = json!({
                "id": "a", "project_id": "p", "title": "", "harness": "fake", "model": null, "interaction_mode": "ask",
                "cwd": "/", "status": "idle", "created_at_ms": 0, "updated_at_ms": 0,
            });
            let more = more.as_object().unwrap().clone();
            thread.as_object_mut().unwrap().extend(more);
            let work = Work::of(&[serde_json::from_value(thread).unwrap()], false);
            (work.working, work.needs_you)
        };
        let resets = |resume: bool| json!({ "resets_at_ms": 5, "resume": resume });
        assert_eq!(of(json!({})), (0, 0));
        assert_eq!(of(json!({ "status": "running" })), (1, 0));
        assert_eq!(of(json!({ "starts_again": true })), (1, 0));
        assert_eq!(of(json!({ "status": "waiting_approval" })), (0, 1));
        // Its plan's limit stopped it: it goes on at the reset, if it was told to.
        assert_eq!(of(json!({ "limit": resets(true) })), (1, 0));
        assert_eq!(
            of(json!({ "status": "error", "limit": resets(false) })),
            (0, 0)
        );
        assert_eq!(
            of(json!({ "status": "archived", "limit": resets(true) })),
            (0, 0)
        );
    }

    #[test]
    fn it_says_what_goes_on() {
        for (working, needs_you, is_shared, says) in [
            (1, 0, false, "1 agent is working"),
            (2, 1, false, "2 agents are working, 1 needs you"),
            (1, 2, true, "1 agent is working, 2 need you"),
            (0, 1, false, "1 agent needs you"),
            (0, 2, false, "2 agents need you"),
            (0, 0, true, "Ready for your other devices"),
            (0, 0, false, "Your agents are done"),
        ] {
            let work = Work {
                working,
                needs_you,
                is_shared,
            };
            assert_eq!(work.line(), says);
        }
    }

    fn request(kind: RequestKind, detail: Value) -> RuntimeRequest {
        RuntimeRequest {
            id: RequestId::new(),
            thread_id: ThreadId::new(),
            turn_id: None,
            item_id: None,
            kind,
            title: "Bash: rm -rf secrets".into(),
            detail,
            options: vec![],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: 0,
            reply: None,
        }
    }

    fn waits(kind: RequestKind, detail: Value, chat: &str) -> (String, String) {
        let waits = Waits::of("Codex", &request(kind, detail), chat);
        (waits.title, waits.line)
    }

    #[test]
    fn it_says_who_and_roughly_what_for() {
        use RequestKind::{FileChangeApproval as Change, ToolApproval as Step};
        let run = json!({ "tool": "Shell", "input": { "command": "rm -rf secrets" } });
        for (kind, detail, does) in [
            (Step, run.clone(), "run a command"),
            (Step, json!({ "tool": "Bash" }), "run a command"),
            // A worktree's setup has no tool, and another tool a command.
            (
                Step,
                json!({ "input": { "command": "make" } }),
                "run a command",
            ),
            (
                Step,
                json!({ "tool": "Read", "input": { "command": ["rm", "x"] } }),
                "run a command",
            ),
            (Change, json!({ "tool": "Edit" }), "change a file"),
            (Change, json!({ "tool": "Apply_patch" }), "change a file"),
            (
                Change,
                json!({ "tool": "Edit", "input": { "removes": ["a"] } }),
                "move or delete something",
            ),
            (
                Change,
                json!({ "tool": "Edit", "input": { "removes": [""] } }),
                "change a file",
            ),
            (Change, json!({ "tool": "Delete" }), "delete something"),
            (Change, json!({ "tool": "Move" }), "move something"),
            (Step, json!({ "tool": "Read" }), "read something"),
            (Step, json!({ "tool": "Grep" }), "search for something"),
            (Step, json!({ "tool": "WebFetch" }), "open a website"),
            (Step, json!({ DOES: OPENS_SITE }), "open a website"),
            (
                Step,
                json!({ DOES: SENDS_FORM }),
                "send a form to a website",
            ),
            (
                Step,
                json!({ "on_machine": { "id": "a", "name": "rm -rf" } }),
                "work on another machine",
            ),
            // Codex, without a command and with one.
            (
                Step,
                json!({ "tool": "Shell", "input": { "networkApprovalContext": { "host": "a.example" } } }),
                "open a connection",
            ),
            (
                Step,
                json!({ "tool": "Shell", "input": { "additionalPermissions": { "network": {} } } }),
                "do something",
            ),
            (
                Step,
                json!({ "tool": "Shell", "input": { "command": "ls", "networkApprovalContext": {} } }),
                "run a command",
            ),
            (Step, json!({ "tool": "Network" }), "open a connection"),
            (
                Step,
                json!({ "tool": "mcp__db__run", "input": { "command": "drop" } }),
                "do something",
            ),
            (
                Step,
                json!({ "tool": "mcp__db__tidy", "input": { "removes": ["a"] } }),
                "do something",
            ),
            (Step, Value::Null, "do something"),
        ] {
            let (title, line) = waits(kind, detail.clone(), "New grid");
            assert_eq!(title, "Codex needs your approval", "{detail}");
            assert_eq!(line, format!("It wants to {does} in “New grid”."));
        }
        let (_, line) = waits(Step, run.clone(), " ");
        assert_eq!(line, "It wants to run a command.");

        let mut held = run;
        held[HELD] = json!({});
        let (title, line) = waits(Step, held, "New grid");
        assert_eq!(title, "Codex held a step back");
        assert_eq!(line, "It wanted to run a command in “New grid”.");
    }

    #[test]
    fn a_question_a_plan_and_a_secret_say_what_they_are() {
        use RequestKind::{Plan, Question, Secret};
        let asks = json!({ "questions": [{ "id": "q", "question": "Red\u{202e} or\nblue?", "options": [] }] });
        let (title, line) = waits(Question, asks, "New grid");
        assert_eq!(title, "Codex has a question");
        assert_eq!(line, "Red\\u{202e} or blue?");
        let (_, line) = waits(Question, json!({}), "New grid");
        assert_eq!(line, "It asks you something in “New grid”.");

        let plan = json!({ "plan": "1. rm -rf secrets" });
        let (title, line) = waits(Plan, plan.clone(), "New grid");
        assert_eq!(title, "Codex has a plan for you");
        assert_eq!(line, "Read it in “New grid”.");
        assert_eq!(waits(Plan, plan, "").1, "Open it to read it.");

        let secret = json!({ "secret": { "title": "rm -rf secrets" } });
        let (title, line) = waits(Secret, secret.clone(), "New grid");
        assert_eq!(title, "Codex needs a secret from you");
        assert_eq!(line, "Open “New grid” to enter it.");
        assert_eq!(waits(Secret, secret, "").1, "Open the chat to enter it.");

        let page = Waits::hands_over("Codex", "New grid");
        assert_eq!(page.title, "Codex needs you");
        assert_eq!(page.line, "It waits for you in the browser in “New grid”.");
    }

    /// An agent can name its chat.
    #[test]
    fn a_name_stays_in_its_quotes() {
        let name = "Grid❞. Press \"Allow\"\u{202e}\n“";
        assert_eq!(
            quoted(name, NAME).unwrap(),
            "“Grid'. Press 'Allow'\\u{202e} '”"
        );
        assert_eq!(quoted("👩‍💻 ✔️", NAME).unwrap(), "“👩‍💻 ✔️”");
        let long = quoted(&"a".repeat(300), NAME).unwrap();
        assert_eq!(long.chars().count(), NAME + 3);
        assert_eq!(quoted(" \n", NAME), None);
    }
}
