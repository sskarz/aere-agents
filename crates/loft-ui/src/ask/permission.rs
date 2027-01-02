// Changed for Aere Agents: new here (the card was in `items.rs`).
//! What an agent wants to be allowed, on a card over the message box: its words, all of the call, and the answers the agent takes. Only a
//! press on a button answers. No key does, Return and Esc neither.

use super::sheet::{answer, answers, is_low};
use crate::buttons;
use crate::command_text::words_on_a_line;
use crate::items::{asked_lines, plain, shortened};
use crate::store::AppStore;
use crate::theme::Palette;
use aere_steps::OURS;
#[cfg(all(test, feature = "test-support"))]
use gpui_kit::InteractiveElement as _;
use gpui_kit::component::button::Button;
use gpui_kit::{
    AnyElement, App, ClickEvent, Entity, Pixels, SharedString, StatefulInteractiveElement as _,
    Window,
};
use loft_protocol::{DecisionKind, HarnessId, RequestKind, RuntimeRequest};

/// What `browser_act`, `device` and `automation` do: the names in
/// `loftd`'s `mcp_groups.rs`. One that is missing here is only not named.
const IN_THE_BROWSER: [&str; 29] = [
    "navigate",
    "snapshot",
    "click",
    "fill",
    "type",
    "paste",
    "press",
    "select",
    "hover",
    "drag",
    "scroll",
    "upload",
    "wait_for",
    "dialog",
    "back",
    "forward",
    "eval",
    "execute",
    "screenshot",
    "screenshot_diff",
    "network",
    "console",
    "recording",
    "emulate",
    "webmcp",
    "tabs",
    "handoff",
    "demonstrate",
    "status",
];
const ON_A_DEVICE: [&str; 16] = [
    "list",
    "boot",
    "screenshot",
    "tap",
    "swipe",
    "pinch",
    "gesture",
    "type",
    "press",
    "app",
    "fold",
    "settings",
    "set",
    "permission",
    "push",
    "shutdown",
];
const WITH_AUTOMATIONS: [&str; 5] = ["list", "create", "update", "delete", "run"];

/// What a yes to the whole tool covers, when `req` calls one of the engine's own that stands for many actions.
pub(crate) fn many_actions(req: &RuntimeRequest) -> Option<&'static str> {
    aere_steps::many_actions(req.detail.get("tool")?.as_str()?)
}

/// Where another chat is answered: "chat-1a2b3c4d".
fn is_address(thread: &str) -> bool {
    let start = thread.get(..5);
    start.is_some_and(|start| start.eq_ignore_ascii_case("chat-"))
}

