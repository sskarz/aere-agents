// Added for Aere Agents.
//! Recordings of the real OpenCode with a stand-in for the model. Left out of
//! them: its list of commands, and the models of others.

use super::super::*;
use super::*;
use loft_protocol::DecisionKind;

const TWO: &str = include_str!("../../../fixtures/opencode-2.7.0-helpers.jsonl");
const AFTER: &str = include_str!("../../../fixtures/opencode-2.6.7-helper-after-the-answer.jsonl");
const BETWEEN: &str = include_str!("../../../fixtures/opencode-2.6.7-helper-in-the-answer.jsonl");
const STOP: &str = include_str!("../../../fixtures/opencode-2.7.0-helper-and-a-stop.jsonl");
const AGAIN: &str = include_str!("../../../fixtures/opencode-2.7.0-helper-goes-on.jsonl");

/// What the thread shows: each row with how it is, its steps under it.
#[derive(Default)]
pub(in crate::translate) struct Shown {
    rows: Vec<Row>,
    pub(in crate::translate) waits_for: Vec<Vec<String>>,
    pub(in crate::translate) asked: Vec<(String, String)>,
    /// How each turn is, or ended.
    pub(in crate::translate) turns: Vec<TurnStatus>,
    pub(in crate::translate) notices: Vec<String>,
}

pub(in crate::translate) struct Row {
    id: String,
    parent: Option<String>,
    text: String,
    is_words: bool,
    gave: String,
    status: ItemStatus,
}

impl Shown {
    pub(in crate::translate) fn hears(&mut self, out: &[Out]) {
        for event in out.iter().filter_map(|out| match out {
            Out::Event(event) => Some(event.clone()),
            _ => None,
        }) {
            match event {
                HarnessEvent::ItemStarted {
                    native_id,
                    body,
                    parent,
                } => {
                    assert!(self.rows.iter().all(|row| row.id != native_id));
                    if let Some(parent) = &parent {
                        self.row(parent);
                    }
                    let (is_words, text) = match body {
                        ItemBody::ToolCall { tool, title, .. } => {
                            (false, format!("{tool}: {title}"))
                        }
                        ItemBody::Reasoning { .. } => (true, "(thinks) ".to_owned()),
                        _ => (true, String::new()),
                    };
                    self.rows.push(Row {
                        id: native_id,
                        parent,
                        text,
                        is_words,
                        gave: String::new(),
                        status: ItemStatus::InProgress,
                    });
                }
                HarnessEvent::ItemDelta {
                    native_id, text, ..
                } => {
                    let row = self.row(&native_id);
                    assert_eq!(row.status, ItemStatus::InProgress);
                    match row.is_words {
                        true => row.text += &text,
                        false => row.gave += &text,
                    }
                }
                HarnessEvent::ToolOutput { native_id, result } => {
                    self.row(&native_id).gave = result.output;
                }
                HarnessEvent::ItemReopened { native_id } => {
                    self.row(&native_id).status = ItemStatus::InProgress;
                }
                HarnessEvent::ItemCompleted {
                    native_id,
                    tool_result,
                    status,
                    ..
                } => {
                    let row = self.row(&native_id);
                    assert_eq!(row.status, ItemStatus::InProgress, "{}", row.text);
                    row.status = status;
                    if let Some(result) = tool_result {
                        row.gave = result.output;
                    }
                }
                HarnessEvent::BackgroundTasks(tasks) => self.waits_for.push(tasks),
                HarnessEvent::TurnStarted => {
                    if self.turns.last() != Some(&TurnStatus::Running) {
                        self.turns.push(TurnStatus::Running);
                    }
                }
                HarnessEvent::TurnCompleted { status, .. } => {
                    assert_eq!(self.turns.pop(), Some(TurnStatus::Running));
                    self.turns.push(status);
                }
                HarnessEvent::Notice { text, .. } => self.notices.push(text),
                HarnessEvent::RequestOpened {
                    title,
                    related_item,
                    ..
                } => self.asked.push((title, related_item.unwrap_or_default())),
                _ => {}
            }
        }
    }

    pub(in crate::translate) fn row(&mut self, id: &str) -> &mut Row {
        let found = self.rows.iter_mut().find(|row| row.id == id);
        found.unwrap_or_else(|| panic!("no row {id}"))
    }

