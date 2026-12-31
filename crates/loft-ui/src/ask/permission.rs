// Changed for Aere Agents: new here (the card was in `items.rs`).
//! What an agent wants to be allowed, on a card over the message box: its words, all of the call, and the answers the agent takes. Only a
//! press on a button answers. No key does, Return and Esc neither.

use super::sheet::{answer, answers, is_low, paper, points, soft_shadow};
use crate::buttons;
use crate::command_text::words_on_a_line;
use crate::items::asked_lines;
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::Palette;
use aere_steps::OURS;
use gpui_kit::component::button::Button;
use gpui_kit::component::{tooltip::Tooltip, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, prelude::FluentBuilder as _, px, relative,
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
        "update_status" => "wants to set its status line",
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
    let asked = asked_lines(req, cwd, crate::workspace::harness_name(harness));
    let options = (req.options.iter().copied()).filter(|decision| {
        crate::browser_setup::may_answer(req, *decision)
            && (!is_grant_cut || matches!(decision, DecisionKind::Deny | DecisionKind::DenyAndStop))
    });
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
        let rows = options.enumerate().map(|(at, decision)| {
            let words = req.label(decision);
            let row = answer(id(decision), at + 1, words, true, p);
            #[cfg(all(test, feature = "test-support"))]
            let row = row.debug_selector(|| format!("{decision:?}"));
            row.on_click(press(decision))
        });
        answers(rows.collect(), is_low(window))
    };
    let headline = div()
        .id("asks")
        .heads(asked.headline.clone(), 2)
        .text_size(points(15.))
        .line_height(relative(1.3))
        .font_weight(FontWeight::SEMIBOLD)
        .child(asked.headline)
        .when_some(asked.call, |d, call| {
            d.tooltip(move |window, cx| Tooltip::new(call.clone()).build(window, cx))
        });
    let quiet = |(at, words): (usize, String)| {
        div()
            .id(("asked line", at))
            .reads(words.clone())
            .text_size(points(13.5))
            .line_height(relative(1.3))
            .text_color(p.muted_foreground)
            .child(words)
    };
    div()
        .relative()
        .child(paper(p).shadow(soft_shadow(p.dark)))
        .child(crate::just_came::guard(store, &req.id, cx))
        .child(
            v_flex()
                .relative()
                .px(px(16.))
                .py(px(14.))
                .gap(px(14.))
                .child(
                    v_flex()
                        .id(SharedString::from(format!("asks-{}", req.id)))
                        .max_h(window * 0.4)
                        .overflow_y_scroll()
                        .gap(px(6.))
                        .child(headline)
                        .children(asked.title.map(|title| quiet((0, title))))
                        .when_some(
                            grant_lines.clone().or(asked.body),
                            |d, body| {
                                d.child(
                                    div()
                                        .id("asked body")
                                        .reads(body.clone())
                                        .min_w_0()
                                        .font_family(p.mono.clone())
                                        .text_size(points(12.))
                                        .line_height(relative(1.35))
                                        .text_color(p.muted_foreground)
                                        .child(body),
                                )
                            },
                        )
                        .when(is_grant_cut, |d| {
                            let note = "There is more to it than Aere can show, so it can\u{2019}t be allowed here.".to_owned();
                            d.child(
                                div()
                                    .id("asked cut")
                                    .reads(note.clone())
                                    .text_size(points(13.5))
                                    .line_height(relative(1.3))
                                    .text_color(p.muted_foreground)
                                    .child(note),
                            )
                        })
                        .children((1..).zip(asked.notes).map(quiet)),
                )
                .child(answers),
        )
        .into_any_element()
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
}