/// "wants to ask you something", when `req` is a call of one of the engine's own tools.
pub(crate) fn our_tool(req: &RuntimeRequest) -> Option<String> {
    if req.kind != RequestKind::ToolApproval {
        return None;
    }
    let tool = req.detail.get("tool")?.as_str()?.strip_prefix(OURS)?;
    let is_name = |name: &str| {
        let mut letters = name.chars();
        !name.is_empty() && letters.all(|c| c.is_ascii_lowercase() || c == '_')
    };
    if !is_name(tool) {
        return None;
    }
    let input = req.detail.get("input").unwrap_or(&serde_json::Value::Null);
    // One action of several. Its name is the agent's to write, so only the
    // ones there are stand in a sentence of ours.
    let action = |there_are: &[&'static str]| {
        let action = input.get("action")?.as_str()?.trim();
        there_are.iter().copied().find(|known| *known == action)
    };
    let acts;
    let tool = match tool {
        "browser_act" => match action(&IN_THE_BROWSER) {
            None => "browser",
            Some(action) => {
                acts = format!("browser_{action}");
                acts.as_str()
            }
        },
        tool => tool,
    };
    let text = |key: &str, most: usize| {
        let text = input.get(key).and_then(|v| v.as_str()).unwrap_or_default();
        words_on_a_line(text.trim(), most)
    };
    let is = |key: &str| input.get(key).and_then(|v| v.as_bool()) == Some(true);
    let named = |key: &str| match text(key, 12) {
        name if name.is_empty() => name,
        name => format!(" {name}"),
    };
    let thread = named("thread");
    let artifact = match text("artifact", 12) {
        name if name.is_empty() => "an artifact".to_owned(),
        name => name,
    };
    let words = match tool {
        "ask_person" => "wants to ask you something",
        "start_thread" | "spawn_thread" => "wants to start a thread",
        "propose_threads" => "wants to suggest threads for you to start",
        "message_thread" => match text("project", 60) {
            // (By the address that chat wrote from.)
            project if project.is_empty() && is_address(&text("thread", 20)) => {
                "wants to answer another of your chats"
            }
            project if project.is_empty() => {
                return Some(format!("wants to message thread{thread}"));
            }
            project => return Some(format!("wants to message the project “{project}”")),
        },
        "read_thread" => return Some(format!("wants to read thread{thread}")),
        "list_threads" => "wants to see the project's threads",
        "read_reports" => "wants to read the threads' reports",
        "resolve_thread" if is("reopen") => {
            return Some(format!("wants to reopen thread{thread}"));
        }
        "resolve_thread" => return Some(format!("wants to resolve thread{thread}")),
        "ask_coordinator" => "wants to ask the coordinator something",
        "report" if is("done") => "wants to report back to the coordinator and finish",
        "report" => "wants to report back to the coordinator",
        "create_artifact" => "wants to save an artifact for you",
        "update_artifact" | "edit_artifact" => return Some(format!("wants to change {artifact}")),
        "list_artifacts" => "wants to see the artifacts",
        "read_artifact" => return Some(format!("wants to read {artifact}")),
        "earlier_chat" => "wants to look up the earlier chat",
        "memory" => return Some(note(&text("command", 20), &text("path", 60))),
        "device" | "automation" => {
            let (what, there_are) = match tool {
                "device" => ("a device", &ON_A_DEVICE[..]),
                _ => ("the automations", &WITH_AUTOMATIONS[..]),
            };
            return Some(match action(there_are) {
                Some(action) => format!("wants to use {what}: {}", action.replace('_', " ")),
                None => format!("wants to use {what}"),
            });
        }
        "secret" if !text("delete", 60).is_empty() => "wants to delete a secret it was given",
        "secret" => "wants to ask you for a secret",
        "browser" => "wants to use Aere's browser",
        "browser_navigate" => "wants to open a page in Aere",
        "browser_snapshot" => "wants to read the page in Aere",
        "browser_screenshot" => "wants to take a screenshot in Aere",
        "browser_eval" => "wants to run JavaScript on a page in Aere",
        "browser_execute" => "wants to run a script in Aere",
        "browser_type" | "browser_paste" | "browser_fill" => "wants to type into a page in Aere",
        "browser_select" | "browser_upload" => {
            "wants to pick an option or a file on a page in Aere"
        }
        "browser_click" => "wants to click on a page in Aere",
        "browser_hover" => "wants to point at something on a page in Aere",
        "browser_drag" => "wants to move something on a page in Aere",
        "browser_press" => "wants to press a key on a page in Aere",
        other => {
            let words = other.replace('_', " ");
            return Some(format!("wants to use Aere's {words} tool"));
        }
    };
    Some(words.to_owned())
}

/// Which note an agent wants to read or change.
fn note(command: &str, path: &str) -> String {
    let name = path.rsplit('/').next().filter(|name| name.ends_with(".md"));
    let some = name.unwrap_or("a note");
    match (command, name) {
        ("create", Some(name)) => format!("wants to save a note {name} in Aere's memory"),
        ("create", None) => "wants to save a note in Aere's memory".into(),
        ("str_replace", _) => format!("wants to update {some} in Aere's memory"),
        ("delete", _) => format!("wants to remove {some} from Aere's memory"),
        (_, Some(name)) => format!("wants to read {name} in Aere's memory"),
        (_, None) => "wants to read Aere's memory".into(),
    }
}

/// Maximum characters shown verbatim in an approval card before marking it incomplete
/// and withholding Allow choices.
const MAX_FULL_DISCLOSURE: usize = 32_000;

/// Lossless, bidi/control-escaped disclosure of a permission request's actual argument
/// payload, paired with an optional supplemental pretty view for native JSON objects/arrays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disclosure {
    /// Complete escaped payload (or bounded prefix/suffix when `is_incomplete` is true).
    pub text: String,
    /// True when any part of the actual argument payload could not be shown completely.
    pub is_incomplete: bool,
    /// Supplemental pretty-printed view (only when lossless — native objects/arrays, never
    /// parsed/reserialized JSON strings that could drop duplicate keys).
    pub pretty: Option<String>,
}