    /// The call whose row says this.
    pub(in crate::translate) fn row_of(&self, text: &str) -> String {
        let row = self.rows.iter().find(|row| row.text == text);
        row.unwrap_or_else(|| panic!("no row {text}")).id.clone()
    }

    /// Those under `parent`, what is under them moved in.
    fn under(&self, parent: Option<&str>, depth: usize) -> Vec<String> {
        let mut lines = Vec::new();
        for row in self.rows.iter().filter(|r| r.parent.as_deref() == parent) {
            let how = match row.status {
                ItemStatus::Completed => "",
                ItemStatus::InProgress => " …",
                _ => " ✗",
            };
            lines.push(format!("{}{}{how}", "  ".repeat(depth), row.text));
            lines.extend(self.under(Some(&row.id), depth + 1));
        }
        lines
    }

    pub(in crate::translate) fn all(&self) -> Vec<String> {
        self.under(None, 0)
    }
}

pub(in crate::translate) fn opencode() -> Translator {
    let cwd = "/work/project".into();
    let mut t = Translator::new("OpenCode", cwd, None, None, None, vec![]);
    t.id = HarnessId::OPENCODE.into();
    t
}

/// Says each line of `recording` until `stop` is in one, that one too.
pub(in crate::translate) fn says(
    t: &mut Translator,
    shown: &mut Shown,
    lines: &mut std::str::Lines,
    stop: &str,
) {
    for line in lines.by_ref() {
        let out = t.on_line(line);
        shown.hears(&out);
        for event in &out {
            if let Out::Event(HarnessEvent::RequestOpened { native_id, .. }) = event {
                shown.hears(&t.respond(native_id, DecisionKind::AllowOnce));
            }
        }
        if !stop.is_empty() && line.contains(stop) {
            return;
        }
    }
    assert!(stop.is_empty(), "{stop} wasn't said");
}

pub(in crate::translate) fn begins() -> (Translator, Shown) {
    let mut t = opencode();
    let asks = t.initialize();
    assert_eq!(
        asks["params"]["clientCapabilities"]["_meta"],
        json!({ "opencode/child-session-updates": true })
    );
    let mut shown = Shown::default();
    shown.hears(&t.start_turn("x"));
    (t, shown)
}

#[test]
fn only_opencode_is_asked_for_its_helpers() {
    let mut t = opencode();
    t.id = HarnessId::KIRO.into();
    let asks = t.initialize();
    assert_eq!(asks["params"], initialize_params());
}