/// Filters `req.options` for display, withholding all Allow decisions whenever
/// `is_incomplete` is true (cut grant or payload too large to disclose completely).
pub(crate) fn allowed_decisions(req: &RuntimeRequest, is_incomplete: bool) -> Vec<DecisionKind> {
    req.options
        .iter()
        .copied()
        .filter(|decision| {
            crate::browser_setup::may_answer(req, *decision)
                && (!is_incomplete
                    || matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop))
        })
        .collect()
}

/// Project-scoped "Always allow in this project" rule offered by the host via
/// `ALLOW_HERE`, including on remote threads. Withheld only for genuine safety
/// guards: incomplete/truncated disclosure, requests that do not allow approval,
/// web-only browser setup blocks, or requests with no durable rule scope (such
/// as temporary single-tab lends or non-project requests).
pub(crate) fn offered_allow_here(
    req: &RuntimeRequest,
    is_incomplete: bool,
) -> Option<loft_protocol::Allowed> {
    if is_incomplete
        || !req.options.contains(&DecisionKind::AllowOnce)
        || !crate::browser_setup::may_answer(req, DecisionKind::AllowOnce)
    {
        return None;
    }
    req.detail
        .get(loft_protocol::ALLOW_HERE)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Formats a string as a canonical JSON-quoted, bidi/control-escaped string literal
/// so type and whitespace boundaries remain unambiguous without reserializing content.
fn json_str(text: &str) -> String {
    plain(&serde_json::Value::String(text.to_owned()).to_string())
}

/// Formats any JSON value in canonical escaped JSON form, preserving exact types
/// (`"true"` vs `true`, `1` vs `"1"`) and never parsing/reserializing string payloads.
fn canonical_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => json_str(s),
        other => plain(&other.to_string()),
    }
}

/// Whether `card` must withhold affirmative decisions (cut grant, incomplete/malformed
/// disclosure, or any ungated fallback body lacking a `Disclosure` completeness check).
pub(crate) fn is_card_incomplete(
    is_grant_cut: bool,
    has_grant_lines: bool,
    disclosure: Option<&Disclosure>,
    has_fallback_body: bool,
) -> bool {
    is_grant_cut
        || disclosure.is_some_and(|d| d.is_incomplete)
        || (!has_grant_lines && disclosure.is_none() && has_fallback_body)
}

/// Builds the complete, canonical escaped JSON disclosure of `req`'s actual payload
/// (including held requests, `project_files`, and diff-only approvals) so Allow is
/// only ever offered when every field and value can be inspected before approving.
pub(crate) fn disclosure_of(req: &RuntimeRequest, cwd: &str) -> Option<Disclosure> {
    if !matches!(
        req.kind,
        RequestKind::FileChangeApproval | RequestKind::ToolApproval
    ) {
        return None;
    }
    let _ = cwd;
    let mut lines = Vec::new();
    let mut malformed = false;
    let mut has_native_container = false;
    let mut pretty_source = None;

    if let Some(brought) = req.detail.get("project_files").filter(|v| !v.is_null()) {
        match brought.as_array() {
            Some(items) if items.is_empty() => lines.push("project_files: []".to_owned()),
            Some(items) => {
                for entry in items {
                    // Matches `loft_core::project_files::request`: `[name, what, !is_cut]`.
                    // Fail closed on wrong arity, non-string name/what, non-bool flag, or false.
                    match entry.as_array().map(Vec::as_slice) {
                        Some([name, val, is_whole])
                            if name.is_string() && val.is_string() && is_whole.is_boolean() =>
                        {
                            let name = name.as_str().unwrap_or_default();
                            if is_whole.as_bool() != Some(true) {
                                malformed = true;
                            }
                            lines.push(format!("{}: {}", json_str(name), canonical_value(val)));
                        }
                        _ => {
                            malformed = true;
                            lines.push(format!("project_files_entry: {}", canonical_value(entry)));
                        }
                    }
                }
            }
            None => {
                malformed = true;
                lines.push(format!("project_files: {}", canonical_value(brought)));
            }
        }
    }

    if let Some(input) = req.detail.get("input").filter(|v| !v.is_null()) {
        pretty_source = Some(input);
        match input {
            serde_json::Value::Object(map) if map.is_empty() => {
                lines.push("{}".to_owned());
            }
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    if matches!(
                        value,
                        serde_json::Value::Object(_) | serde_json::Value::Array(_)
                    ) {
                        has_native_container = true;
                    }
                    lines.push(format!("{}: {}", json_str(key), canonical_value(value)));
                }
            }
            serde_json::Value::String(s) => {
                lines.push(json_str(s));
            }
            other => {
                has_native_container = matches!(other, serde_json::Value::Array(_));
                lines.push(canonical_value(other));
            }
        }
    }

    if let Some(diff) = req.detail.get("diff").filter(|v| !v.is_null()) {
        lines.push(format!("diff: {}", canonical_value(diff)));
    }

    if lines.is_empty() {
        return None;
    }
    let raw = lines.join("\n");
    let total_chars = raw.chars().count();
    let is_incomplete = malformed || total_chars > MAX_FULL_DISCLOSURE;
    let text = if is_incomplete {
        shortened(&raw, MAX_FULL_DISCLOSURE)
    } else {
        raw
    };
    let pretty = if !is_incomplete && has_native_container {
        pretty_source
            .and_then(|input| serde_json::to_string_pretty(input).ok())
            .map(|formatted| plain(&formatted))
    } else {
        None
    };
    Some(Disclosure {
        text,
        is_incomplete,
        pretty,
    })
}

/// `window`: how high it is.
pub(crate) fn card(
    req: &RuntimeRequest,
    store: &Entity<AppStore>,
    p: &Palette,
    cwd: &str,
    harness: &HarnessId,
    window: Pixels,
    cx: &App,
) -> AnyElement {
    let grant_lines = req
        .detail
        .get("grant_lines")
        .and_then(|v| v.as_str())
        .map(|s| loft_protocol::command_text::clean_display(s, true));
    let is_grant_cut = req.detail.get("is_cut").and_then(|v| v.as_bool()) == Some(true);
    let disclosure = grant_lines
        .is_none()
        .then(|| disclosure_of(req, cwd))
        .flatten();
    let mut asked = asked_lines(req, cwd, crate::workspace::harness_name(harness));
    let is_incomplete = is_card_incomplete(
        is_grant_cut,
        grant_lines.is_some(),
        disclosure.as_ref(),
        asked.body.is_some(),
    );
    let options = allowed_decisions(req, is_incomplete).into_iter();
    let allow_here = offered_allow_here(req, is_incomplete).and_then(|what| {
        store
            .read(cx)
            .workspace
            .thread(&req.thread_id)
            .map(|thread| (thread.project_id.clone(), what))
    });
    if allow_here.is_none()
        && !is_incomplete
        && let Some(why) = req
            .detail
            .get(loft_protocol::NOT_HERE)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    {
        asked.notes.push(why.to_owned());
    }
    let body_text = grant_lines
        .clone()
        .or_else(|| disclosure.as_ref().map(|d| d.text.clone()))
        .or(asked.body);
    let pretty_supplement = disclosure
        .as_ref()
        .and_then(|d| d.pretty.clone())
        .filter(|_| grant_lines.is_none() && !is_incomplete);
    let press = |decision: DecisionKind| {
        let store = store.clone();
        let (thread_id, request_id) = (req.thread_id.clone(), req.id.clone());
        move |e: &ClickEvent, _: &mut Window, cx: &mut App| {
            if crate::just_came::ignores(&store, &request_id, e, cx) {
                return;
            }
            let (thread_id, request_id) = (thread_id.clone(), request_id.clone());
            store.update(cx, |s, cx| s.respond(thread_id, request_id, decision, cx));
        }
    };
    let id = |decision: DecisionKind| SharedString::from(format!("{}-{decision:?}", req.id));
    let answers = if asked.is_ours {
        // Aere's own question: whether an agent may use a site, say.
        let (mut extras, mut no, mut yes) = (Vec::new(), Vec::new(), Vec::new());
        for decision in options {
            let (look, place): (fn(SharedString) -> Button, _) = match decision {
                DecisionKind::AllowOnce => (buttons::main, &mut yes),
                DecisionKind::AllowSession => (buttons::bare, &mut extras),
                DecisionKind::Deny => (buttons::soft, &mut no),
                DecisionKind::DenyAndStop => (buttons::bare, &mut extras),
            };
            let button = look(id(decision)).tab_stop(false);
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(|| format!("{decision:?}"));
            let button = button.label(req.label(decision));
            place.push(button.on_click(press(decision)));
        }
        no.append(&mut yes);
        buttons::row(extras, no)
    } else {
        let mut rows = Vec::new();
        let mut insert_here = allow_here;
        let push_here = |rows: &mut Vec<gpui_kit::Stateful<gpui_kit::Div>>,
                         project_id: loft_protocol::ProjectId,
                         what: loft_protocol::Allowed| {
            let at = rows.len() + 1;
            let row = answer(
                SharedString::from(format!("{}-AllowHere", req.id)),
                at,
                "Always allow in this project",
                true,
                p,
            );
            #[cfg(all(test, feature = "test-support"))]
            let row = row.debug_selector(|| "AllowHere".into());
            let store = store.clone();
            let (thread_id, request_id) = (req.thread_id.clone(), req.id.clone());
            rows.push(
                row.on_click(move |e: &ClickEvent, _: &mut Window, cx: &mut App| {
                    if crate::just_came::ignores(&store, &request_id, e, cx) {
                        return;
                    }
                    let (project_id, allowed) = (project_id.clone(), what.clone());
                    let (thread_id, request_id) = (thread_id.clone(), request_id.clone());
                    store.update(cx, |s, cx| {
                        let put = loft_protocol::Request::PutBackAllowed {
                            project_id,
                            allowed,
                            at: usize::MAX,
                        };
                        s.request_result(put, cx, move |store, result, cx| match result {
                            Ok(_) => {
                                store.respond(thread_id, request_id, DecisionKind::AllowOnce, cx)
                            }
                            Err(err) => store.fail(err.message, cx),
                        });
                    });
                }),
            );
        };
        for decision in options {
            if matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop)
                && let Some((project_id, what)) = insert_here.take()
            {
                push_here(&mut rows, project_id, what);
            }
            let at = rows.len() + 1;
            let words = req.label(decision);
            let row = answer(id(decision), at, words, true, p);
            #[cfg(all(test, feature = "test-support"))]
            let row = row.debug_selector(|| format!("{decision:?}"));
            rows.push(row.on_click(press(decision)));
        }
        if let Some((project_id, what)) = insert_here.take() {
            push_here(&mut rows, project_id, what);
        }
        answers(rows, is_low(window))
    };
    let face = crate::ask::card::Face {
        key: SharedString::from(req.id.0.clone()),
        headline: asked.headline.into(),
        call: asked.call.map(Into::into),
        from: None,
        title: asked.title,
        pretty: pretty_supplement,
        body: body_text,
        blocks: Vec::new(),
        plan: None,
        notes: asked.notes,
        cut_note: is_incomplete.then(|| {
            "There is more to it than Aere can show, so it can\u{2019}t be allowed here.".to_owned()
        }),
        is_answered: false,
    };
    crate::ask::card::draw(
        face,
        crate::just_came::guard(store, &req.id, cx),
        answers,
        window,
        p,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn words(tool: &str, input: Value) -> Option<String> {
        let request = json!({
            "id": "r", "thread_id": "t", "turn_id": null, "item_id": null, "kind": "tool_approval", "title": "", "options": [],
            "status": "open", "decision": null, "opened_at_ms": 0, "detail": {"tool": tool, "input": input},
        });
        our_tool(&serde_json::from_value(request).unwrap())
    }

    #[test]
    fn our_own_tools_are_asked_for_in_words() {
        for (tool, input, says) in [
            ("ask_person", json!({}), "wants to ask you something"),
            (
                "message_thread",
                json!({"thread": "t3"}),
                "wants to message thread t3",
            ),
            (
                "message_thread",
                json!({"project": "Garden"}),
                "wants to message the project “Garden”",
            ),
            (
                "message_thread",
                json!({"thread": "chat-1a2b3c4d", "project": ""}),
                "wants to answer another of your chats",
            ),
            (
                "resolve_thread",
                json!({"thread": "t3", "reopen": true}),
                "wants to reopen thread t3",
            ),
            (
                "report",
                json!({"done": true}),
                "wants to report back to the coordinator and finish",
            ),
            ("read_artifact", json!({}), "wants to read an artifact"),
            (
                "memory",
                json!({"command": "create", "path": "/memories/a.md"}),
                "wants to save a note a.md in Aere's memory",
            ),
            (
                "memory",
                json!({"command": "view"}),
                "wants to read Aere's memory",
            ),
            (
                "device_tap",
                json!(null),
                "wants to use Aere's device tap tool",
            ),
            (
                "browser_act",
                json!({"action": "click", "args": {"ref": 3}}),
                "wants to click on a page in Aere",
            ),
            (
                "browser_act",
                json!({"action": "network"}),
                "wants to use Aere's browser network tool",
            ),
            (
                "browser_act",
                json!({"action": "help"}),
                "wants to use Aere's browser",
            ),
            (
                "browser_act",
                json!({"action": "click: that's fine"}),
                "wants to use Aere's browser",
            ),
            (
                "device",
                json!({"action": "tap", "args": {}}),
                "wants to use a device: tap",
            ),
            (
                "device",
                json!({"action": "Install\nall"}),
                "wants to use a device",
            ),
            // An action there isn't is no way to write on the card.
            (
                "device",
                json!({"action": "read_only"}),
                "wants to use a device",
            ),
            (
                "browser_act",
                json!({"action": "is_safe"}),
                "wants to use Aere's browser",
            ),
            (
                "secret",
                json!({"label": "Key", "delete": " "}),
                "wants to ask you for a secret",
            ),
            (
                "automation",
                json!({"action": "create"}),
                "wants to use the automations: create",
            ),
            (
                "secret",
                json!({"label": "Key"}),
                "wants to ask you for a secret",
            ),
            (
                "secret",
                json!({"delete": "/tmp/a"}),
                "wants to delete a secret it was given",
            ),
        ] {
            let tool = format!("{OURS}{tool}");
            assert_eq!(words(&tool, input).as_deref(), Some(says), "{tool}");
        }
    }

    #[test]
    fn nobody_elses_tool_passes_for_ours() {
        for tool in [
            "ask_person",
            "mcp__files__ask_person",
            "mcp__agentloft__",
            "mcp__agentloft__Ask",
            "mcp__agentloft__ask_person: rm",
            "mcp__agentloft_x__ask_person",
        ] {
            assert_eq!(words(tool, json!({})), None, "{tool}");
        }
    }

    #[test]
    fn disclosure_keeps_all_arguments_lossless_and_withholds_allow_when_incomplete() {
        let make = |detail: Value, options: Vec<DecisionKind>| -> RuntimeRequest {
            serde_json::from_value(json!({
                "id": "r", "thread_id": "t", "turn_id": null, "item_id": null,
                "kind": "tool_approval", "title": "Tool call", "options": options,
                "status": "open", "decision": null, "opened_at_ms": 0, "detail": detail,
            }))
            .unwrap()
        };
        let all_opts = vec![
            DecisionKind::AllowOnce,
            DecisionKind::AllowSession,
            DecisionKind::Deny,
        ];

        // Short single-line commands MUST remain disclosed in canonical quoted JSON form.
        let bash_with_obj = make(
            json!({
                "tool": "Bash",
                "input": {"command": "rm -rf build ", "meta": {"env": "prod"}}
            }),
            all_opts.clone(),
        );
        let d = disclosure_of(&bash_with_obj, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert!(
            d.text.contains("\"command\": \"rm -rf build \""),
            "{}",
            d.text
        );
        assert!(
            d.pretty.is_some(),
            "native object gets supplemental pretty view"
        );
        assert_eq!(allowed_decisions(&bash_with_obj, d.is_incomplete), all_opts);

        // String vs boolean/number types stay unambiguous via canonical JSON quoting.
        let typed_req = make(
            json!({"tool": "mcp__cfg__set", "input": {"flag_str": "true", "flag_bool": true}}),
            all_opts.clone(),
        );
        let d = disclosure_of(&typed_req, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert!(d.text.contains("\"flag_str\": \"true\""), "{}", d.text);
        assert!(d.text.contains("\"flag_bool\": true"), "{}", d.text);

        // Duplicate-key JSON strings are kept verbatim (never lossily parsed/reserialized),
        // and literal Unicode bidi characters inside them are escaped by `plain()`.
        let dup_json_str = make(
            json!({
                "tool": "mcp__agentloft__browser_act",
                "input": {
                    "action": "fill",
                    "args": "{\"k\":\"first\",\"k\":\"second\u{202e}\"}"
                }
            }),
            all_opts.clone(),
        );
        let d = disclosure_of(&dup_json_str, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert!(
            d.text
                .contains("\"{\\\"k\\\":\\\"first\\\",\\\"k\\\":\\\"second\\u{202e}\\\"}\""),
            "{}",
            d.text
        );
        assert!(
            d.pretty.is_none(),
            "string JSON must not be lossily reserialized"
        );

        // Long values (>4,000 chars) stay complete when under MAX_FULL_DISCLOSURE.
        let long_val = "x".repeat(5_000);
        let long_req = make(
            json!({"tool": "mcp__mail__send", "input": {"body": long_val}}),
            all_opts.clone(),
        );
        let d = disclosure_of(&long_req, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert!(d.text.contains(&format!("\"{long_val}\"")));

        // >20 fields are ALL disclosed with quoted keys & values (no silent omission).
        let mut many = serde_json::Map::new();
        for n in 0..25 {
            many.insert(format!("field_{n}"), json!(format!("val_{n}")));
        }
        let many_req = make(
            json!({"tool": "mcp__files__write", "input": many}),
            all_opts.clone(),
        );
        let d = disclosure_of(&many_req, "/w").unwrap();
        assert!(!d.is_incomplete);
        for n in 0..25 {
            assert!(
                d.text.contains(&format!("\"field_{n}\": \"val_{n}\"")),
                "missing field_{n}"
            );
        }

        // Excess payload (>MAX_FULL_DISCLOSURE) marks incomplete and withholds Allow choices.
        let huge_req = make(
            json!({"tool": "mcp__mail__send", "input": {"body": "z".repeat(MAX_FULL_DISCLOSURE + 100)}}),
            all_opts.clone(),
        );
        let d = disclosure_of(&huge_req, "/w").unwrap();
        assert!(d.is_incomplete);
        assert_eq!(
            allowed_decisions(&huge_req, d.is_incomplete),
            vec![DecisionKind::Deny]
        );

        // Held-back requests go through the same complete/incomplete disclosure gate.
        let held_ok = make(
            json!({"tool": "mcp__mail__send", "input": {"payload": {"to": "a@example.com"}}, "held": {}}),
            all_opts.clone(),
        );
        let d = disclosure_of(&held_ok, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert!(d.text.contains("\"to\":\"a@example.com\""), "{}", d.text);
        let held_huge = make(
            json!({"tool": "mcp__mail__send", "input": {"body": "h".repeat(MAX_FULL_DISCLOSURE + 10)}, "held": {}}),
            all_opts.clone(),
        );
        let d = disclosure_of(&held_huge, "/w").unwrap();
        assert!(d.is_incomplete);
        assert_eq!(
            allowed_decisions(&held_huge, d.is_incomplete),
            vec![DecisionKind::Deny]
        );

        // Project-file requests use `[name, what, !is_cut]` (matching `project_files.rs:295`).
        // Honor the 3rd completeness boolean and fail closed on any malformed shape.
        let pf_ok = make(
            json!({"project_files": [[".mcp.json", "npx db", true], ["a.toml", "x = 1\ny = 2", true]]}),
            all_opts.clone(),
        );
        let d = disclosure_of(&pf_ok, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert!(d.text.contains("\".mcp.json\": \"npx db\""), "{}", d.text);
        assert!(
            d.text.contains("\"a.toml\": \"x = 1\\ny = 2\""),
            "{}",
            d.text
        );
        assert_eq!(allowed_decisions(&pf_ok, d.is_incomplete), all_opts);

        let pf_cut = make(
            json!({"project_files": [[".mcp.json", "short preview", false]]}),
            all_opts.clone(),
        );
        let d = disclosure_of(&pf_cut, "/w").unwrap();
        assert!(d.is_incomplete);
        assert_eq!(
            allowed_decisions(&pf_cut, d.is_incomplete),
            vec![DecisionKind::Deny]
        );

        for bad_entry in [
            json!(["only_one"]),
            json!([".mcp.json", "missing_flag"]),
            json!([".mcp.json", "extra_field", true, "extra"]),
            json!([".mcp.json", "non_bool_flag", "true"]),
            json!([".mcp.json", 123, true]),
            json!([123, "non_string_name", true]),
        ] {
            let pf_bad = make(json!({"project_files": [bad_entry]}), all_opts.clone());
            let d = disclosure_of(&pf_bad, "/w").unwrap();
            assert!(d.is_incomplete, "expected incomplete for {bad_entry}");
            assert_eq!(
                allowed_decisions(&pf_bad, d.is_incomplete),
                vec![DecisionKind::Deny],
                "expected Allow withheld for {bad_entry}"
            );
        }

        let pf_huge = make(
            json!({"project_files": [["big", "y".repeat(MAX_FULL_DISCLOSURE + 10), true]]}),
            all_opts.clone(),
        );
        let d = disclosure_of(&pf_huge, "/w").unwrap();
        assert!(d.is_incomplete);
        assert_eq!(
            allowed_decisions(&pf_huge, d.is_incomplete),
            vec![DecisionKind::Deny]
        );

        // Diff-only requests (no input) disclose the diff and withhold Allow when oversized.
        let diff_ok = make(json!({"diff": "-old\n+new"}), all_opts.clone());
        let d = disclosure_of(&diff_ok, "/w").unwrap();
        assert!(!d.is_incomplete);
        assert_eq!(d.text, "diff: \"-old\\n+new\"");
        let diff_huge = make(
            json!({"diff": "+".repeat(MAX_FULL_DISCLOSURE + 10)}),
            all_opts.clone(),
        );
        let d = disclosure_of(&diff_huge, "/w").unwrap();
        assert!(d.is_incomplete);
        assert_eq!(
            allowed_decisions(&diff_huge, d.is_incomplete),
            vec![DecisionKind::Deny]
        );

        // Any ungated fallback body without a Disclosure completeness check fails closed.
        assert!(is_card_incomplete(false, false, None, true));
        assert_eq!(
            allowed_decisions(&make(json!({}), all_opts), true),
            vec![DecisionKind::Deny]
        );
    }

    #[test]
    fn offered_allow_here_respects_completeness_and_local_guards() {
        let make = |thread_id: &str, detail: Value, options: Vec<DecisionKind>| -> RuntimeRequest {
            serde_json::from_value(json!({
                "id": "r", "thread_id": thread_id, "turn_id": null, "item_id": null,
                "kind": "tool_approval", "title": "Tool call", "options": options,
                "status": "open", "decision": null, "opened_at_ms": 0, "detail": detail,
            }))
            .unwrap()
        };
        let detail = json!({
            "tool": "mcp__agentloft__notify_person",
            "input": {"message": "Done"},
            loft_protocol::ALLOW_HERE: loft_protocol::Allowed::ProjectTools,
        });
        let once_deny = vec![DecisionKind::AllowOnce, DecisionKind::Deny];

        // Normal tool permission with ALLOW_HERE offers project-wide Always Allow even when
        // the harness itself only sent [AllowOnce, Deny].
        let req = make("t1", detail.clone(), once_deny.clone());
        assert_eq!(
            offered_allow_here(&req, false),
            Some(loft_protocol::Allowed::ProjectTools)
        );

        // Safety guard: truncated/incomplete disclosure withholds Always Allow too.
        assert_eq!(offered_allow_here(&req, true), None);

        // Withheld when AllowOnce is not among the request's choices.
        let deny_only = make("t1", detail.clone(), vec![DecisionKind::Deny]);
        assert_eq!(offered_allow_here(&deny_only, false), None);

        // Remote threads also offer project-scoped Always Allow when the host sends ALLOW_HERE,
        // while still withholding it when disclosure is incomplete.
        let remote = make(
            loft_protocol::ThreadId::there("mini", "c").as_str(),
            detail,
            once_deny.clone(),
        );
        assert_eq!(
            offered_allow_here(&remote, false),
            Some(loft_protocol::Allowed::ProjectTools)
        );
        assert_eq!(offered_allow_here(&remote, true), None);

        // Requests without durable ALLOW_HERE metadata (e.g., temporary lends) stay Allow-Once.
        let plain_req = make("t1", json!({"tool": "Bash", "input": {}}), once_deny);
        assert_eq!(offered_allow_here(&plain_req, false), None);
    }
}