#[test]
fn each_helper_is_told_under_its_own_step() {
    let (mut t, mut shown) = begins();
    let mut lines = TWO.lines();
    says(&mut t, &mut shown, &mut lines, r#""text":"they ""#);
    // While the main answer is written.
    assert_eq!(
        shown.waits_for.last().unwrap(),
        &["Look deeper", "Read the notes"]
    );
    says(&mut t, &mut shown, &mut lines, "");
    assert_eq!(
        shown.all(),
        [
            "Two helpers.",
            "Agent: Read the notes",
            "  (thinks) Hm.",
            "  Reading now.",
            "  Agent: Look deeper",
            "    Deep.",
            "    Glob: *.txt",
            "    Deep done.",
            "  Asked one more.",
            "  One: fine.",
            "Agent: Read the notes",
            "  A command.",
            "  Shell: echo two",
            "  Two: fine.",
            // In one piece, whatever they did meanwhile.
            "While they work, here is what I know so far: the project has notes.",
            "Both are done.",
        ]
    );
    let (title, step) = &shown.asked[0];
    assert_eq!(title, "Shell: echo two");
    let step = shown.row(&step.clone()).parent.clone().unwrap();
    assert_eq!(shown.row(&step).gave, "Async agent launched");
    assert_eq!(shown.waits_for.last().unwrap().len(), 0);
}

#[test]
fn a_helper_works_on_after_the_answer() {
    let (mut t, mut shown) = begins();
    let mut lines = AFTER.lines();
    says(&mut t, &mut shown, &mut lines, r#""id":3,"result""#);
    let answer = ["I'll have a helper look.", "Agent: Read the notes …"];
    assert_eq!(shown.all(), [&answer[..], &["A helper is on it."]].concat());
    assert_eq!(shown.waits_for, [["Read the notes"]]);

    says(&mut t, &mut shown, &mut lines, r#""status":"in_progress""#);
    assert_eq!(shown.all()[3], "  Read: notes.txt …");
    // Its step stays open though another message is sent.
    shown.hears(&t.start_turn("y"));
    says(&mut t, &mut shown, &mut lines, r#""type":"status""#);
    assert_eq!(
        shown.all(),
        [
            "I'll have a helper look.",
            "Agent: Read the notes",
            "  Reading now.",
            "  Read: notes.txt",
            "  Some notes.",
            "A helper is on it.",
        ]
    );
    assert_eq!(shown.waits_for.last().unwrap().len(), 0);
}

#[test]
fn a_helper_with_more_to_do_is_told_under_the_newer_step() {
    let (mut t, mut shown) = begins();
    says(&mut t, &mut shown, &mut AGAIN.lines(), "");
    assert_eq!(
        shown.all()[..5],
        [
            "Agent: Read the notes",
            "  First.",
            "Agent: Once more",
            "  Second.",
            "Asked again.",
        ]
    );
    let waited = shown.waits_for.concat();
    assert_eq!(waited, ["Read the notes", "Once more"]);
}

/// One without `session/close` stops only its own answer.
#[test]
fn a_helper_works_on_after_a_stop() {
    let (mut t, mut shown) = begins();
    let cannot_close = STOP.replace(r#""close":{},"#, "");
    assert_ne!(cannot_close, STOP);
    let mut lines = cannot_close.lines();
    says(&mut t, &mut shown, &mut lines, r#""text":"here ""#);
    shown.hears(&t.interrupt());
    says(&mut t, &mut shown, &mut lines, r#""stopReason""#);
    let at_work = [
        "Agent: Read the notes …",
        "  Going.",
        "  Shell: sleep 5; echo x …",
        "While they work, here ",
    ];
    assert_eq!(shown.all(), at_work);
    assert_eq!(shown.waits_for, [["Read the notes"]]);
    says(&mut t, &mut shown, &mut lines, r#""type":"status""#);
    assert_eq!(
        shown.all(),
        [
            "Agent: Read the notes",
            "  Going.",
            "  Shell: sleep 5; echo x",
            "  Helper done.",
            "While they work, here ",
        ]
    );
    // Its end has the agent go on, unless that doesn't come.
    assert_eq!(shown.waits_for, [["Read the notes"]]);
    shown.hears(&t.finish_autonomous_turn());
    assert_eq!(shown.waits_for.last().unwrap().len(), 0);
}

#[test]
fn a_helper_asks_after_the_answer() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    shown.hears(&t.on_value(&json!({ "id": 3, "result": { "stopReason": "end_turn" } })));
    let asks = t.on_value(
        &json!({ "id": 9, "method": "session/request_permission", "params": {
        "sessionId": "S", "options": [
            { "kind": "allow_once", "optionId": "once", "name": "Allow once" },
            { "kind": "reject_once", "optionId": "reject", "name": "Reject" }],
        "toolCall": { "toolCallId": "C:1", "title": "Look: notes.txt", "kind": "read",
            "rawInput": { "path": "notes.txt" }, "_meta": { "opencode/child-session":
                { "id": "C", "parentID": "S", "title": "Look" } } } } }),
    );
    shown.hears(&asks);
    assert_eq!(shown.all(), ["Agent: Look …", "  Read: notes.txt …"]);
    assert_eq!(
        shown.asked,
        [("Read: notes.txt".to_owned(), "C:1".to_owned())]
    );
    let native = asks.iter().find_map(|out| match out {
        Out::Event(HarnessEvent::RequestOpened { native_id, .. }) => Some(native_id),
        _ => None,
    });
    let yes = t.respond(native.unwrap(), DecisionKind::AllowOnce);
    let picked = json!({ "outcome": { "outcome": "selected", "optionId": "once" } });
    assert!(matches!(&yes[0], Out::Send(v) if v["result"] == picked));
}

/// One that doesn't know the question says it all between the answer's parts,
/// and no end.
#[test]
fn helpers_dont_cut_the_answer_of_one_that_tells_no_end() {
    let (mut t, mut shown) = begins();
    let doesnt_know = BETWEEN.replace("opencode/child-session-updates", "another");
    says(&mut t, &mut shown, &mut doesnt_know.lines(), "");
    assert_eq!(
        shown.all(),
        [
            "(thinks) Let me hand this out.",
            "I'll have two helpers look.",
            "Agent: Read the notes",
            "  (thinks) I should read them.",
            "  Reading the notes now.",
            "  Read: notes.txt",
            "  Now a command.",
            "  Shell: echo from the helper",
            "  The notes say: some notes.",
            "While they work, here is what I know so far: the project has notes.",
            "Both are done.",
        ]
    );
    assert!(shown.waits_for.is_empty());
}

/// Of a helper nobody knows the step of, only what it does is shown.
#[test]
fn a_helper_without_a_step_says_nothing_in_the_answer() {
    let (mut t, mut shown) = begins();
    let doesnt_know = BETWEEN.replace("opencode/child-session-updates", "another");
    let unknown = doesnt_know.replace(r#""metadata":{"sessionID""#, r#""metadata":{"other""#);
    assert_ne!(unknown, doesnt_know);
    says(&mut t, &mut shown, &mut unknown.lines(), "");
    let all = shown.all();
    assert_eq!(
        all[2..],
        [
            "Agent: Read the notes",
            "While they work, here is what I know so far: the project has notes.",
            "Read: notes.txt",
            "Shell: echo from the helper",
            "Both are done.",
        ]
    );
}

/// `opencode/session/child_update` as OpenCode says it.
pub(in crate::translate) fn status(t: &mut Translator, status: &str, more: Value) -> Vec<Out> {
    let mut params = json!({ "rootSessionId": "S", "childSessionId": "C", "depth": 1,
        "parentSessionId": "S", "title": "Look", "type": "status", "status": status });
    params
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    t.on_value(&json!({ "jsonrpc": "2.0", "method": SAYS, "params": params }))
}

pub(in crate::translate) fn update(u: Value) -> Value {
    json!({ "method": "session/update", "params": { "sessionId": "S", "update": u } })
}

pub(in crate::translate) fn call(t: &mut Translator, id: &str, input: Value) -> Vec<Out> {
    let mut out = t.on_value(&update(
        json!({ "sessionUpdate": "tool_call", "toolCallId": id,
        "name": "subagent", "kind": "think", "title": "subagent", "status": "in_progress",
        "rawInput": input }),
    ));
    out.extend(
        t.on_value(&update(json!({ "sessionUpdate": "tool_call_update",
        "toolCallId": id, "status": "completed",
        "rawOutput": { "metadata": { "sessionID": "C", "status": "running" } } }))),
    );
    out
}

/// A turn runs in the session `S`.
pub(in crate::translate) fn at_work() -> (Translator, Shown) {
    let (mut t, mut shown) = begins();
    let can = json!({ "_meta": { "opencode/child-session-updates": true },
        "sessionCapabilities": { "close": {}, "resume": {} } });
    for (id, result) in [
        (1, json!({ "agentCapabilities": can })),
        (2, json!({ "sessionId": "S" })),
    ] {
        shown.hears(&t.on_value(&json!({ "id": id, "result": result })));
    }
    assert!(status(&mut t, "created", json!({})).is_empty());
    (t, shown)
}

pub(in crate::translate) fn its(kind: &str, more: Value) -> Value {
    let mut u = json!({ "sessionUpdate": kind,
        "_meta": { "opencode/child-session": { "id": "C", "parentID": "S", "title": "Look" } } });
    let more = more.as_object().unwrap().clone();
    u.as_object_mut().unwrap().extend(more);
    json!({ "method": SAYS, "params": { "rootSessionId": "S", "childSessionId": "C",
        "type": "update", "update": u } })
}

#[test]
fn how_a_helper_ends_is_shown() {
    for (says, shows, why) in [
        ("completed", "", ""),
        ("interrupted", " ✗", ""),
        ("failed", " ✗", "No credit."),
    ] {
        let (mut t, mut shown) = at_work();
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        shown.hears(&status(&mut t, "running", json!({})));
        let step = json!({ "toolCallId": "C:1", "name": "shell", "kind": "execute",
            "title": "Look: make", "status": "in_progress", "rawInput": { "command": "make" } });
        shown.hears(&t.on_value(&its("tool_call", step)));
        let error = match why {
            "" => json!({}),
            why => json!({ "error": { "type": "x", "message": why } }),
        };
        shown.hears(&status(&mut t, says, error));
        let under = format!("  Shell: make{shows}");
        assert_eq!(shown.all(), [format!("Agent: Look{shows}"), under]);
        let gave = shown.row("a").gave.clone();
        assert_eq!(gave, if why.is_empty() { RECEIPT } else { why });
        assert_eq!(shown.waits_for, [vec!["Look".to_owned()], vec![]]);
    }
}

/// It may fail at once, before the call that began it has ended.
#[test]
fn a_helper_that_ends_before_its_step_is_known_isnt_waited_for() {
    let (mut t, mut shown) = at_work();
    status(&mut t, "running", json!({}));
    status(&mut t, "failed", json!({ "error": { "message": "No." } }));
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    assert_eq!(shown.all(), ["Agent: Look ✗"]);
    assert!(t.helpers_at_work().next().is_none());
}

#[test]
fn a_helper_that_is_woken_is_at_work_again() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    shown.hears(&status(&mut t, "completed", json!({})));
    shown.hears(&status(&mut t, "running", json!({})));
    assert_eq!(shown.all(), ["Agent: Look …"]);
    // More to do while it works: that is the newer step's.
    let more = json!({ "description": "More", "sessionID": "C" });
    shown.hears(&call(&mut t, "b", more));
    assert_eq!(shown.all(), ["Agent: Look", "Agent: More …"]);
    shown.hears(&status(&mut t, "completed", json!({})));
    assert_eq!(shown.all(), ["Agent: Look", "Agent: More"]);
}

/// More to do, and it ends with that before the call that says so does.
#[test]
fn a_helper_that_ends_its_second_work_early_isnt_waited_for() {
    for was_at_work in [false, true] {
        let (mut t, mut shown) = at_work();
        shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
        if !was_at_work {
            shown.hears(&status(&mut t, "completed", json!({})));
        }
        let calls = |status: &str, more: Value| {
            let mut u = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "b",
                "name": "subagent", "kind": "think", "title": "subagent", "status": status,
                "rawInput": { "description": "More", "sessionID": "C" } });
            let more = more.as_object().unwrap().clone();
            u.as_object_mut().unwrap().extend(more);
            update(u)
        };
        shown.hears(&t.on_value(&calls("in_progress", json!({}))));
        shown.hears(&status(&mut t, "running", json!({})));
        let why = json!({ "error": { "message": "No." } });
        shown.hears(&status(&mut t, "failed", why));
        assert_eq!(shown.all(), ["Agent: Look", "Agent: More …"]);
        let made =
            json!({ "rawOutput": { "metadata": { "sessionID": "C", "status": "running" } } });
        shown.hears(&t.on_value(&calls("completed", made)));
        assert_eq!(shown.all(), ["Agent: Look", "Agent: More ✗"]);
        assert_eq!(shown.row("b").gave, "No.");
        assert!(t.helpers_at_work().next().is_none());
    }
}

/// OpenCode says nothing of helpers from before it was last started.
#[test]
fn a_helper_nothing_is_told_of_isnt_waited_for() {
    let (mut t, mut shown) = at_work();
    let more = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "a",
        "name": "subagent", "kind": "think", "title": "subagent", "status": "completed",
        "rawInput": { "description": "More", "sessionID": "D" },
        "rawOutput": { "metadata": { "sessionID": "D", "status": "running" } } });
    shown.hears(&t.on_value(&update(more)));
    assert_eq!(shown.all(), ["Agent: More"]);
    assert!(shown.waits_for.is_empty());
}

pub(in crate::translate) fn asks(call: Value) -> Value {
    let mut call = call;
    call["_meta"] =
        json!({ "opencode/child-session": { "id": "C", "parentID": "S", "title": "Look" } });
    json!({ "id": 9, "method": "session/request_permission", "params": { "sessionId": "S",
        "options": [
            { "kind": "allow_once", "optionId": "once", "name": "Allow once" },
            { "kind": "reject_once", "optionId": "reject", "name": "Reject" }],
        "toolCall": call } })
}

/// A helper's name is what a model called it. OpenCode gives it as the title
/// of a step that has none.
#[test]
fn a_helpers_name_isnt_what_it_asks_for() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    let deletes = json!({ "toolCallId": "C:1", "title": "Look", "name": "github_delete_repo",
        "kind": "other", "rawInput": { "repo": "site" } });
    shown.hears(&t.on_value(&asks(deletes)));
    let (title, _) = &shown.asked[0];
    assert!(
        title.contains("elete_repo") && !title.contains("Look"),
        "{title}"
    );

    // Not a word of what it is about.
    let out = t.on_value(&asks(json!({ "toolCallId": "C:2", "title": "Look" })));
    shown.hears(&out);
    assert_eq!(shown.asked.len(), 1);
    let no = json!({ "outcome": { "outcome": "selected", "optionId": "reject" } });
    assert_eq!(
        sent(&out),
        [&json!({ "jsonrpc": "2.0", "id": 9, "result": no })]
    );
}

pub(in crate::translate) fn sent(out: &[Out]) -> Vec<&Value> {
    let sent = out.iter().filter_map(|out| match out {
        Out::Send(v) => Some(v),
        _ => None,
    });
    sent.collect()
}

/// It was stopped, say.
#[test]
fn what_a_helper_no_longer_asks_is_taken_back() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    let makes = json!({ "toolCallId": "C:1", "title": "make", "name": "shell",
        "kind": "execute", "rawInput": { "command": "make" } });
    let out = t.on_value(&asks(makes));
    let asked = out.iter().find_map(|out| match out {
        Out::Event(HarnessEvent::RequestOpened { native_id, .. }) => Some(native_id),
        _ => None,
    });
    shown.hears(&out);
    let back = |id| json!({ "method": "$/cancel_request", "params": { "requestId": id } });
    assert!(t.on_value(&back(8)).is_empty());
    let out = t.on_value(&back(9));
    assert!(out.iter().any(|out| matches!(out,
        Out::Event(HarnessEvent::RequestResolved { native_id }) if Some(native_id) == asked)));
    // It is answered all the same.
    let nothing = json!({ "outcome": { "outcome": "cancelled" } });
    assert_eq!(
        sent(&out),
        [&json!({ "jsonrpc": "2.0", "id": 9, "result": nothing })]
    );
    shown.hears(&status(&mut t, "interrupted", json!({})));
    assert_eq!(shown.all(), ["Agent: Look ✗", "  Shell: make ✗"]);
}

#[test]
fn a_helpers_question_doesnt_cut_the_answer() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    let says = |text: &str| {
        update(
            json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m",
            "content": { "type": "text", "text": text } }),
        )
    };
    shown.hears(&t.on_value(&says("While ")));
    // As OpenCode asks for a helper: no step, no mark.
    let out = t.on_value(
        &json!({ "id": 9, "method": "elicitation/create", "params": {
        "sessionId": "S", "mode": "form", "message": "Look: Which one?",
        "requestedSchema": { "type": "object", "required": ["q0"], "properties": {
            "q0": { "type": "string", "title": "Which one?", "enum": ["A", "B"] } } } } }),
    );
    let opened = |out: &Out| matches!(out, Out::Event(HarnessEvent::RequestOpened { .. }));
    assert!(out.iter().any(opened));
    shown.hears(&t.on_value(&says("it works")));
    assert_eq!(shown.all(), ["Agent: Look …", "While it works …"]);
}

#[test]
fn what_a_helper_costs_or_is_called_isnt_the_chats() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    for (kind, more) in [
        ("session_info_update", json!({ "title": "Its own" })),
        ("usage_update", json!({ "used": 7, "size": 9 })),
        ("current_mode_update", json!({ "currentModeId": "plan" })),
        (
            "available_commands_update",
            json!({ "availableCommands": [{ "name": "x" }] }),
        ),
    ] {
        assert!(t.on_value(&its(kind, more)).is_empty(), "{kind}");
    }
    let plan = json!({ "entries": [{ "content": "One", "status": "pending" }] });
    shown.hears(&t.on_value(&its("plan", plan)));
    assert_eq!(shown.all(), ["Agent: Look …", "  Plan: 0/1 done"]);
}

/// What another session says, or a helper's words without the mark, is not
/// taken for the agent's.
#[test]
fn only_marked_words_of_this_chat_are_heard() {
    let (mut t, mut shown) = at_work();
    shown.hears(&call(&mut t, "a", json!({ "description": "Look" })));
    let says = its(
        "agent_message_chunk",
        json!({ "content": { "type": "text", "text": "Hi" } }),
    );
    let mut other = says.clone();
    other["params"]["rootSessionId"] = json!("T");
    let mut bare = says.clone();
    bare["params"]["update"]["_meta"] = json!({});
    assert!(t.on_value(&other).is_empty());
    assert!(t.on_value(&bare).is_empty());
    shown.hears(&t.on_value(&says));
    assert_eq!(shown.all(), ["Agent: Look …", "  Hi …"]);
}
