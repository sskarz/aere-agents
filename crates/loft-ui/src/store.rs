// Changed for Aere Agents.
//! UI-side state: the daemon connection, the mirrored workspace, and one
//! [`ThreadState`] entity per open thread (ADR-0010: client I/O on tokio,
//! state applied on the GPUI main thread).

use crate::panel::terminal::TerminalPane;
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::component::text::TextViewState;
use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, WeakEntity};
use loft_client::model::{ThreadModel, WorkspaceModel};
use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_protocol::{
    Attachment, DecisionKind, Delta, ErrorBody, Event, HarnessId, ItemBody, ItemId, ItemStatus,
    PermissionMode, ProjectId, Request, RequestId, Response, Snapshot, TerminalId, Thread,
    ThreadId, ThreadStatus, Topic,
};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc::UnboundedReceiver;
use web_time::{Duration, Instant};

mod closing;
pub(crate) mod deleting;
mod drafts;
mod named_projects;
pub(crate) use named_projects::Step;
mod notices;
pub(crate) use notices::Before;
mod unread;
pub(crate) mod work_folders;

pub const BUILD: &str = env!("CARGO_PKG_VERSION");

/// A message on its way out of the composer: what was typed, and the
/// images with it.
#[derive(Clone)]
pub struct Outgoing {
    pub text: String,
    pub images: Vec<crate::attachments::PendingImage>,
    pub reply: Option<loft_protocol::ReplyMeta>,
}

impl Outgoing {
    pub fn new(text: String, images: Vec<crate::attachments::PendingImage>) -> Self {
        Self {
            text,
            images,
            reply: None,
        }
    }

    pub fn with_reply(mut self, reply: Option<loft_protocol::ReplyMeta>) -> Self {
        self.reply = reply;
        self
    }

    fn attachments(&self) -> Vec<Attachment> {
        self.images.iter().map(|i| i.to_attachment()).collect()
    }
}

/// Something the user said (as opposed to the agent's work).
fn is_said(item: &loft_protocol::Item) -> bool {
    matches!(item.body, ItemBody::UserMessage { .. })
}

/// What the engine tells an agent of the change it asked for. The person has
/// the change's card and its line in the chat.
fn is_about_change(body: &ItemBody) -> bool {
    let of_change = Some(loft_protocol::MessageFrom::Change);
    matches!(body, ItemBody::UserMessage { from, .. } if *from == of_change)
}

/// The person's answers to what an agent asked in passing: they stand where it
/// asked.
fn is_with_question(body: &ItemBody) -> bool {
    matches!(body, ItemBody::UserMessage { from: Some(from), .. } if from.is_with_question())
}

/// What the project's other agents wrote, or the engine of them: a quiet line or none (`passing`), never a message of the person's.
pub fn is_news(body: &ItemBody) -> bool {
    if is_about_change(body) {
        return true;
    }
    use loft_protocol::MessageFrom::{Coordinator, Thread, Updates};
    matches!(body, ItemBody::UserMessage { from: Some(Coordinator | Thread { .. } | Updates { .. }), attachments, .. }
        if attachments.is_empty())
}

/// Word of one of the project's threads, or a line of the engine's about no turn, which came while the agent worked: no step of its work.
fn is_card(item: &loft_protocol::Item) -> bool {
    match item.body {
        ItemBody::Card { .. } => true,
        ItemBody::Notice { .. } => item.turn_id.is_none(),
        _ => false,
    }
}

/// What of a turn's `work` stays in view while it is folded under "Worked
/// for …": what the user said along the way (a steer is part of the
/// conversation, not of the agent's work), agents still at work, views
/// the agent drew (they are part of its answer, not a step towards it),
/// what the user answered to its questions, and what came from the
/// project's threads meanwhile.
fn shown_when_folded(
    items: &[loft_protocol::Item],
    work: &[usize],
    still_running: impl Fn(usize) -> bool,
) -> Vec<usize> {
    work.iter()
        .copied()
        .filter(|&i| {
            let item = &items[i];
            let is_asked = crate::ask::is_question(item);
            is_said(item)
                || is_card(item)
                || is_asked
                || crate::view::is_view(item)
                || still_running(i)
        })
        .collect()
}

/// The news that each item belongs to, where the coordinator is told while
/// other threads still work: what it does and writes then is folded into the
/// line of that news, which opens it.
fn folded_into(items: &[loft_protocol::Item]) -> Vec<Option<usize>> {
    let (mut folding, mut news) = (loft_protocol::Folding::default(), 0);
    let into = items.iter().enumerate().map(|(ix, item)| {
        folding.takes(item);
        if is_said(item) {
            news = ix;
            return None;
        }
        folding.is_on().then_some(news)
    });
    into.collect()
}

pub(crate) fn opens_news(news: &loft_protocol::Item) -> ItemId {
    ItemId(format!("fold:{}", news.id.0))
}

/// "2 steps, reply": what is folded into the line of `news`.
pub(crate) fn folded_words(
    items: &[loft_protocol::Item],
    news: &loft_protocol::Item,
) -> Option<String> {
    let mut folding = loft_protocol::Folding::default();
    folding.takes(news);
    // (This is asked with every frame: only what came after it is looked at.)
    if !folding.is_on() {
        return None;
    }
    let from = items.iter().rposition(|item| item.id == news.id)? + 1;
    let mut under = Vec::new();
    for (ix, item) in items.iter().enumerate().skip(from) {
        folding.takes(item);
        if is_said(item) || !folding.is_on() {
            break;
        }
        if item.parent_id.is_none() && !is_noise(item) {
            under.push(ix);
        }
    }
    let steps = |work: &[usize]| work_stats(items, work, &build_work_units(items, work)).steps;
    let steps: usize = (under.split(|&ix| is_answer(&items[ix]))).map(steps).sum();
    let says = |ix: &&usize| match &items[**ix].body {
        ItemBody::AssistantMessage { text } => !text.trim().is_empty(),
        _ => false,
    };
    let replies = under.iter().filter(says).count();
    let steps = match steps {
        0 => None,
        1 => Some("1 step".to_owned()),
        many => Some(format!("{many} steps")),
    };
    let replies = match replies {
        0 => None,
        1 => Some("reply".to_owned()),
        many => Some(format!("{many} replies")),
    };
    let words: Vec<String> = steps.into_iter().chain(replies).collect();
    (!words.is_empty()).then(|| words.join(", "))
}

fn is_answer(item: &loft_protocol::Item) -> bool {
    matches!(item.body, ItemBody::AssistantMessage { .. })
}

/// Whether item `ix` is something the user said into a turn already under
/// way (a steer), not the message that started it.
pub fn is_steer(items: &[loft_protocol::Item], ix: usize) -> bool {
    let Some(item) = (items.get(ix)).filter(|item| is_said(item) && !is_news(&item.body)) else {
        return false;
    };
    let Some(turn) = &item.turn_id else {
        return false;
    };
    items[..ix]
        .iter()
        .rev()
        .filter(|earlier| !is_card(earlier))
        .take_while(|earlier| earlier.turn_id.as_ref() == Some(turn))
        .any(|earlier| {
            earlier.parent_id.is_none()
                && !is_said(earlier)
                // It opens the turn: the agent that takes over is told first.
                && !matches!(earlier.body, ItemBody::Handoff { .. })
        })
}

#[cfg(test)]
mod steer_tests {
    use super::*;
    use loft_protocol::{Item, ItemStatus, TurnId};

    fn item(turn: &TurnId, body: ItemBody) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: ThreadId::new(),
            turn_id: Some(turn.clone()),
            ordinal: 0,
            status: ItemStatus::Completed,
            body,
            updated_at_ms: 0,
            parent_id: None,
            started_at_ms: None,
        }
    }

    fn said(turn: &TurnId, text: &str) -> Item {
        item(
            turn,
            ItemBody::UserMessage {
                text: text.into(),
                attachments: Vec::new(),
                from: None,
            },
        )
    }

    fn note(turn: &TurnId, text: &str) -> Item {
        item(turn, ItemBody::AssistantMessage { text: text.into() })
    }

    #[test]
    fn a_steer_stays_in_view_when_the_work_is_folded() {
        let (first, second) = (TurnId::new(), TurnId::new());
        let items = vec![
            said(&first, "do some work"),
            note(&first, "looking"),
            said(&first, "stop"),
            note(&first, "one more thing"),
            note(&first, "Stopped."),
            said(&second, "thanks"),
        ];
        // The prompt opens its turn; what is said into it later steers it.
        assert!(!is_steer(&items, 0));
        assert!(is_steer(&items, 2));
        assert!(!is_steer(&items, 1), "not something the user said");
        assert!(!is_steer(&items, 5), "the next turn's own prompt");
        assert!(!is_steer(&items, 99));

        // News from a thread isn't the person's word.
        let mut told = items.clone();
        if let ItemBody::UserMessage { from, .. } = &mut told[2].body {
            *from = Some(loft_protocol::MessageFrom::Thread { number: 3 });
        }
        assert!(is_news(&told[2].body) && !is_steer(&told, 2));
        assert_eq!(shown_when_folded(&told, &[1, 2, 3], |_| false), [2]);

        // Folded, the steer shows and the agent's steps don't.
        let work = [1, 2, 3];
        assert_eq!(shown_when_folded(&items, &work, |_| false), [2]);
        // An agent still running stays too, in order.
        assert_eq!(shown_when_folded(&items, &work, |i| i == 3), [2, 3]);
        assert!(shown_when_folded(&items, &[1, 3], |_| false).is_empty());
        // And what they answered to a question.
        let mut asked = items.clone();
        asked[3].body = serde_json::from_value(serde_json::json!({
            "kind": "tool_call", "tool": "AskUserQuestion", "tool_kind": "other", "title": "", "input": {},
            "output": null, "is_error": false,
        }))
        .unwrap();
        assert_eq!(shown_when_folded(&asked, &[1, 3], |_| false), [3]);
    }

    #[test]
    fn a_line_of_news_says_what_is_folded_into_it() {
        let turn = TurnId::new();
        let news = |folds_answer| {
            let mut news = said(&turn, "t1 is done.");
            if let ItemBody::UserMessage { from, .. } = &mut news.body {
                *from = Some(loft_protocol::MessageFrom::Updates { folds_answer });
            }
            news
        };
        let step = || {
            let kind = loft_protocol::ToolKind::Command;
            let mut step = tool(&turn, kind, ItemStatus::Completed);
            if let ItemBody::ToolCall { tool, .. } = &mut step.body {
                *tool = "Bash".into();
            }
            step
        };
        let mut helpers = note(&turn, "a helper's");
        helpers.parent_id = Some(ItemId::new());
        let words = |after: Vec<Item>| {
            let mut items = vec![news(true)];
            items.extend(after);
            folded_words(&items, &items[0])
        };
        assert_eq!(words(vec![]), None);
        assert_eq!(words(vec![note(&turn, " "), helpers]), None);
        assert_eq!(words(vec![step()]).as_deref(), Some("1 step"));
        let one = words(vec![step(), note(&turn, "Fine."), step()]);
        assert_eq!(one.as_deref(), Some("2 steps, reply"));
        // Up to the next message.
        let two = vec![
            note(&turn, "a"),
            note(&turn, "b"),
            said(&turn, "and?"),
            note(&turn, "c"),
        ];
        assert_eq!(words(two).as_deref(), Some("2 replies"));
        let items = [news(false), note(&turn, "All done.")];
        assert_eq!(folded_words(&items, &items[0]), None);
    }

    #[test]
    fn two_messages_sent_together_are_both_the_prompt() {
        let turn = TurnId::new();
        let items = vec![
            said(&turn, "first"),
            said(&turn, "and this"),
            note(&turn, "ok"),
        ];
        assert!(!is_steer(&items, 0) && !is_steer(&items, 1));
    }

    #[test]
    fn the_first_message_to_another_agent_is_no_steer() {
        let turn = TurnId::new();
        let handoff = serde_json::json!({
            "kind": "handoff", "from_harness": "claude", "from_model": null, "to_harness": "codex",
            "strategy": "full", "selected_items": 2, "omitted_items": 0, "delivery": "injected",
            "text": "",
        });
        let items = vec![
            item(&turn, serde_json::from_value(handoff).unwrap()),
            said(&turn, "go on"),
            note(&turn, "ok"),
            said(&turn, "wait"),
        ];
        assert!(!is_steer(&items, 1) && is_steer(&items, 3));
    }

    fn thought(turn: &TurnId, text: &str, status: ItemStatus) -> Item {
        let mut it = item(turn, ItemBody::Reasoning { text: text.into() });
        it.status = status;
        it
    }

    fn tool(turn: &TurnId, kind: loft_protocol::ToolKind, status: ItemStatus) -> Item {
        let mut it = item(
            turn,
            ItemBody::ToolCall {
                tool: "Shell".into(),
                tool_kind: kind,
                title: "Shell".into(),
                input: serde_json::Value::Null,
                output: None,
                is_error: false,
                images: Vec::new(),
            },
        );
        it.status = status;
        it
    }

    /// The rows of a running turn, and what is behind its line.
    fn live(
        items: &[Item],
        open: bool,
        expanded: &HashMap<ItemId, bool>,
    ) -> (Vec<Row>, Vec<usize>) {
        let work: Vec<usize> = (0..items.len()).collect();
        let units = build_work_units(items, &work);
        let turn = items[0].turn_id.clone().unwrap();
        let mut rows = Vec::new();
        let behind = push_live_rows(&mut rows, items, &turn, units, open, expanded);
        (rows, behind)
    }

    #[test]
    fn a_running_turns_steps_are_behind_its_line() {
        use loft_protocol::ToolKind;
        let turn = TurnId::new();
        let mut items = Vec::new();
        for i in 0..5 {
            items.push(thought(&turn, &format!("Step {i}"), ItemStatus::Completed));
            items.push(tool(&turn, ToolKind::FileRead, ItemStatus::Completed));
        }
        items.push(thought(&turn, "Step 5", ItemStatus::InProgress));
        let none = HashMap::new();
        let all: Vec<usize> = (0..items.len()).collect();
        assert_eq!(live(&items, false, &none), (vec![], all.clone()));

        // Opened: all of them over the line, on one rail.
        let (rows, behind) = live(&items, true, &none);
        assert!(behind.is_empty());
        assert_eq!(rows.len(), 6);
        for (i, row) in rows.iter().enumerate() {
            assert!(
                matches!(row, Row::WorkStep { reasoning: Some(r), active, first, last, .. }
                    if (*r, *active, *first, *last) == (i * 2, i == 5, i == 0, i == 5)),
                "{row:?}"
            );
        }
    }

    #[test]
    fn what_is_said_between_steps_folds_those_above_it() {
        use loft_protocol::ToolKind;
        let turn = TurnId::new();
        let items = vec![
            tool(&turn, ToolKind::FileRead, ItemStatus::Completed),
            tool(&turn, ToolKind::Command, ItemStatus::InProgress),
            note(&turn, "Now the other one."),
            tool(&turn, ToolKind::FileRead, ItemStatus::Completed),
            said(&turn, "check this too"),
            thought(&turn, "s", ItemStatus::Completed),
            tool(&turn, ToolKind::Command, ItemStatus::Completed),
        ];
        let (rows, behind) = live(&items, false, &HashMap::new());
        assert_eq!(behind, [5, 6]);
        let [
            Row::WorkRollup { key, steps, .. },
            Row::Item(2),
            Row::WorkRollup { steps: one, .. },
            Row::Item(4),
        ] = &rows[..]
        else {
            panic!("{rows:?}")
        };
        assert_eq!((&steps[..], &one[..]), (&[0, 1][..], &[3][..]));

        // Opened, they stand under their line, and those behind the last stay there.
        let opened = HashMap::from([(key.clone(), true)]);
        let (rows, behind) = live(&items, false, &opened);
        assert_eq!(behind, [5, 6]);
        assert!(matches!(rows[0], Row::WorkRollup { expanded: true, .. }));
        assert!(matches!(
            rows[1],
            Row::WorkStep {
                active: true,
                first: true,
                last: true,
                ..
            }
        ));
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn the_line_names_what_the_agent_does_itself_and_does_now() {
        use loft_protocol::ToolKind::{Command, FileRead, Subagent};
        let (old, turn) = (TurnId::new(), TurnId::new());
        let mut helper = tool(&turn, Subagent, ItemStatus::InProgress);
        let mut its = tool(&turn, Command, ItemStatus::InProgress);
        its.parent_id = Some(helper.id.clone());
        let mut loads = tool(&turn, FileRead, ItemStatus::InProgress);
        if let ItemBody::ToolCall { tool, .. } = &mut loads.body {
            *tool = "ToolSearch".into();
        }
        let server = tool(&turn, Command, ItemStatus::InProgress);
        let mut reads = tool(&turn, FileRead, ItemStatus::InProgress);
        (reads.started_at_ms, reads.updated_at_ms) = (Some(5), 9);
        helper.updated_at_ms = 7;
        let mut items = vec![
            tool(&old, Command, ItemStatus::InProgress),
            server.clone(),
            helper.clone(),
            its,
            loads,
            tool(&turn, Command, ItemStatus::Completed),
            note(&turn, "It runs. Now the code."),
        ];
        let named = |items: &[Item]| -> Vec<(String, i64)> {
            let thread = blank(HarnessId::claude(), None);
            let model = ThreadModel::from_snapshot(Snapshot::Thread {
                seq: 1,
                thread,
                turns: vec![],
                items: items.to_vec(),
                requests: vec![],
                queue: vec![],
                older: false,
                outline: vec![],
            });
            let steps = running_steps(&model.unwrap(), &turn);
            steps.into_iter().map(|s| (s.id, s.began)).collect()
        };
        let id = |item: &Item| item.id.0.clone();
        // One from before its last words goes on, until something newer runs.
        assert_eq!(named(&items), [(id(&server), 0)]);
        items.push(reads.clone());
        assert_eq!(named(&items), [(id(&reads), 5)]);
        // Helpers are named while nothing else runs.
        items.retain(|item| ![&server.id, &reads.id].contains(&&item.id));
        assert_eq!(named(&items), [(id(&helper), 7)]);
    }

    /// The names and new values of what a move sets.
    fn steps(picked: &Picked, old: &Thread, new: &Thread) -> Vec<String> {
        (picked.steps(old, new).into_iter())
            .map(|r| match r {
                Request::SetThreadHarness {
                    harness,
                    model: None,
                    effort: None,
                    ..
                } => format!("agent {}", harness.as_str()),
                Request::SetModel { model, .. } => format!("model {model:?}"),
                Request::SetEffort { effort, .. } => format!("effort {effort:?}"),
                Request::SetPermissionMode { mode, id: None, .. } => format!("mode {mode:?}"),
                Request::SetPermissionMode { mode, id, .. } => format!("mode {mode:?} {id:?}"),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn blank(harness: HarnessId, mode: Option<PermissionMode>) -> Thread {
        serde_json::from_value(serde_json::json!({
            "id": ThreadId::new(), "project_id": ProjectId::new(), "title": "", "cwd": "/",
            "harness": harness, "permission_mode": mode, "status": "idle",
            "created_at_ms": 0, "updated_at_ms": 0,
        }))
        .expect("a thread")
    }

    #[test]
    fn what_was_picked_goes_along_to_another_folder() {
        let (claude, codex) = (HarnessId::claude(), HarnessId(HarnessId::CODEX.into()));
        let ask = Some(PermissionMode::AskAll);
        let (mut old, new) = (blank(claude.clone(), ask), blank(claude.clone(), ask));
        let mut picked = Picked::default();
        assert_eq!(steps(&picked, &old, &new), [""; 0]);
        // Nothing picked: the new folder's own agent stays.
        assert_eq!(steps(&picked, &old, &blank(codex.clone(), ask)), [""; 0]);

        picked.model = Some(Some("small".into()));
        picked.effort = Some(None);
        picked.mode = Some((Some(PermissionMode::FullAccess), None));
        old.permission_mode = Some(PermissionMode::FullAccess);
        let set = [
            "model Some(\"small\")",
            "effort None",
            "mode Some(FullAccess)",
        ];
        assert_eq!(steps(&picked, &old, &new), set);
        // A model is one of its agent's, so that comes first.
        let there = blank(codex.clone(), Some(PermissionMode::FullAccess));
        let mut all = vec!["agent claude".to_owned()];
        all.extend(set.map(String::from));
        assert_eq!(steps(&picked, &old, &there), all);

        // Another agent: what was picked for the first doesn't come back.
        picked.switch_agent(codex);
        old.permission_mode = ask;
        assert_eq!(
            steps(&picked, &old, &new),
            ["agent codex", "mode Some(AskAll)"]
        );
    }

    #[test]
    fn a_thread_left_for_another_folder_is_no_new_chat() {
        let mut thread = blank(HarnessId::claude(), None);
        let (none, left) = (HashSet::new(), HashSet::from([thread.id.clone()]));
        assert!(is_blank(&thread, &none) && !is_blank(&thread, &left));
        thread.draft = Some("words".into());
        assert!(!is_blank(&thread, &none));
        (thread.draft, thread.started_at_ms) = (None, Some(1));
        assert!(!is_blank(&thread, &none));
    }

    #[test]
    fn threads_set_aside_by_another_window_stay_so() {
        let ids: Vec<ThreadId> = (0..300).map(|n| ThreadId(format!("{n:03}"))).collect();
        let there = vec![ids[2].clone(), ids[0].clone()];
        let here = HashSet::from([ids[1].clone(), ids[2].clone()]);
        // Not known in this window is no reason to drop one.
        assert_eq!(still_aside(there.clone(), &here, |_| false), ids[..3]);
        assert_eq!(still_aside(there, &here, |id| *id == ids[2]), ids[..2]);
        assert_eq!(still_aside(ids.clone(), &here, |_| false), ids[100..]);
    }

    #[test]
    fn a_browser_tab_goes_along_unless_it_is_empty() {
        let page = |url: &str| -> loft_protocol::PageInfo {
            serde_json::from_value(serde_json::json!({
                "id": "p1", "thread_id": "old", "url": url, "title": "", "loading": false,
                "can_go_back": false, "can_go_forward": false,
                "width": 800, "height": 600, "scale": 2.0,
            }))
            .expect("a page")
        };
        let to = ThreadId("new".into());
        for empty in ["", "about:blank", "chrome-error://chromewebdata/"] {
            assert!(same_page(&page(empty), &to).is_none());
        }
        let Some(Request::PageOpen {
            thread_id,
            url,
            width: 800,
            height: 600,
            tab: None,
            new_tab: true,
            ..
        }) = same_page(&page("http://shop.example/a"), &to)
        else {
            panic!("opens as a tab of its own");
        };
        assert_eq!(
            (thread_id, url.as_deref()),
            (to, Some("http://shop.example/a"))
        );
    }

    #[test]
    fn a_folder_gives_an_agent_no_more_than_the_chat_showed() {
        let with = |mode| blank(HarnessId::claude(), mode);
        let none = Picked::default();
        let (read, full) = (PermissionMode::ReadOnly, PermissionMode::FullAccess);
        assert_eq!(
            steps(&none, &with(Some(read)), &with(Some(full))),
            ["mode Some(ReadOnly)"]
        );
        assert_eq!(steps(&none, &with(None), &with(Some(full))), ["mode None"]);
        // Left to itself, an agent is held to nothing.
        for held in [read, PermissionMode::AskAll, PermissionMode::Auto] {
            let set = [format!("mode Some({held:?})")];
            assert_eq!(steps(&none, &with(Some(held)), &with(None)), set);
            let mut open = with(Some(PermissionMode::Auto));
            open.mode_open = true;
            assert_eq!(steps(&none, &with(Some(held)), &open), set);
        }
        assert_eq!(steps(&none, &with(Some(full)), &with(None)), [""; 0]);
        assert_eq!(steps(&none, &with(None), &with(None)), [""; 0]);
        assert_eq!(steps(&none, &with(Some(full)), &with(Some(read))), [""; 0]);
    }

    #[test]
    fn a_pick_changed_in_another_window_is_not_brought_back() {
        let with = |mode| blank(HarnessId::claude(), Some(mode));
        let (read, full) = (PermissionMode::ReadOnly, PermissionMode::FullAccess);
        let ask = PermissionMode::AskAll;
        let picked = |mode| Picked {
            mode: Some((Some(mode), None)),
            ..Default::default()
        };
        let set = |mode: PermissionMode| [format!("mode Some({mode:?})")];
        assert_eq!(steps(&picked(full), &with(read), &with(ask)), set(read));
        // One that is only on its way to the engine holds.
        assert_eq!(steps(&picked(read), &with(full), &with(ask)), set(read));
        let mut open = with(PermissionMode::Auto);
        open.mode_open = true;
        assert_eq!(steps(&picked(full), &open, &with(ask)), set(full));
    }

    #[test]
    fn an_agents_own_mode_goes_along_by_its_name() {
        let (opencode, auto) = (HarnessId("opencode".into()), Some(PermissionMode::Auto));
        let open = |harness: &HarnessId| {
            let mut thread = blank(harness.clone(), auto);
            thread.mode_open = true;
            thread
        };
        let (mut old, new) = (open(&opencode), open(&HarnessId::claude()));
        let mut picked = Picked::default();
        picked.switch_agent(opencode.clone());
        // Nobody picked a mode: it stays the agent's.
        assert_eq!(steps(&picked, &old, &new), ["agent opencode"]);

        // One that is picked goes along by its name.
        picked.mode = Some((Some(PermissionMode::ReadOnly), Some("plan".into())));
        let set = ["agent opencode", "mode Some(ReadOnly) Some(\"plan\")"];
        assert_eq!(steps(&picked, &old, &new), set);
        // Also Auto, where nobody had picked it.
        picked = Picked::default();
        picked.mode = Some((auto, None));
        assert_eq!(
            steps(&picked, &open(&opencode), &open(&opencode)),
            ["mode Some(Auto)"]
        );

        // Kept from what the folder allows: by its name for the same agent,
        // by how much it allows for another.
        old.mode_open = false;
        old.mode_id = Some("plan".into());
        old.permission_mode = Some(PermissionMode::ReadOnly);
        let none = Picked::default();
        let same = ["mode Some(ReadOnly) Some(\"plan\")"];
        assert_eq!(steps(&none, &old, &open(&opencode)), same);
        assert_eq!(steps(&none, &old, &new), ["mode Some(ReadOnly)"]);

        // One nobody knows may allow more than the chat showed.
        let mut unsure = open(&opencode);
        (unsure.mode_open, unsure.mode_unsure) = (false, true);
        (unsure.permission_mode, unsure.mode_id) = (old.permission_mode, Some("build".into()));
        assert_eq!(steps(&none, &old, &unsure), same);
    }

    #[test]
    fn a_turns_work_is_told_in_three_things() {
        let said = |stats: WorkStats| stats.label();
        assert_eq!(said(WorkStats::default()), None);
        let one = WorkStats {
            steps: 9,
            commands: 1,
            ..Default::default()
        };
        assert_eq!(said(one).as_deref(), Some("Ran 1 command"));
        let much = WorkStats {
            steps: 9,
            edits: 2,
            reads: 6,
            commands: 4,
            searches: 3,
            other: 1,
            ..Default::default()
        };
        assert_eq!(
            said(much).as_deref(),
            Some("Edited 2 files, read 6 files, ran 4 commands")
        );
    }

    #[test]
    fn live_work_updates_append_instead_of_splicing_earlier_rows() {
        let old = vec![
            Row::Item(0),
            Row::Work {
                turn_ix: 1,
                open: true,
                stats: WorkStats {
                    steps: 1,
                    reads: 1,
                    ..Default::default()
                },
                behind: vec![],
            },
            Row::WorkStep {
                reasoning: Some(1),
                tools: vec![2],
                active: true,
                first: true,
                last: true,
            },
        ];
        let new = vec![
            Row::Item(0),
            Row::Work {
                turn_ix: 1,
                open: true,
                stats: WorkStats {
                    steps: 2,
                    reads: 1,
                    commands: 1,
                    ..Default::default()
                },
                behind: vec![],
            },
            Row::WorkStep {
                reasoning: Some(1),
                tools: vec![2],
                active: false,
                first: true,
                last: false,
            },
            Row::WorkStep {
                reasoning: Some(3),
                tools: vec![4],
                active: true,
                first: false,
                last: true,
            },
        ];
        let plan = plan_row_sync(&old, &new, false, 2, Some(3), || None);
        assert_eq!(plan.splices, vec![(3..3, 1)]);
        assert_eq!(plan.remeasure, vec![1, 2]);
        assert_eq!(plan.restore_row, None);
    }

    #[test]
    fn a_fold_that_grows_preserves_the_scrolled_up_step() {
        let key = ItemId("rollup:t1:1".into());
        let old = vec![
            Row::Item(0),
            Row::Work {
                turn_ix: 1,
                open: true,
                stats: WorkStats {
                    steps: 5,
                    ..Default::default()
                },
                behind: vec![],
            },
            Row::WorkRollup {
                key: key.clone(),
                steps: vec![1, 2],
                expanded: false,
            },
            Row::WorkStep {
                reasoning: Some(3),
                tools: vec![],
                active: false,
                first: true,
                last: false,
            },
            Row::WorkStep {
                reasoning: Some(4),
                tools: vec![],
                active: false,
                first: false,
                last: false,
            },
            Row::WorkStep {
                reasoning: Some(5),
                tools: vec![],
                active: true,
                first: false,
                last: true,
            },
        ];
        // Step 3 rolls into the rollup and step 6 arrives; reader was on step 4 (row 4).
        let new = vec![
            Row::Item(0),
            Row::Work {
                turn_ix: 1,
                open: true,
                stats: WorkStats {
                    steps: 6,
                    ..Default::default()
                },
                behind: vec![],
            },
            Row::WorkRollup {
                key,
                steps: vec![1, 2, 3],
                expanded: false,
            },
            Row::WorkStep {
                reasoning: Some(4),
                tools: vec![],
                active: false,
                first: true,
                last: false,
            },
            Row::WorkStep {
                reasoning: Some(5),
                tools: vec![],
                active: false,
                first: false,
                last: false,
            },
            Row::WorkStep {
                reasoning: Some(6),
                tools: vec![],
                active: true,
                first: false,
                last: true,
            },
        ];
        let plan = plan_row_sync(&old, &new, false, 4, None, || None);
        assert_eq!(plan.restore_row, None);
        // Through the real list: still on step 4, and as far into it.
        use gpui_kit::{ListAlignment, ListOffset, ListState, px};
        let list = ListState::new(old.len(), ListAlignment::Top, px(0.));
        list.scroll_to(ListOffset {
            item_ix: 4,
            offset_in_item: px(120.),
        });
        for (range, count) in plan.splices {
            list.splice(range, count);
        }
        assert_eq!(list.item_count(), new.len());
        let top = list.logical_scroll_top();
        assert_eq!((top.item_ix, top.offset_in_item), (3, px(120.)));
    }

    #[test]
    fn removing_trailing_rows_while_scrolled_up_never_leaves_anchor_past_end() {
        let old = vec![Row::Item(0), Row::Item(1), Row::Waiting];
        let new = vec![Row::Item(0), Row::Item(1)];
        let plan = plan_row_sync(&old, &new, false, 2, None, || None);
        assert_eq!(plan.splices, vec![(2..3, 0)]);
        assert_eq!(plan.restore_row, Some(1));
    }
}

/// App-wide UI events (e.g. a timeline row asking the panel to open a file).
#[derive(Debug, Clone)]
pub enum StoreEvent {
    OpenFile {
        thread_id: ThreadId,
        rel_path: String,
    },
    OpenAgent {
        thread_id: ThreadId,
        item_id: ItemId,
    },
    /// Show what one turn changed in the Changes panel (at `path`, if set).
    OpenTurnDiff {
        thread_id: ThreadId,
        turn_id: loft_protocol::TurnId,
        path: Option<String>,
    },
    /// Show the project's threads beside its coordinator's chat.
    ShowThreads,
    /// Draft a reply to a specific message in `thread_id` (`a6` Option A).
    ReplyTo {
        thread_id: ThreadId,
        reply: crate::reply::ReplyRef,
    },
    /// Show an artifact beside the chat.
    OpenArtifact {
        artifact_id: loft_protocol::ArtifactId,
    },
    /// Show an artifact in the window's main area, or there the list of them all.
    OpenArtifactPage {
        artifact_id: Option<loft_protocol::ArtifactId>,
    },
    /// The person deleted one here, and can take that back for a while.
    ArtifactDeleted {
        artifact_id: loft_protocol::ArtifactId,
        title: String,
    },
    /// A note of the project was saved or deleted.
    NotesChanged { project_id: ProjectId },
    /// What the person gave the project for its agents.
    ProjectContextChanged { project_id: ProjectId },
    /// The marketplaces have something they didn't before.
    MarketplacesChanged,
    /// What an agent has for all of its chats, or a plugin whose page is
    /// open.
    AgentHasChanged { agent: HarnessId },
    /// What a project's threads may do without asking.
    AllowedChanged { project_id: ProjectId },
    /// An artifact of the project, or a comment on one, was made, changed or
    /// deleted. `open_in`: its agent would like it open beside this chat.
    ArtifactsChanged {
        project_id: ProjectId,
        artifact_id: loft_protocol::ArtifactId,
        open_in: Option<ThreadId>,
        /// It didn't ask for that: nothing makes room for it.
        by_itself: bool,
    },
    /// Show `url` in the side-panel browser.
    Browse { url: String },
    /// An agent is using one of `thread_id`'s browser tabs.
    PageDriven {
        thread_id: ThreadId,
        page: Box<loft_protocol::PageInfo>,
    },
    /// An agent is using a simulator or emulator for `thread_id`.
    DeviceDriven {
        thread_id: ThreadId,
        device: Box<loft_protocol::DeviceInfo>,
    },
    /// `thread_id`'s browser tabs are these now (oldest first).
    PageTabs {
        thread_id: ThreadId,
        pages: Vec<loft_protocol::PageInfo>,
    },
    /// A transient message for the user (toast).
    Notify { message: String, error: bool },
    /// An agent's own tool is a project's now. The notice has Undo.
    ToolMoved(crate::project::shared::Moved),
    /// A note says again what it said earlier. The notice has Undo.
    NotePutBack(crate::project::note_menu::PutBack),
    /// A note was deleted. The notice has Undo.
    NoteGone(crate::project::note_menu::Gone),
    /// A newer release of an agent's CLI is out (shown once per release).
    AgentUpdate {
        harness: HarnessId,
        version: String,
        /// Aere Agents can install it (`UpdateHarness`).
        can_update: bool,
    },
    /// Show (`Some`) or take down (`None`) the "working on it" toast of a
    /// slow action, so its result doesn't sit beside a stale progress note.
    Progress { message: Option<String> },
    /// A newly opened thread is ready for the user's next message.
    FocusComposer { thread_id: ThreadId },
    /// The form of a question on a card in this chat went from the screen,
    /// while the person may have been typing in it: it was answered
    /// somewhere else, or (not `is_closed`) stands on an earlier page now.
    FormGone {
        thread_id: ThreadId,
        form: Entity<crate::ask::AskForm>,
        is_closed: bool,
    },
    /// These are to be deleted, and Undo wouldn't bring everything back: ask first.
    AskDelete { going: Vec<deleting::Going> },
    /// The chat `from` went and `to` is in its place: what was typed there
    /// goes on in this one.
    TypedMeanwhile { from: ThreadId, to: ThreadId },
    /// Archiving needs confirmation (e.g. the worktree is dirty).
    ConfirmArchive { thread_id: ThreadId, reason: String },
    /// A message couldn't be handed to the daemon: it is back in
    /// `AppStore::unsent` for the composer to take.
    Unsent { thread_id: ThreadId },
    /// A message was: the chat's draft is gone with it, and what is in its message box by now has to be kept anew.
    Sent { thread_id: ThreadId },
    /// Another draft is kept of a chat than `was`, or none, and that didn't
    /// come from this window.
    DraftChanged { thread_id: ThreadId, was: String },
    /// Slash commands for an agent or thread arrived (refresh open `/` menu).
    CommandsUpdated,
    /// A thread opened in the panel beside its project's coordinator.
    OpenedBeside,
    /// The person is done with the one that is open there.
    DoneBeside,
    /// Open a terminal and run a command (e.g. 1-click agent CLI login).
    RunCommand(String),
    /// A computer of the person's own wants to come in, and no page for that
    /// is open.
    MachineAsks,
}

impl gpui_kit::EventEmitter<StoreEvent> for AppStore {}

/// Issue a daemon request from any view entity and handle the result there.
pub fn request_in<T: 'static>(
    store: &Entity<AppStore>,
    body: Request,
    cx: &mut Context<T>,
    then: impl FnOnce(&mut T, Result<Response, ErrorBody>, &mut Context<T>) + 'static,
) {
    // A played page is of the one who opens it alone: nobody else would close it.
    let is_own = matches!(body, Request::ArtifactOpen { play: Some(_), .. });
    let own = move |result: &Result<Response, ErrorBody>| match result {
        Ok(Response::Page { page }) if is_own => Some(Request::PageClose {
            id: page.id.clone(),
        }),
        _ => None,
    };
    #[cfg(all(test, feature = "test-support"))]
    {
        crate::items::built::send(&body);
        if let Some(engine) = store.read(cx).stand_in.clone() {
            let result = engine(&body);
            let held = crate::items::built::held();
            cx.spawn(async move |this: WeakEntity<T>, cx: &mut AsyncApp| {
                held.await;
                let own = own(&result);
                let there = this.update(cx, |this, cx| then(this, result, cx));
                if let Some(close) = own.filter(|_| there.is_err()) {
                    _ = engine(&close);
                }
            })
            .detach();
            return;
        }
    }
    let client = store.read(cx).client.clone();
    let fut: std::pin::Pin<Box<dyn Future<Output = Result<Response, ErrorBody>>>> =
        match client.clone() {
            Some(client) => Box::pin(client.request(body)),
            None => Box::pin(async {
                Err(ErrorBody::new(
                    loft_protocol::ErrorCode::Internal,
                    "not connected to aere-agentsd",
                ))
            }),
        };
    cx.spawn(async move |this: WeakEntity<T>, cx: &mut AsyncApp| {
        let result = fut.await;
        let own = own(&result);
        let there = this.update(cx, |this, cx| then(this, result, cx));
        if let (Some(close), Some(client)) = (own.filter(|_| there.is_err()), client) {
            _ = client.request(close).await;
        }
    })
    .detach();
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnState {
    Connecting,
    Connected,
    Disconnected(String),
}

/// The agent and settings a person chose for a chat that hasn't begun.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Picked {
    pub harness: Option<HarnessId>,
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
    pub mode: Option<ModePick>,
}

/// A mode as it is asked for: its level, and the agent's own name for it if
/// it was picked by that.
type ModePick = (Option<PermissionMode>, Option<String>);

impl Picked {
    /// Another agent was picked: it comes with settings of its own.
    fn switch_agent(&mut self, harness: HarnessId) {
        *self = Self {
            harness: Some(harness),
            ..Default::default()
        };
    }

    /// What `new` needs to take over from `old`, one after the other (the
    /// agent sets the rest anew). What wasn't picked is as the new folder
    /// has it, but the agent may do no more there than the chat showed.
    fn steps(&self, old: &Thread, new: &Thread) -> Vec<Request> {
        let id = || new.id.clone();
        let mut out = Vec::new();
        // What was picked is for the agent it was picked with.
        let harness = self.harness.as_ref().unwrap_or(&old.harness);
        let another = *self != Self::default() && *harness != new.harness;
        if another {
            out.push(Request::SetThreadHarness {
                thread_id: id(),
                harness: harness.clone(),
                model: None,
                effort: None,
            });
        }
        // The one it has once these are done.
        let agent = Some(if another { harness } else { &new.harness }.clone());
        out.extend(self.model.clone().map(|model| Request::SetModel {
            thread_id: id(),
            model,
            agent: agent.clone(),
        }));
        out.extend(self.effort.clone().map(|effort| Request::SetEffort {
            thread_id: id(),
            effort,
            agent: agent.clone(),
        }));
        let there = (new.permission_mode, new.mode_id.clone());
        let same = old.harness == *if another { harness } else { &new.harness };
        let shown = (old.permission_mode, old.mode_id.clone().filter(|_| same));
        // One that says more than the chat does was changed in another window
        // since. It is still on its way to a chat where nobody picked one.
        let picked = self.mode.as_ref().map(|picked| {
            let is = match &picked.1 {
                Some(id) => old.mode_id.as_ref() == Some(id),
                None => old.mode_id.is_none() && old.permission_mode == picked.0,
            };
            match is || old.mode_open || freedom(picked) < freedom(&shown) {
                true => picked.clone(),
                false => shown.clone(),
            }
        });
        // An agent left to itself is held to nothing.
        let unheld = |t: &Thread| t.mode_open || t.permission_mode.is_none();
        let full = old.permission_mode == Some(PermissionMode::FullAccess);
        let lets_go = unheld(new) && !unheld(old) && !full;
        let mode = match picked {
            Some(picked) => Some(picked),
            // Nobody picked one, here or there: each agent has its own.
            None if old.mode_open && new.mode_open => None,
            None if lets_go || new.mode_unsure || freedom(&shown) < freedom(&there) => Some(shown),
            // The agent it was called that by is another one now.
            None if another => Some((there.0, None)),
            None => None,
        };
        if let Some((mode, name)) = mode.filter(|m| another || new.mode_open || *m != there) {
            out.push(Request::SetPermissionMode {
                thread_id: id(),
                mode,
                id: name,
                agent,
            });
        }
        out
    }
}

/// Whether a new chat may use `t` rather than another one: nothing is in it.
/// One that was set aside has settings that were picked for something else.
fn is_blank(t: &Thread, set_aside: &HashSet<ThreadId>) -> bool {
    t.status != ThreadStatus::Archived
        && t.parent.is_none()
        // The project's own chat, however new, is nobody's new thread.
        && !t.is_coordinator()
        && !t.is_started()
        && t.draft_text().is_none()
        && !set_aside.contains(&t.id)
}

/// The threads set aside that are written down: those there and those of this
/// window, the newest ones, without what is known to have begun since.
fn still_aside(
    mut all: Vec<ThreadId>,
    here: &HashSet<ThreadId>,
    begun: impl Fn(&ThreadId) -> bool,
) -> Vec<ThreadId> {
    const KEPT: usize = 200;
    all.extend(here.iter().cloned());
    all.retain(|id| !begun(id));
    // Their ids are in the order they were made.
    all.sort();
    all.dedup();
    all.split_off(all.len().saturating_sub(KEPT))
}

/// What opens a browser tab of another thread in `to`; nothing for one that
/// is empty or shows that its page couldn't be loaded.
fn same_page(page: &loft_protocol::PageInfo, to: &ThreadId) -> Option<Request> {
    let empty =
        ["", "about:blank"].contains(&page.url.as_str()) || page.url.starts_with("chrome-error:");
    (!empty).then(|| Request::PageOpen {
        thread_id: to.clone(),
        url: Some(page.url.clone()),
        width: page.width,
        height: page.height,
        scale: page.scale,
        tab: None,
        new_tab: true,
    })
}

/// How much a mode lets an agent do without asking, in order. Unset is asking,
/// and one that only its agent knows is the least.
fn freedom((level, name): &ModePick) -> u8 {
    match level {
        None if name.is_some() => 0,
        Some(PermissionMode::ReadOnly) => 0,
        None | Some(PermissionMode::AskAll) => 1,
        Some(PermissionMode::AcceptEdits) => 2,
        Some(PermissionMode::Auto) => 3,
        Some(PermissionMode::FullAccess) => 4,
    }
}

/// The chats of this computer's on the screen.
pub(crate) struct Shown {
    selected: Option<ThreadId>,
    layout: Vec<Vec<ThreadId>>,
}

pub struct AppStore {
    /// What was picked under the box of a chat with no message yet.
    pub picked: HashMap<ThreadId, Picked>,
    /// Running chats that another agent was picked for, until it goes on.
    choosing: HashMap<ThreadId, crate::picks_up::Choosing>,
    /// A chat was given another folder: what is typed in the first goes to
    /// the second, which took its place.
    pub moved: Option<(ThreadId, ThreadId)>,
    /// The daemon's browser, and setting one up.
    pub browser_setup: crate::browser_setup::BrowserState,
    pub(crate) agent_setups: crate::agent_setup::Setups,
    pub(crate) machines: crate::settings::machines::Machines,
    /// What is on the person's other machines.
    pub(crate) other_machines: crate::workspace::machines::OtherMachines,
    /// Blank threads left for another folder, or made for a move that didn't
    /// happen. No new chat uses them: they may have settings nobody picked
    /// for it.
    set_aside: HashSet<ThreadId>,
    /// The chats that were opened in this window (`store/closing.rs`).
    opened: Vec<ThreadId>,
    /// The chats' folder as it really is, once it is known.
    chats_really: std::cell::OnceCell<std::path::PathBuf>,
    runtime: crate::host::Runtime,
    paths: Paths,
    /// The SSH host whose Aere Agents this window shows; `None` for this
    /// computer's own.
    remote: Option<String>,
    /// No window shows it: it only follows what goes on ([`crate::keep_working`]).
    is_behind: bool,
    /// How the chats stood in the windows before it.
    stood_there: HashMap<ThreadId, Before>,
    /// Connection attempts that failed in a row (the wait before the next
    /// grows with them).
    failures: u32,
    /// On an SSH host: where Aere Agents keeps its data there, the user's
    /// home there, and its settings (asked for on connecting).
    there: Option<There>,
    client: Option<Client>,
    pub conn: ConnState,
    pub workspace: WorkspaceModel,
    ws_sub: Option<u64>,
    /// The daemon's thread list has arrived on this connection. Threads are
    /// only watched from then on: one remembered from last time may be gone.
    ws_ready: bool,
    /// Open thread views (subscribed).
    pub threads: HashMap<ThreadId, Entity<ThreadState>>,
    subs: HashMap<u64, ThreadId>,
    pub selected: Option<ThreadId>,
    /// Threads shown in this window: columns side by side, each a stack of
    /// panes top to bottom. The selected thread is the focused pane.
    pub layout: Vec<Vec<ThreadId>>,
    /// How many columns, and panes per column, fit (set by the window as
    /// it measures itself).
    pub max_cols: usize,
    pub max_rows: usize,
    /// Threads whose forks / spawned threads are folded in the sidebar (shared by every window, kept across
    /// launches).
    pub folded_threads: std::collections::HashSet<ThreadId>,
    /// Projects pinned to the top (sidebar and pickers), in pin order.
    pub pinned_projects: Vec<ProjectId>,
    chat_folders: named_projects::ChatFolders,
    /// What this window gave the engine to keep of its message boxes.
    drafts_under_way: drafts::UnderWay,
    work_folders: work_folders::WorkFolders,
    /// Threads pinned to the top of the sidebar, in pin order.
    pub pinned_threads: Vec<ThreadId>,
    /// The GitHub account `gh` is signed in to: `None` = not asked yet,
    /// `Some(None)` = asked, none (yet).
    pub github_login: Option<Option<String>>,
    /// The next thread selected goes into a new pane (not the focused one).
    next_in_new_pane: bool,
    pub(crate) selection_revision: u64,
    /// Commands an agent offers in a folder, asked without a session
    /// (Codex's skills), by (harness, folder, project): what one project may
    /// start in a folder, another one may not. `None` while asking.
    pub commands:
        HashMap<(String, String, ProjectId), Option<Vec<loft_protocol::SlashCommandInfo>>>,
    /// Harness for new threads (the last one the user picked).
    pub default_harness: HarnessId,
    /// It was asked once which one that is, of the chats there were.
    knows_last_agent: bool,
    /// The Automations page is showing in this window's main area (until
    /// a thread is picked).
    pub automations_open: bool,
    /// The requests' cards that take no press yet.
    pub requests_just_came: std::rc::Rc<std::cell::RefCell<crate::just_came::JustCame>>,
    /// Changes of agents' that are being undone, by a press on their line.
    pub(crate) undoing: HashSet<String>,
    /// The Needs-Attention Inbox page is showing in this window's main area.
    pub inbox_open: bool,
    /// The Kanban Board page is showing in this window's main area.
    pub board_open: bool,
    /// The page with what was made in all projects is showing in this window's main area.
    pub artifacts_open: bool,
    /// What this window's chats have cards of.
    pub(crate) made: Option<Entity<crate::project::made::Made>>,
    /// Each project's actions (`.aere-agents/config.toml`) as last read.
    pub(crate) actions: crate::actions::ActionCache,
    /// Messages the daemon didn't take (it couldn't be reached, say), for
    /// the composer to take back so nothing typed is lost.
    pub unsent: HashMap<ThreadId, Vec<Outgoing>>,
    /// A fork is being prepared (worktree and inherited context).
    forking: bool,
    /// Threads with something in them that nobody has seen, but those on this
    /// window's screen (`store/unread.rs`).
    pub unread: std::collections::HashSet<ThreadId>,
    /// The threads open beside their project's coordinator.
    pub(crate) beside: crate::project::thread_panel::Beside,
    /// What this window closed, to open it again.
    closed: closing::Closed,
    deleting: deleting::Deleting,
    unheard: notices::Unheard,
    /// Inbox items explicitly marked read: thread id -> attention stamp at the
    /// time it was marked read. If the thread updates later, it reappears.
    pub inbox_read: HashMap<ThreadId, i64>,
    /// Model pickers' options per harness (`ListModels`).
    pub models: HashMap<HarnessId, Vec<loft_protocol::ModelInfo>>,
    /// The modes each harness offers, from the same answers.
    pub modes: HashMap<HarnessId, Vec<loft_protocol::ModeInfo>>,
    /// Why the last `ListModels` for a harness failed.
    pub(crate) model_errors: HashMap<HarnessId, String>,
    /// Harnesses with an in-flight `ListModels` request (value = generation).
    models_loading: HashMap<HarnessId, u64>,
    models_req_gen: u64,
    /// The last time each agent's models were asked for.
    models_asked: HashMap<HarnessId, u64>,
    /// Agents whose models may be others by now: the engine was away.
    models_old: std::collections::HashSet<HarnessId>,
    /// Harnesses the person explicitly signed out of in this session (suppresses
    /// background model/limit re-probes until sign-in or an explicit refresh).
    pub(crate) signed_out_explicitly: std::collections::HashSet<HarnessId>,
    /// Per-harness identity generation bumped on sign-out, sign-in, account
    /// switch, or own-key change so stale async replies are discarded.
    auth_gen: HashMap<HarnessId, u64>,
    /// Last observed account identifier per harness (detects same-harness
    /// account switches even when `signed_in` stays `true`).
    observed_account: HashMap<HarnessId, Option<String>>,
    /// Cached plan limits per harness for the header's concentric twin rings.
    pub(crate) plan_limits: HashMap<HarnessId, Vec<crate::info_cards::Limit>>,
    /// Monotonic per-harness request sequence for `Request::PlanLimits`.
    plan_limits_seq: HashMap<HarnessId, u64>,
    /// Per-harness in-flight `PlanLimits` request sequence (cleared on any reply
    /// that still owns the slot, including errors and unexpected responses).
    plan_limits_inflight: HashMap<HarnessId, u64>,
    /// Monotonic per-harness request sequence for `Request::ProbeHarness`.
    probe_seq: HashMap<HarnessId, u64>,
    /// Which `auth_gen` was already auto-fetched for the header ring.
    plan_limits_fetched_gen: HashMap<HarnessId, u64>,
    /// Single one-shot timer scheduled for the earliest upcoming `resets_at_ms`
    /// across cached plan limits (zero idle polling).
    plan_limits_reset_task: Option<gpui_kit::Task<()>>,
    /// Known project artifacts keyed by `ProjectId` (for validating `aN` chips).
    pub(crate) project_artifacts: HashMap<ProjectId, Vec<loft_protocol::ArtifactInfo>>,
    project_artifacts_loading: std::collections::HashSet<ProjectId>,
    /// Per-project generation counter bumped on every `ArtifactsChanged` invalidation
    /// so obsolete `ListArtifacts` responses cannot restore stale entries.
    project_artifacts_gen: HashMap<ProjectId, u64>,
    /// Chats where something else pays than their agent's models say.
    chat_pays: HashMap<HarnessId, std::collections::BTreeMap<ThreadId, Option<loft_protocol::Pay>>>,
    /// Installed CLIs (`ProbeHarness`).
    pub harness_status: HashMap<HarnessId, loft_protocol::HarnessStatus>,
    /// The pull requests that answers name.
    pub(crate) pulls: crate::named::Pulls,
    /// Answers in the engine's place.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) stand_in: Option<StandIn>,
    /// Agents whose CLI is being updated now (`UpdateHarness`).
    pub updating_harnesses: std::collections::HashSet<HarnessId>,
    /// Worktrees and branches no active thread works in (Settings ▸
    /// Worktrees); `None` until asked, or while asking.
    pub worktree_leftovers: Option<Vec<loft_protocol::WorktreeLeftover>>,
    /// Each project's branches (`ListBranches`), for worktree bases.
    pub branches: HashMap<ProjectId, loft_protocol::BranchList>,
    branches_loading: std::collections::HashSet<ProjectId>,
    /// Agents switched off in Settings (hidden from pickers).
    pub disabled_agents: std::collections::HashSet<String>,
    /// What new threads of each of our own agents are set to start in
    /// (`default_permission_mode`); `None`: what the agent does by itself.
    pub usual_modes: HashMap<String, Option<loft_protocol::PermissionMode>>,
    /// User-defined `[[harness.acp]]` agents from `config.toml`.
    pub custom_acp: Vec<loft_config::CustomAcpConfig>,
    /// Cached Prompt Library templates per project (for inline `/` completion).
    pub prompts: HashMap<Option<ProjectId>, Vec<loft_protocol::PromptTemplate>>,
    prompts_loading: std::collections::HashSet<Option<ProjectId>>,
    /// `[browser]` in the settings (search engine, home page), kept
    /// current as the settings change.
    pub browser: loft_config::BrowserConfig,
    /// `[threads]` in the settings (compacting idle threads), kept current.
    pub threads_config: loft_config::ThreadsConfig,
    /// The agent that is asked for a name of each new chat (`[titles]` in the settings); "thread" is the chat's own.
    pub names_come_from: Option<String>,
    /// `[worktrees]` in the settings (cleaning up merged worktrees), kept
    /// current.
    pub worktrees_config: loft_config::WorktreeConfig,
    /// `[voice]` in the settings (dictation), kept current.
    pub voice: loft_config::VoiceConfig,
    /// Models left out of the pickers, per agent.
    pub hidden_models: HashMap<String, Vec<String>>,
    /// Terminal panes fed by `Topic::Terminal` subscriptions.
    terminals: HashMap<TerminalId, WeakEntity<TerminalPane>>,
    terminal_subs: HashMap<u64, TerminalId>,
    /// Pages of the daemon's browser being shown, and their subscriptions.
    pages: HashMap<loft_protocol::PageId, WeakEntity<crate::panel::page::PageView>>,
    page_subs: HashMap<u64, loft_protocol::PageId>,
    /// Device panels watching the list of simulators and emulators or one
    /// of them (ADR-0020), and their subscriptions (none while away).
    device_watch: Vec<DeviceWatch>,
    /// Each thread's Device tabs in this window: the device each shows and
    /// its name (kept in the session, so a restart shows them again).
    pub device_tabs: HashMap<ThreadId, Vec<crate::panel::device_tabs::DeviceTab>>,
    /// Every device's name, as the daemon's list last said.
    pub device_names: HashMap<loft_protocol::DeviceId, String>,
    /// Daemon pid of the current connection: a new pid means the daemon
    /// restarted and its PTYs are gone.
    daemon_pid: Option<u32>,
    /// Cached `config.toml` stamp, tracked independently of `themes_stamp` so
    /// in-app Settings saves never swallow external theme file edits.
    config_stamp: FileStamp,
    /// Sorted `(filename, stamp)` entries for `themes/`, catching edits,
    /// additions, and deletions even when the newest mtime does not increase.
    themes_stamp: ThemesStamp,
    /// Event-driven OS file watcher task for live config/theme reload (zero idle polling).
    #[cfg(not(target_arch = "wasm32"))]
    settings_watcher: Option<gpui_kit::Task<()>>,
    /// Six-hour CLI release probe task, dropped immediately when the window closes.
    probe_harnesses_task: Option<gpui_kit::Task<()>>,
}

/// A Device panel watching a device topic, and the subscription that
/// carries it.
struct DeviceWatch {
    topic: Topic,
    view: WeakEntity<crate::panel::device::DeviceView>,
    sub: Option<u64>,
}

/// Where things are on the SSH host a window shows.
struct There {
    paths: Paths,
    user_home: std::path::PathBuf,
    config: loft_config::Config,
}

#[cfg(not(target_arch = "wasm32"))]
type FileStamp = (Option<web_time::SystemTime>, Option<u64>);

#[cfg(target_arch = "wasm32")]
type FileStamp = Option<u64>;

type ThemesStamp = Vec<(std::ffi::OsString, FileStamp)>;

/// File metadata stamp for change detection without calling `SystemTime::now()`.
#[cfg(not(target_arch = "wasm32"))]
fn file_stamp(path: &std::path::Path) -> FileStamp {
    match std::fs::metadata(path) {
        Ok(meta) => (meta.modified().ok(), Some(meta.len())),
        Err(_) => (None, None),
    }
}

#[cfg(target_arch = "wasm32")]
fn file_stamp(path: &std::path::Path) -> FileStamp {
    use std::hash::{Hash as _, Hasher as _};
    let mtime = crate::host::modified(path)?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{mtime:?}").hash(&mut hasher);
    Some(hasher.finish())
}

/// Snapshot of every file in `themes/` (sorted by name) so edits, additions,
/// and deletions are all detected even if the maximum mtime stays unchanged.
fn themes_stamp(paths: &Paths) -> ThemesStamp {
    let mut entries: ThemesStamp = crate::host::list_files(&paths.themes_dir())
        .into_iter()
        .filter_map(|file| {
            let name = file.file_name()?.to_os_string();
            Some((name, file_stamp(&file)))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

/// Whether a filesystem notification for `event_paths` may affect `config.toml`
/// or `themes/` (including creating or replacing the `themes/` directory itself),
/// while ignoring unrelated DB/WAL writes in `private/` and other files in `home/`.
#[cfg(not(target_arch = "wasm32"))]
fn should_reload_for_paths(
    event_paths: &[std::path::PathBuf],
    home_dir: &std::path::Path,
    home_dir_canon: &std::path::Path,
    config_file: &std::path::Path,
    themes_dir: &std::path::Path,
    themes_dir_canon: &std::path::Path,
) -> (bool, bool) {
    if event_paths.is_empty() {
        return (true, true);
    }
    let config_name = config_file.file_name();
    let themes_name = themes_dir.file_name();
    let mut reload = false;
    let mut rewatch_themes = false;
    for path in event_paths {
        let p = path.as_path();
        let is_themes_dir = p == themes_dir
            || p == themes_dir_canon
            || (themes_name.is_some()
                && p.file_name() == themes_name
                && p.parent()
                    .is_some_and(|parent| parent == home_dir || parent == home_dir_canon));
        if is_themes_dir {
            reload = true;
            rewatch_themes = true;
        } else if p == config_file
            || (config_name.is_some() && p.file_name() == config_name)
            || p.starts_with(themes_dir)
            || p.starts_with(themes_dir_canon)
        {
            reload = true;
        }
    }
    (reload, rewatch_themes)
}

#[cfg(not(target_arch = "wasm32"))]
struct SettingsWatcher {
    watcher: notify::RecommendedWatcher,
    themes_dir: std::path::PathBuf,
    rewatch_themes: std::sync::Arc<std::sync::atomic::AtomicBool>,
    themes_watched: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl SettingsWatcher {
    fn start(paths: &Paths) -> Option<(Self, tokio::sync::mpsc::Receiver<()>)> {
        use notify::{
            Config as NotifyConfig, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
        };
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let home_dir = paths.home.clone();
        let home_dir_canon =
            loft_config::canonicalize(&home_dir).unwrap_or_else(|_| home_dir.clone());
        let config_file = paths.config_file();
        let themes_dir = paths.themes_dir();
        let themes_dir_canon = loft_config::canonicalize(&themes_dir).unwrap_or_else(|_| {
            themes_dir
                .file_name()
                .map(|name| home_dir_canon.join(name))
                .unwrap_or_else(|| themes_dir.clone())
        });
        let (tx, rx) = tokio::sync::mpsc::channel::<()>(1);
        let rewatch_themes = Arc::new(AtomicBool::new(false));
        let rewatch_flag = rewatch_themes.clone();
        let watched_home = home_dir.clone();
        let watched_config = config_file.clone();
        let watched_themes = themes_dir.clone();
        let mut watcher = match RecommendedWatcher::new(
            move |res: notify::Result<notify::Event>| {
                let Ok(event) = res else { return };
                let changed = event.need_rescan()
                    || matches!(
                        event.kind,
                        EventKind::Any
                            | EventKind::Create(_)
                            | EventKind::Modify(_)
                            | EventKind::Remove(_)
                    );
                if !changed {
                    return;
                }
                let (reload, rewatch) = if event.need_rescan() {
                    (true, true)
                } else {
                    should_reload_for_paths(
                        &event.paths,
                        &watched_home,
                        &home_dir_canon,
                        &watched_config,
                        &watched_themes,
                        &themes_dir_canon,
                    )
                };
                if rewatch {
                    rewatch_flag.store(true, Ordering::Release);
                }
                if reload {
                    let _ = tx.try_send(());
                }
            },
            NotifyConfig::default().with_follow_symlinks(false),
        ) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!("settings file watcher unavailable: {err:#}");
                return None;
            }
        };
        let mut watch_dirs = Vec::new();
        if home_dir.exists() {
            watch_dirs.push(home_dir);
        }
        if let Some(dir) = config_file.parent()
            && dir.exists()
            && !watch_dirs.iter().any(|d| d.as_path() == dir)
        {
            watch_dirs.push(dir.to_path_buf());
        }
        let mut watching_any = false;
        for dir in watch_dirs {
            match watcher.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => watching_any = true,
                Err(err) => {
                    tracing::warn!(path = %dir.display(), "couldn't watch settings dir: {err:#}")
                }
            }
        }
        let mut themes_watched = false;
        if themes_dir.exists() {
            match watcher.watch(&themes_dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    watching_any = true;
                    themes_watched = true;
                }
                Err(err) => {
                    tracing::warn!(path = %themes_dir.display(), "couldn't watch themes dir: {err:#}")
                }
            }
        }
        watching_any.then_some((
            Self {
                watcher,
                themes_dir,
                rewatch_themes,
                themes_watched,
            },
            rx,
        ))
    }

    fn sync_themes_watch(&mut self) {
        use notify::{RecursiveMode, Watcher};
        use std::sync::atomic::Ordering;

        if self.rewatch_themes.swap(false, Ordering::AcqRel)
            || (!self.themes_watched && self.themes_dir.exists())
        {
            let _ = self.watcher.unwatch(&self.themes_dir);
            self.themes_watched = self.themes_dir.exists()
                && self
                    .watcher
                    .watch(&self.themes_dir, RecursiveMode::NonRecursive)
                    .is_ok();
        } else if self.themes_watched && !self.themes_dir.exists() {
            let _ = self.watcher.unwatch(&self.themes_dir);
            self.themes_watched = false;
        }
    }
}

/// Whether a thread that changed from one status to another has come to an
/// end the person hears of: `before` says too whether it was put away then,
/// `after` whether a limit stopped it.
fn has_finished(
    before: Option<(loft_protocol::ThreadStatus, bool)>,
    after: (loft_protocol::ThreadStatus, bool),
) -> bool {
    use loft_protocol::ThreadStatus::*;
    // One that a limit stopped goes on by itself, or fails a little later.
    // So does one whose turn failed while something ran in the background.
    // But one that was put away failed long ago, and is only opened again.
    match (before, after) {
        (Some((Running | WaitingApproval, _)), (Idle, limited)) => !limited,
        (Some((Running | WaitingApproval, _)), (Error, _)) => true,
        (Some((Idle, was_resolved)), (Error, _)) => !was_resolved,
        _ => false,
    }
}

impl AppStore {
    pub fn new(
        runtime: crate::host::Runtime,
        paths: Paths,
        remote: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::unconnected(runtime, paths, remote, cx);
        this.connect(cx);
        this.watch_settings(cx);
        // The pictures' line to another computer goes with its last window: as long as it is up, the engine there counts a window.
        #[cfg(not(target_arch = "wasm32"))]
        cx.on_release(|store, cx| {
            if let Some(host) = &store.remote
                && !crate::windows::is_open_on(host, cx)
            {
                crate::host::set_remote_client(host, None);
            }
        })
        .detach();
        // Agents' new releases: the daemon asks npm or Homebrew at most
        // every six hours, so a long-open window asks it that often too,
        // resting while no window is open.
        this.probe_harnesses_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(6 * 60 * 60))
                    .await;
                crate::windows::until_open(cx).await;
                if this
                    .update(cx, |store, cx| store.probe_harnesses(cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        this
    }

    /// For the time without a window: it shows no chat and looks for no agents. (It follows a chat that waits for the person, to say what
    /// it asks.) `stood`: how the chats did in the windows, so that what changes before it hears anything is told too.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn behind(
        runtime: crate::host::Runtime,
        paths: Paths,
        stood: HashMap<ThreadId, Before>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::unconnected(runtime, paths, None, cx);
        this.is_behind = true;
        this.stood_there = stood;
        this.connect(cx);
        this
    }

    /// Without a daemon, and without looking for one.
    pub(crate) fn unconnected(
        runtime: crate::host::Runtime,
        paths: Paths,
        remote: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let set_aside = load_list::<ThreadId>(&paths, "set_aside");
        let folded_threads = load_folded_threads(&paths);
        let pinned_projects = load_list::<ProjectId>(&paths, "pinned_projects");
        let pinned_threads = load_list::<ThreadId>(&paths, "pinned_threads");
        let inbox_read = load_inbox_read(&paths);
        let chat_folders = named_projects::ChatFolders::load(&paths, remote.is_some());
        let mut this = Self {
            runtime,
            paths,
            remote,
            is_behind: false,
            stood_there: HashMap::new(),
            failures: 0,
            there: None,
            client: None,
            conn: ConnState::Connecting,
            workspace: WorkspaceModel::default(),
            ws_sub: None,
            drafts_under_way: Default::default(),
            ws_ready: false,
            threads: HashMap::new(),
            subs: HashMap::new(),
            selected: None,
            layout: Vec::new(),
            max_cols: 4,
            max_rows: 2,
            folded_threads,
            pinned_projects,
            chat_folders,
            work_folders: Default::default(),
            pinned_threads,
            github_login: None,
            next_in_new_pane: false,
            selection_revision: 0,
            commands: HashMap::new(),
            default_harness: HarnessId::claude(),
            knows_last_agent: false,
            picked: HashMap::new(),
            choosing: HashMap::new(),
            moved: None,
            browser_setup: Default::default(),
            agent_setups: Default::default(),
            machines: Default::default(),
            other_machines: Default::default(),
            set_aside: set_aside.into_iter().collect(),
            opened: Vec::new(),
            chats_really: Default::default(),
            automations_open: false,
            requests_just_came: Default::default(),
            undoing: HashSet::new(),
            inbox_open: false,
            board_open: false,
            artifacts_open: false,
            made: None,
            actions: Default::default(),
            unsent: HashMap::new(),
            forking: false,
            unread: Default::default(),
            beside: Default::default(),
            closed: Default::default(),
            deleting: Default::default(),
            unheard: Default::default(),
            inbox_read,
            models: HashMap::new(),
            modes: HashMap::new(),
            model_errors: HashMap::new(),
            models_loading: HashMap::new(),
            models_req_gen: 0,
            models_asked: HashMap::new(),
            models_old: Default::default(),
            signed_out_explicitly: Default::default(),
            auth_gen: HashMap::new(),
            observed_account: HashMap::new(),
            plan_limits: HashMap::new(),
            plan_limits_seq: HashMap::new(),
            plan_limits_inflight: HashMap::new(),
            probe_seq: HashMap::new(),
            plan_limits_fetched_gen: HashMap::new(),
            plan_limits_reset_task: None,
            project_artifacts: HashMap::new(),
            project_artifacts_loading: Default::default(),
            project_artifacts_gen: HashMap::new(),
            chat_pays: HashMap::new(),
            harness_status: HashMap::new(),
            pulls: Default::default(),
            #[cfg(all(test, feature = "test-support"))]
            stand_in: None,
            updating_harnesses: Default::default(),
            worktree_leftovers: None,
            branches: HashMap::new(),
            branches_loading: Default::default(),
            disabled_agents: Default::default(),
            usual_modes: HashMap::new(),
            custom_acp: Vec::new(),
            prompts: HashMap::new(),
            prompts_loading: Default::default(),
            browser: Default::default(),
            threads_config: Default::default(),
            names_come_from: None,
            worktrees_config: Default::default(),
            voice: Default::default(),
            hidden_models: HashMap::new(),
            terminals: HashMap::new(),
            terminal_subs: HashMap::new(),
            pages: HashMap::new(),
            page_subs: HashMap::new(),
            device_watch: Vec::new(),
            device_tabs: HashMap::new(),
            device_names: HashMap::new(),
            daemon_pid: None,
            config_stamp: Default::default(),
            themes_stamp: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            settings_watcher: None,
            probe_harnesses_task: None,
        };
        this.config_stamp = file_stamp(&this.paths.config_file());
        this.themes_stamp = themes_stamp(&this.paths);
        this.reload_agent_prefs(cx);
        this
    }

    /// Watch `config.toml` and `themes/` (plus `home/` so creating or replacing
    /// `themes/` registers cleanly) using the OS event-driven filesystem watcher
    /// (FSEvents / inotify / ReadDirectoryChangesW) with zero idle polling.
    #[cfg(not(target_arch = "wasm32"))]
    fn watch_settings(&mut self, cx: &mut Context<Self>) {
        // GPUI's deterministic `TestScheduler` rejects wakeups from external OS
        // threads (like notify's FSEvents loop), so tests attach a channel or
        // exercise `SettingsWatcher::start` directly.
        if self.is_behind || self.remote.is_some() || cfg!(all(test, feature = "test-support")) {
            return;
        }
        let Some((watcher, rx)) = SettingsWatcher::start(&self.paths) else {
            return;
        };
        self.attach_settings_watcher(Some(watcher), rx, cx);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn attach_settings_watcher(
        &mut self,
        mut watcher: Option<SettingsWatcher>,
        mut rx: tokio::sync::mpsc::Receiver<()>,
        cx: &mut Context<Self>,
    ) {
        // Keep `watcher` alive inside the task; dropping `AppStore` drops the
        // task and immediately releases the OS watcher handle.
        self.settings_watcher = Some(cx.spawn(async move |this, cx| {
            while rx.recv().await.is_some() {
                if let Some(watcher) = watcher.as_mut() {
                    watcher.sync_themes_watch();
                }
                crate::windows::until_open(cx).await;
                let alive = this.update(cx, |store, cx| {
                    store.reload_settings_if_changed(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    #[cfg(target_arch = "wasm32")]
    fn watch_settings(&mut self, _cx: &mut Context<Self>) {}

    /// Settings can change outside the app (an agent, an editor): check
    /// `config.toml` and `themes/` separately so saving a setting never
    /// swallows a pending external theme edit or deletion.
    pub(crate) fn reload_settings_if_changed(&mut self, cx: &mut Context<Self>) {
        if self.is_behind || self.remote.is_some() {
            return;
        }
        let config_now = file_stamp(&self.paths.config_file());
        let themes_now = themes_stamp(&self.paths);
        let config_changed = config_now != self.config_stamp;
        let themes_changed = themes_now != self.themes_stamp;
        if !config_changed && !themes_changed {
            return;
        }
        self.config_stamp = config_now;
        self.themes_stamp = themes_now;
        if config_changed {
            crate::theme::reload_if_changed(cx);
            self.reload_agent_prefs(cx);
        }
        if themes_changed {
            crate::theme::apply(cx);
        }
        cx.notify();
        // After the store's update: an open settings view reads the store,
        // which it can't while the store is being updated.
        cx.defer(crate::settings::refresh);
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.conn = ConnState::Connecting;
        cx.notify();
        // (Tests play the engine themselves.)
        if cfg!(all(test, feature = "test-support")) {
            return;
        }
        let connecting = crate::host::connect(
            self.runtime.clone(),
            self.paths.clone(),
            self.remote.clone(),
            BUILD,
            self.is_behind.then_some(match self.daemon_pid {
                None => crate::host::Behind::First,
                Some(_) => crate::host::Behind::Again,
            }),
        );
        cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| match connecting.await {
                Ok((client, rx)) => {
                    let ok = this
                        .update(cx, |store, cx| store.on_connected(client, cx))
                        .is_ok();
                    if ok {
                        pump(this, rx, cx).await;
                    }
                }
                Err(err) => {
                    tracing::error!("connect failed: {err:#}");
                    let Ok(Some(wait)) = this.update(cx, |store, cx| {
                        store.conn = ConnState::Disconnected(format!("{err:#}"));
                        store.failures += 1;
                        cx.notify();
                        if store.finds_no_engine() {
                            return None;
                        }
                        // Another computer may be asleep or offline: try
                        // less often the longer it stays away.
                        Some(match store.remote {
                            Some(_) => Duration::from_secs(2u64.pow(store.failures.min(5)).min(30)),
                            None => Duration::from_secs(2),
                        })
                    }) else {
                        return;
                    };
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |store, cx| {
                        // Unless "Try again" already did.
                        if matches!(store.conn, ConnState::Disconnected(_)) {
                            store.connect(cx)
                        }
                    });
                }
            },
        )
        .detach();
    }

    /// It stands in for the windows, and no engine runs here: none is started for that.
    pub(crate) fn finds_no_engine(&self) -> bool {
        let is_down = matches!(self.conn, ConnState::Disconnected(_));
        self.is_behind && self.daemon_pid.is_none() && is_down
    }

    fn on_connected(&mut self, client: Client, cx: &mut Context<Self>) {
        tracing::info!(daemon = %client.welcome().daemon_build, pid = client.welcome().daemon_pid, "connected");
        self.conn = ConnState::Connected;
        self.failures = 0;
        // Open threads are watched once the thread list is in (see
        // `on_workspace_snapshot`).
        self.subs.clear();
        self.ws_ready = false;
        self.ws_sub = Some(client.subscribe(Topic::Workspace));
        let pid = client.welcome().daemon_pid;
        let restarted = self.daemon_pid.is_some_and(|old| old != pid);
        self.daemon_pid = Some(pid);
        self.terminal_subs.clear();
        self.terminals.retain(|_, pane| pane.upgrade().is_some());
        let terminals = std::mem::take(&mut self.terminals);
        crate::host::set_client(Some(client.clone()));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(host) = &self.remote {
            crate::host::set_remote_client(host, Some(client.clone()));
        }
        if self.remote.is_some() {
            self.ask_where_things_are_there(&client, cx);
        }
        self.client = Some(client);
        self.tell_in_front(crate::windows::is_in_front(cx));
        if self.is_behind {
            self.follow_machines();
            cx.notify();
            return;
        }
        self.browser_after_reconnect(cx);
        self.follow_agent_setups();
        self.follow_machines();
        self.follow_other_machines(cx);
        self.models_loading.clear();
        self.models_old = self.models.keys().cloned().collect();
        // Let the workspace and selected thread paint first before kicking off
        // CLI probes and model queries (each spawns agent subprocesses).
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = this.update(cx, |store, cx| {
                if matches!(store.conn, ConnState::Connected) {
                    store.probe_harnesses(cx);
                }
            });
        })
        .detach();
        // Pages: the ones the daemon still has are watched again; after a
        // restart its browser is gone, and each view opens a new page.
        self.page_subs.clear();
        self.pages.retain(|_, view| view.upgrade().is_some());
        let pages_allowed = self.pages_allowed();
        for (id, view) in std::mem::take(&mut self.pages) {
            if restarted {
                let _ = view.update(cx, |v, cx| v.on_lost(cx));
            } else if pages_allowed {
                self.subscribe_page(id, view);
            } else {
                // A browser session whose browser was turned off: the page
                // lives on in the daemon, and a later connection that may
                // use it picks it up again here.
                self.pages.insert(id, view);
            }
        }
        // Devices outlive their viewers' connections: watch them again.
        self.device_watch.retain(|w| w.view.upgrade().is_some());
        if let Some(client) = &self.client {
            for watch in &mut self.device_watch {
                watch.sub = pages_allowed.then(|| client.subscribe(watch.topic.clone()));
            }
        }
        let allowed = self.terminals_allowed();
        for (id, pane) in terminals {
            if restarted {
                // The old PTY died with the daemon; the pane opens a new one.
                let _ = pane.update(cx, |p, cx| p.on_lost(cx));
            } else if allowed {
                self.subscribe_terminal(id, pane, cx);
            } else {
                // A browser session whose terminals were turned off: the
                // shell lives on in the daemon, and a later connection that
                // may use it picks it up again here.
                self.terminals.insert(id, pane);
            }
        }
        cx.notify();
    }

    /// A model's name as the agent lists it (`gpt-6.1-sol` → its display
    /// name), else a tidied id.
    pub fn model_display(&self, harness: &HarnessId, model: &str) -> String {
        self.models
            .get(harness)
            .and_then(|list| {
                list.iter()
                    .find(|k| k.id == model || k.resolved_id.as_deref() == Some(model))
            })
            .map(|k| k.display_name.clone())
            .unwrap_or_else(|| crate::workspace::pretty_model(model))
    }

    /// The modes `thread`'s agent offers: in its own conversation, if it said
    /// so there, else anywhere.
    pub fn modes_of<'a>(
        &'a self,
        thread: &'a loft_protocol::Thread,
    ) -> &'a [loft_protocol::ModeInfo] {
        let own = thread.harness_sessions.get(thread.harness.as_str());
        own.map(|own| &own.modes)
            .filter(|modes| !modes.is_empty())
            .or_else(|| self.modes.get(&thread.harness))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Whether `harness`'s models are currently being fetched.
    pub fn is_models_loading(&self, harness: &HarnessId) -> bool {
        self.models_loading.contains_key(harness)
    }

    /// Fetch `harness`'s models unless they're already here. Centrally gated
    /// while explicitly signed out so no picker or settings caller spawns a
    /// fetch behind a sign-out.
    pub fn ensure_models(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        if self.signed_out_explicitly.contains(&harness) {
            return;
        }
        if !self.models.get(&harness).is_some_and(|m| !m.is_empty()) {
            self.fetch_models(harness, cx);
        } else if self.models_old.remove(&harness) {
            self.models_changed(harness, cx);
        }
    }

    /// The engine knows other models of `harness`, or that something else
    /// pays for them. Nobody asked, so nothing says that they are loading.
    fn models_changed(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        if self.signed_out_explicitly.contains(&harness)
            || (!self.models.contains_key(&harness) && !self.models_loading.contains_key(&harness))
        {
            // Explicitly signed out, or nobody looked at them.
            return;
        }
        self.models_req_gen += 1;
        let seq = self.models_req_gen;
        let expected_gen = self.auth_gen_of(&harness);
        self.models_asked.insert(harness.clone(), seq);
        let body = Request::ListModels {
            harness: harness.clone(),
            refresh: false,
        };
        self.request_result(body, cx, move |store, result, cx| {
            if store.auth_gen_of(&harness) != expected_gen
                || store.signed_out_explicitly.contains(&harness)
            {
                return;
            }
            if store.models_asked.get(&harness) == Some(&seq)
                && let Ok(Response::Models {
                    models,
                    modes,
                    chats,
                }) = result
            {
                store.models_said(harness, models, modes, chats);
                cx.notify();
            }
        });
    }

    fn models_said(
        &mut self,
        harness: HarnessId,
        models: Vec<loft_protocol::ModelInfo>,
        modes: Vec<loft_protocol::ModeInfo>,
        chats: std::collections::BTreeMap<ThreadId, Option<loft_protocol::Pay>>,
    ) {
        self.modes.insert(harness.clone(), modes);
        self.chat_pays.insert(harness.clone(), chats);
        self.models.insert(harness, models);
    }

    /// What `thread`'s own session said pays for it, if that is something
    /// else than its agent's models say. The inner `None`: it isn't known.
    pub(crate) fn chat_pay(
        &self,
        thread: &ThreadId,
        harness: &HarnessId,
    ) -> Option<Option<&loft_protocol::Pay>> {
        let chats = self.chat_pays.get(harness)?;
        chats.get(thread).map(Option::as_ref)
    }

    /// What pays for `thread`, with the model it is on.
    pub(crate) fn pay_of(&self, thread: &loft_protocol::Thread) -> Option<&loft_protocol::Pay> {
        if let Some(own) = self.chat_pay(&thread.id, &thread.harness) {
            return own;
        }
        let models = self.models.get(&thread.harness)?;
        let used = models
            .iter()
            .find(|m| crate::model_picker::is_current(m, thread.model.as_deref()));
        match used {
            Some(model) => model.pay.as_ref(),
            // One that isn't listed, where that makes no difference.
            None => {
                let first = models.first()?.pay.as_ref();
                let is_one = models
                    .iter()
                    .all(|m| m.group.is_none() && m.pay.as_ref() == first);
                first.filter(|_| is_one)
            }
        }
    }

    /// Current identity generation for `harness`.
    pub(crate) fn auth_gen_of(&self, harness: &HarnessId) -> u64 {
        self.auth_gen.get(harness).copied().unwrap_or(0)
    }

    /// Bumps `harness`'s identity generation and atomically invalidates cached
    /// model/limit data and in-flight request slots (`models_loading`,
    /// `plan_limits_inflight`, `probe_seq`) so stale replies can neither
    /// overwrite newer state nor strand a loading slot.
    pub(crate) fn bump_auth_gen(&mut self, harness: &HarnessId) -> u64 {
        let next = self.auth_gen_of(harness).wrapping_add(1);
        self.auth_gen.insert(harness.clone(), next);
        let next_seq = self
            .plan_limits_seq
            .get(harness)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.plan_limits_seq.insert(harness.clone(), next_seq);
        self.plan_limits_inflight.remove(harness);
        self.plan_limits_fetched_gen.remove(harness);
        self.plan_limits.remove(harness);
        self.models_req_gen += 1;
        self.models.remove(harness);
        self.modes.remove(harness);
        self.chat_pays.remove(harness);
        self.model_errors.remove(harness);
        self.models_loading.remove(harness);
        self.models_asked.remove(harness);
        self.models_old.remove(harness);
        let next_probe = self
            .probe_seq
            .get(harness)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.probe_seq.insert(harness.clone(), next_probe);
        next
    }

    /// Allocates a monotonic `PlanLimits` request sequence for `harness`.
    pub(crate) fn next_plan_limits_seq(&mut self, harness: &HarnessId) -> u64 {
        let next = self
            .plan_limits_seq
            .get(harness)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.plan_limits_seq.insert(harness.clone(), next);
        next
    }

    /// Whether `(expected_gen, seq)` is still the current accepted slot for
    /// `harness`'s `PlanLimits` response.
    pub(crate) fn is_current_plan_limits(
        &self,
        harness: &HarnessId,
        expected_gen: u64,
        seq: u64,
    ) -> bool {
        !self.signed_out_explicitly.contains(harness)
            && self.auth_gen_of(harness) == expected_gen
            && self.plan_limits_seq.get(harness) == Some(&seq)
    }

    /// Invalidate cached models, modes, and chat pay metadata for `harness`.
    /// When `refetch` is true and the harness wasn't explicitly signed out,
    /// triggers a fresh model query.
    pub(crate) fn invalidate_models(
        &mut self,
        harness: &HarnessId,
        refetch: bool,
        cx: &mut Context<Self>,
    ) {
        self.models_req_gen += 1;
        self.models.remove(harness);
        self.modes.remove(harness);
        self.chat_pays.remove(harness);
        self.model_errors.remove(harness);
        self.models_loading.remove(harness);
        self.models_asked.remove(harness);
        self.models_old.remove(harness);
        if refetch && !self.signed_out_explicitly.contains(harness) {
            self.fetch_models_inner(harness.clone(), true, cx);
        } else {
            cx.notify();
        }
    }

    /// Cached plan limits for `harness` (empty if none have been reported yet).
    pub(crate) fn plan_limits_for(&self, harness: &HarnessId) -> &[crate::info_cards::Limit] {
        self.plan_limits.get(harness).map_or(&[], Vec::as_slice)
    }

    /// Store plan limits for `harness` only if `(expected_gen, seq)` matches
    /// the current auth generation and request sequence, then reschedule the
    /// single one-shot reset refresh timer.
    pub(crate) fn set_plan_limits_checked(
        &mut self,
        harness: HarnessId,
        expected_gen: u64,
        seq: u64,
        limits: Vec<crate::info_cards::Limit>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_current_plan_limits(&harness, expected_gen, seq) {
            return false;
        }
        if self.plan_limits_inflight.get(&harness) == Some(&seq) {
            self.plan_limits_inflight.remove(&harness);
        }
        self.plan_limits_fetched_gen
            .insert(harness.clone(), expected_gen);
        if limits.is_empty() {
            self.plan_limits.remove(&harness);
        } else {
            self.plan_limits.insert(harness, limits);
        }
        self.schedule_plan_limits_reset(cx);
        cx.notify();
        true
    }

    /// Drop cached plan limits for `harness` (e.g. after sign-out or account switch).
    pub(crate) fn clear_plan_limits(&mut self, harness: &HarnessId, cx: &mut Context<Self>) {
        self.plan_limits_inflight.remove(harness);
        self.plan_limits_fetched_gen.remove(harness);
        let _ = self.plan_limits.remove(harness);
        self.schedule_plan_limits_reset(cx);
        cx.notify();
    }

    /// Whether `harness` is eligible for a background plan-limit fetch to
    /// populate the header twin rings without opening the popover.
    fn is_plan_limit_eligible(&self, harness: &HarnessId, cx: &App) -> bool {
        if self.signed_out_explicitly.contains(harness)
            || !crate::plan_limits::LIMIT_AGENTS
                .iter()
                .any(|(id, _)| *id == harness.as_str())
            || !crate::plan_limits::limit_agent_available(self, harness.as_str())
        {
            return false;
        }
        if harness.as_str() == HarnessId::OPENCODE {
            return self.workspace.threads.iter().any(|t| {
                t.harness == *harness
                    && t.model
                        .as_deref()
                        .is_some_and(aere_limits::opencode::is_on_go)
            }) || self.selected.as_ref().is_some_and(|id| {
                self.threads
                    .get(id)
                    .and_then(|t| t.read(cx).model.as_ref())
                    .is_some_and(|m| {
                        m.thread.harness == *harness
                            && m.thread
                                .model
                                .as_deref()
                                .is_some_and(aere_limits::opencode::is_on_go)
                    })
            });
        }
        true
    }

    /// Deduplicated header fetch: runs at most once per `(harness, auth_gen)`
    /// unless invalidated or refreshed at `resets_at_ms`.
    pub(crate) fn maybe_fetch_plan_limits(&mut self, harness: &HarnessId, cx: &mut Context<Self>) {
        if !self.is_plan_limit_eligible(harness, cx) {
            return;
        }
        let auth_gen = self.auth_gen_of(harness);
        if self.plan_limits_fetched_gen.get(harness) == Some(&auth_gen)
            || self.plan_limits_inflight.contains_key(harness)
        {
            return;
        }
        self.fetch_plan_limits_inner(harness.clone(), false, false, cx, None);
    }

    /// Unified `PlanLimits` fetch used by the usage popover so header and popover
    /// share one `(auth_gen, seq, plan_limits_inflight)` slot that is always
    /// cleared on success, error, or unexpected response.
    pub(crate) fn fetch_plan_limits_with(
        &mut self,
        harness: HarnessId,
        refresh: bool,
        supersede: bool,
        cx: &mut Context<Self>,
        on_done: PlanLimitsCallback,
    ) -> bool {
        self.fetch_plan_limits_inner(harness, refresh, supersede, cx, Some(on_done))
    }

    /// Fetches `Request::PlanLimits` for `harness`, checking `(auth_gen, seq)`
    /// before storing the result so stale replies can never overwrite newer
    /// sign-out or account state, and always releasing the owning inflight slot.
    fn fetch_plan_limits_inner(
        &mut self,
        harness: HarnessId,
        refresh: bool,
        supersede: bool,
        cx: &mut Context<Self>,
        on_done: Option<PlanLimitsCallback>,
    ) -> bool {
        if !supersede && self.plan_limits_inflight.contains_key(&harness) {
            return false;
        }
        if self.signed_out_explicitly.contains(&harness)
            || !crate::plan_limits::limit_agent_available(self, harness.as_str())
        {
            return false;
        }
        let expected_gen = self.auth_gen_of(&harness);
        let seq = self.next_plan_limits_seq(&harness);
        self.plan_limits_inflight.insert(harness.clone(), seq);
        let ask = Request::PlanLimits {
            harness: harness.clone(),
            refresh,
        };
        self.request_result(ask, cx, move |store, answer, cx| {
            // Always release the inflight slot if this response still owns it
            // (covers errors, unsupported responses, and auth/seq supersession).
            if store.plan_limits_inflight.get(&harness) == Some(&seq) {
                store.plan_limits_inflight.remove(&harness);
            }
            if !store.is_current_plan_limits(&harness, expected_gen, seq) {
                return;
            }
            if let Some(on_done) = on_done {
                on_done(store, expected_gen, seq, answer, cx);
                return;
            }
            let Ok(Response::AgentInfo { info }) = answer else {
                return;
            };
            let parsed = crate::info_cards::limits(&info);
            store.set_plan_limits_checked(harness, expected_gen, seq, parsed, cx);
        });
        true
    }

    /// Schedules at most one one-shot wake at the earliest future `resets_at_ms`
    /// across cached plan limits (clamped to 30 days). Nothing ticks while idle.
    /// When the wake fires, only harnesses with a meter newly due in
    /// `[scheduled_due_ms, wake_now_ms]` are refreshed.
    pub(crate) fn schedule_plan_limits_reset(&mut self, cx: &mut Context<Self>) {
        const MAX_WAIT_MS: i64 = 30 * 24 * 3_600 * 1_000;
        self.plan_limits_reset_task = None;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let next_ms = self
            .plan_limits
            .values()
            .filter_map(|limits| {
                let inputs = crate::info_cards::meter_inputs(limits);
                crate::usage_ring::UsageIndicator::next_reset_ms(&inputs, now_ms)
            })
            .min();
        let Some(next_ms) = next_ms else {
            return;
        };
        let wait_ms = next_ms
            .saturating_sub(now_ms)
            .saturating_add(50)
            .clamp(50, MAX_WAIT_MS) as u64;
        let wait = Duration::from_millis(wait_ms);
        self.plan_limits_reset_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |store, cx| {
                store.plan_limits_reset_task = None;
                let wake_now_ms = chrono::Utc::now().timestamp_millis();
                let due = harnesses_due_at_wake(&store.plan_limits, next_ms, wake_now_ms);
                for harness in due {
                    if store.is_plan_limit_eligible(&harness, cx) {
                        store.fetch_plan_limits_inner(harness, true, true, cx, None);
                    }
                }
                store.schedule_plan_limits_reset(cx);
                cx.notify();
            });
        }));
    }

    /// Invalidates cached artifacts for `project_id` and bumps its generation so
    /// any in-flight `ListArtifacts` response is ignored.
    pub(crate) fn invalidate_project_artifacts(&mut self, project_id: &ProjectId) {
        let next = self
            .project_artifacts_gen
            .get(project_id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.project_artifacts_gen.insert(project_id.clone(), next);
        self.project_artifacts.remove(project_id);
        self.project_artifacts_loading.remove(project_id);
    }

    /// Lazily loads artifacts for `project_id` once (deduplicated) so `aN`
    /// chips on coordinator cards resolve to validated exact artifact IDs.
    pub(crate) fn ensure_project_artifacts(
        &mut self,
        project_id: ProjectId,
        cx: &mut Context<Self>,
    ) {
        if self.project_artifacts.contains_key(&project_id)
            || !self.project_artifacts_loading.insert(project_id.clone())
        {
            return;
        }
        let expected_gen = self
            .project_artifacts_gen
            .get(&project_id)
            .copied()
            .unwrap_or(0);
        let key = project_id.clone();
        self.request_result(
            Request::ListArtifacts { project_id },
            cx,
            move |store, answer, cx| {
                if store.project_artifacts_gen.get(&key).copied().unwrap_or(0) != expected_gen {
                    return;
                }
                store.project_artifacts_loading.remove(&key);
                if let Ok(Response::Artifacts { artifacts }) = answer {
                    store.project_artifacts.insert(key, artifacts);
                    cx.notify();
                }
            },
        );
    }

    /// Ask the daemon to re-query `harness`'s CLI for its current models,
    /// bypassing its cache.
    pub fn refresh_models(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        self.signed_out_explicitly.remove(&harness);
        self.fetch_models_inner(harness, true, cx);
    }

    fn fetch_models(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        // (Asking can start the agent's program or bypass explicit sign-out.)
        if self.is_behind || self.signed_out_explicitly.contains(&harness) {
            return;
        }
        self.fetch_models_inner(harness, false, cx);
    }

    fn fetch_models_inner(&mut self, harness: HarnessId, refresh: bool, cx: &mut Context<Self>) {
        if !refresh && self.models_loading.contains_key(&harness) {
            return;
        }
        self.models_req_gen += 1;
        let seq = self.models_req_gen;
        let expected_gen = self.auth_gen_of(&harness);
        self.models_loading.insert(harness.clone(), seq);
        self.models_asked.insert(harness.clone(), seq);
        cx.notify();
        let body = Request::ListModels {
            harness: harness.clone(),
            refresh,
        };
        self.request_result(body, cx, move |store, result, cx| {
            if store.auth_gen_of(&harness) != expected_gen
                || store.signed_out_explicitly.contains(&harness)
            {
                return;
            }
            if store.models_loading.get(&harness) != Some(&seq) {
                return;
            }
            store.models_loading.remove(&harness);
            match result {
                // (Something newer was asked for meanwhile.)
                Ok(Response::Models { .. })
                    if store.models_asked.get(&harness) != Some(&seq)
                        && store.models.contains_key(&harness) => {}
                Ok(Response::Models {
                    models,
                    modes,
                    chats,
                }) => {
                    store.model_errors.remove(&harness);
                    store.models_said(harness, models, modes, chats);
                }
                Ok(_) => {}
                Err(err) => {
                    let had_models = store.models.get(&harness).is_some_and(|m| !m.is_empty());
                    store
                        .model_errors
                        .insert(harness.clone(), err.message.clone());
                    if refresh && had_models {
                        let name = crate::workspace::harness_name(&harness);
                        store.fail(
                            format!("Couldn't refresh {name}'s models: {}", err.message),
                            cx,
                        );
                    }
                }
            }
            cx.notify();
        });
    }

    /// What a model list shows while `harness` has no models: still
    /// asking, why asking failed, or that it offered none.
    pub fn models_note(&self, harness: &HarnessId) -> String {
        if self.models_loading.contains_key(harness) {
            return "Asking the agent for its models…".into();
        }
        if let Some(err) = self.model_errors.get(harness) {
            return format!("Couldn't get the agent's models: {err}");
        }
        match self.models.get(harness) {
            Some(_) => "The agent didn't list any models. It uses its own default.".into(),
            None => "Asking the agent for its models…".into(),
        }
    }

    /// Re-read the per-agent picker settings (on/off, hidden models).
    pub fn reload_agent_prefs(&mut self, cx: &mut Context<Self>) {
        let Ok(config) = crate::host::load_config(&self.paths) else {
            return;
        };
        // Only acknowledge `config.toml`; leave `themes_stamp` untouched so
        // an in-app Settings save never swallows an external theme edit.
        self.config_stamp = file_stamp(&self.paths.config_file());
        self.browser = config.browser.clone();
        self.threads_config = config.threads.clone();
        self.names_come_from = (config.titles.generate).then(|| config.titles.agent.clone());
        self.worktrees_config = config.worktrees.clone();
        self.voice = config.voice.clone();
        self.disabled_agents.clear();
        self.hidden_models.clear();
        self.custom_acp = config.harness.acp.clone();
        for (id, h) in [
            (HarnessId::CLAUDE, &config.harness.claude),
            (HarnessId::CODEX, &config.harness.codex),
            (HarnessId::OPENCODE, &config.harness.opencode),
            (HarnessId::ANTIGRAVITY, &config.harness.antigravity),
            (HarnessId::KIRO, &config.harness.kiro),
            (HarnessId::COPILOT, &config.harness.copilot),
        ] {
            if !h.enabled {
                self.disabled_agents.insert(id.to_owned());
            }
            let mode = h.default_permission_mode.as_ref();
            let mode = usual_mode(mode.unwrap_or(&config.threads.start_in));
            self.usual_modes.insert(id.to_owned(), mode);
            if !h.hidden_models.is_empty() {
                self.hidden_models
                    .insert(id.to_owned(), h.hidden_models.clone());
            }
        }
        cx.notify();
    }

    /// The agents that are on this computer, in the order of Settings. Claude Code and Codex are offered before anybody has looked, too.
    pub fn available_harnesses(&self) -> Vec<(&'static str, &'static str)> {
        let is_there = |id: &str| match self.harness_status.get(&HarnessId(id.into())) {
            Some(status) => status.installed,
            None => matches!(id, HarnessId::CLAUDE | HarnessId::CODEX),
        };
        let mut out = crate::settings::agents().to_vec();
        out.retain(|(id, _)| is_there(id));
        out.retain(|(id, _)| !self.disabled_agents.contains(*id));
        out
    }

    /// The agent that whatever is new begins with: the one used last if it is
    /// ready, else the first that is.
    pub(crate) fn usual_agent(&self) -> HarnessId {
        let last = &self.default_harness;
        // (Not one that was taken out of the settings: nobody will look for it.)
        let is_one = crate::settings::agents()
            .iter()
            .any(|(id, _)| *id == last.as_str())
            || self
                .custom_acp
                .iter()
                .any(|it| it.id.trim() == last.as_str());
        let is_known = self.harness_status.contains_key(last);
        if is_one && !is_known && !self.disabled_agents.contains(last.as_str()) {
            // Nobody has looked yet: it was there when it was used.
            return last.clone();
        }
        let mut all: Vec<HarnessId> = (self.available_harnesses_all().into_iter())
            .map(|(id, _)| HarnessId(id))
            .collect();
        all.sort_by_key(|id| *id != self.default_harness);
        let is_signed_out = |id: &&HarnessId| {
            (self.harness_status.get(id))
                .is_some_and(|status| crate::agent_setup::needs_sign_in(status, id))
        };
        let ready = all.iter().find(|id| !is_signed_out(id));
        let first = ready.or(all.first()).cloned();
        first.unwrap_or_else(|| self.default_harness.clone())
    }

    /// The agent of the chat that the person began last: this app's own
    /// memory of it is gone with every start.
    fn agent_used_last(&self) -> Option<HarnessId> {
        use loft_protocol::{StartedBy, ThreadRole};
        let is_persons = |thread: &&Thread| {
            let by_person = match &thread.role {
                None | Some(ThreadRole::Coordinator) => true,
                Some(ThreadRole::Thread { started_by, .. }) => *started_by == StartedBy::Person,
            };
            // (Another agent may have started it.)
            let by_agent = (thread.parent.as_ref())
                .is_some_and(|parent| parent.kind == loft_protocol::ForkKind::Spawned);
            by_person
                && !by_agent
                && thread.automation_id.is_none()
                && thread.started_at_ms.is_some()
        };
        let threads = self.workspace.threads.iter().filter(is_persons);
        let last = threads.max_by_key(|thread| thread.started_at_ms);
        last.map(|thread| thread.harness.clone())
    }

    /// All available built-in agents plus any installed custom `[[harness.acp]]` agents.
    pub fn harness_name(&self, harness: &HarnessId) -> String {
        let id = harness.as_str();
        let custom = self.custom_acp.iter().find(|c| c.id.trim() == id);
        match custom.map(|custom| custom.name.trim()) {
            Some("") => id.to_owned(),
            Some(name) => name.to_owned(),
            None => crate::workspace::harness_name(harness).to_owned(),
        }
    }

    pub fn available_harnesses_all(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = self
            .available_harnesses()
            .into_iter()
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .collect();
        for custom in &self.custom_acp {
            let id = custom.id.trim();
            if id.is_empty() || out.iter().any(|(existing, _)| existing == id) {
                continue;
            }
            if self
                .harness_status
                .get(&HarnessId(id.to_owned()))
                .is_some_and(|s| s.installed)
            {
                let name = if custom.name.trim().is_empty() {
                    id.to_owned()
                } else {
                    custom.name.trim().to_owned()
                };
                out.push((id.to_owned(), name));
            }
        }
        out
    }

    /// Refresh which agent CLIs are installed (also after settings change).
    pub fn probe_harnesses(&mut self, cx: &mut Context<Self>) {
        let mut all: Vec<HarnessId> = [
            HarnessId::CLAUDE,
            HarnessId::CODEX,
            HarnessId::OPENCODE,
            HarnessId::ANTIGRAVITY,
            HarnessId::KIRO,
            HarnessId::COPILOT,
        ]
        .into_iter()
        .map(|h| HarnessId(h.into()))
        .collect();
        for custom in &self.custom_acp {
            let id = custom.id.trim();
            if !id.is_empty() && !all.iter().any(|h| h.as_str() == id) {
                all.push(HarnessId(id.to_owned()));
            }
        }
        for harness in all {
            self.probe_harness(harness, cx);
        }
    }

    /// Look at one agent again: whether it is there, and signed in to.
    pub(crate) fn probe_harness(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        let expected_gen = self.auth_gen_of(&harness);
        let probe_seq = self
            .probe_seq
            .get(&harness)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.probe_seq.insert(harness.clone(), probe_seq);
        let body = Request::ProbeHarness {
            harness: harness.clone(),
        };
        self.request_result(body, cx, move |store, result, cx| {
            if store.auth_gen_of(&harness) != expected_gen
                || store.probe_seq.get(&harness) != Some(&probe_seq)
            {
                return;
            }
            if let Ok(Response::HarnessStatus { status }) = result {
                let prev_signed_in = store
                    .harness_status
                    .get(&harness)
                    .and_then(|s| s.auth.as_ref())
                    .map(|a| a.signed_in);
                let prev_account = store.observed_account.get(&harness).cloned();
                let next_signed_in = status.auth.as_ref().map(|a| a.signed_in);
                let next_account = status.auth.as_ref().and_then(|a| a.account.clone());
                let installed = status.installed;
                store
                    .observed_account
                    .insert(harness.clone(), next_account.clone());
                store.harness_status.insert(harness.clone(), status);
                store.notice_update(&harness, cx);
                store.agent_looked_at(&harness, cx);
                let sign_state_changed = prev_signed_in.is_some()
                    && next_signed_in.is_some()
                    && prev_signed_in != next_signed_in;
                let account_changed =
                    prev_account.is_some() && prev_account.as_ref() != Some(&next_account);
                if sign_state_changed || account_changed {
                    let had_models = store.models.contains_key(&harness);
                    store.bump_auth_gen(&harness);
                    store.clear_plan_limits(&harness, cx);
                    if next_signed_in == Some(true) {
                        store.signed_out_explicitly.remove(&harness);
                    }
                    let should_refetch = installed
                        && next_signed_in == Some(true)
                        && !store.disabled_agents.contains(harness.as_str())
                        && (had_models || store.is_harness_in_use(&harness));
                    store.invalidate_models(&harness, should_refetch, cx);
                    if should_refetch {
                        store.maybe_fetch_plan_limits(&harness, cx);
                    }
                } else if installed
                    && !store.disabled_agents.contains(harness.as_str())
                    && !store.signed_out_explicitly.contains(&harness)
                    && store.is_harness_in_use(&harness)
                {
                    // Only query models/limits eagerly for harnesses actively shown
                    // in this window; other harnesses load on demand when opened.
                    store.ensure_models(harness.clone(), cx);
                    if next_signed_in == Some(true) {
                        store.maybe_fetch_plan_limits(&harness, cx);
                    }
                }
                cx.notify();
            } else if let Err(err) = result
                && !store.harness_status.contains_key(&harness)
            {
                let status = loft_protocol::HarnessStatus {
                    installed: false,
                    path: None,
                    version: None,
                    error: Some(err.message),
                    update: None,
                    auth: None,
                    is_ours: false,
                    can_be_set_up: false,
                };
                store.harness_status.insert(harness.clone(), status);
                cx.notify();
            }
        });
    }

    /// Ensure saved prompts for `project_id` are cached for inline `/` completion.
    pub fn ensure_prompts(&mut self, project_id: Option<ProjectId>, cx: &mut Context<Self>) {
        if self.prompts.contains_key(&project_id)
            || !self.prompts_loading.insert(project_id.clone())
        {
            return;
        }
        let key = project_id.clone();
        self.request_result(
            Request::ListPrompts { project_id },
            cx,
            move |store, res, cx| {
                store.prompts_loading.remove(&key);
                if let Ok(Response::Prompts { prompts }) = res {
                    store.prompts.insert(key, prompts);
                    cx.emit(StoreEvent::CommandsUpdated);
                    cx.notify();
                }
            },
        );
    }

    /// Update the cached prompts after Prompt Library loads, saves, or deletes.
    pub fn set_prompts(
        &mut self,
        project_id: Option<ProjectId>,
        prompts: Vec<loft_protocol::PromptTemplate>,
        cx: &mut Context<Self>,
    ) {
        self.prompts.insert(project_id, prompts);
        cx.emit(StoreEvent::CommandsUpdated);
        cx.notify();
    }

    /// Sign in to `harness` with its own command, in the terminal of the
    /// open chat. (Those that can do without: `AgentAction::SignIn`.)
    pub fn run_login_command(
        &mut self,
        harness: HarnessId,
        command: String,
        cx: &mut Context<Self>,
    ) {
        if self.selected.is_none() {
            self.default_harness = harness;
            self.new_chat(None, cx);
        }
        cx.emit(StoreEvent::RunCommand(command));
    }

    /// The newer release of `harness`'s CLI, if one is out and the user
    /// would want to hear of it: the agent is on, and the CLI is on this
    /// computer (a browser or another computer's window can't update it).
    pub fn agent_update(&self, harness: &HarnessId) -> Option<&loft_protocol::HarnessUpdate> {
        if self.is_elsewhere() || self.disabled_agents.contains(harness.as_str()) {
            return None;
        }
        self.harness_status.get(harness)?.update.as_ref()
    }

    /// Some agent has a newer release (the sidebar's settings dot).
    pub fn any_agent_update(&self) -> bool {
        self.harness_status
            .keys()
            .any(|h| self.agent_update(h).is_some())
    }

    /// Toast a newer release once per release, whichever window saw it.
    fn notice_update(&mut self, harness: &HarnessId, cx: &mut Context<Self>) {
        #[derive(Default)]
        struct Noticed(std::collections::HashSet<(String, String)>);
        impl gpui_kit::Global for Noticed {}
        let Some(update) = self.agent_update(harness).cloned() else {
            return;
        };
        let key = (harness.as_str().to_owned(), update.version.clone());
        if !cx.default_global::<Noticed>().0.insert(key) {
            return;
        }
        cx.emit(StoreEvent::AgentUpdate {
            harness: harness.clone(),
            version: update.version,
            can_update: update.command.is_some()
                || (self.harness_status.get(harness)).is_some_and(|status| status.is_ours),
        });
    }

    /// Whether a chat with `harness` has something under way.
    fn is_at_work(&self, harness: &HarnessId) -> bool {
        use loft_protocol::ThreadStatus::{Running, WaitingApproval};
        self.workspace.threads.iter().any(|t| {
            t.harness == *harness
                && (matches!(t.status, Running | WaitingApproval) || t.is_waiting())
        })
    }

    /// Install the newer release of `harness`'s CLI (the daemon runs its
    /// package manager), with a progress toast until it's done.
    pub fn update_harness(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        if !self.updating_harnesses.insert(harness.clone()) {
            return;
        }
        let name = crate::workspace::harness_name(&harness);
        crate::workspace::close_update_toast(&harness, cx);
        cx.emit(StoreEvent::Progress {
            message: Some(format!("Updating {name}…")),
        });
        cx.notify();
        let body = Request::UpdateHarness {
            harness: harness.clone(),
        };
        self.request_result(body, cx, move |store, result, cx| {
            store.updating_harnesses.remove(&harness);
            cx.emit(StoreEvent::Progress { message: None });
            match result {
                Ok(Response::HarnessStatus { status }) => {
                    let (message, error) = crate::settings::agents::said_after_update(
                        name,
                        &status,
                        store.is_at_work(&harness),
                    );
                    store.harness_status.insert(harness.clone(), status);
                    store.refresh_models(harness, cx);
                    cx.emit(StoreEvent::Notify { message, error });
                }
                Ok(_) => {}
                Err(err) => store.fail(format!("Couldn't update {name}. {}", err.message), cx),
            }
            cx.notify();
        });
    }

    /// Route a terminal's replay/output/exit to `pane`.
    pub fn subscribe_terminal(
        &mut self,
        id: TerminalId,
        pane: WeakEntity<TerminalPane>,
        _cx: &mut Context<Self>,
    ) {
        self.terminal_subs.retain(|_, t| *t != id);
        if let Some(client) = &self.client {
            let sub = client.subscribe(Topic::Terminal(id.clone()));
            self.terminal_subs.insert(sub, id.clone());
        }
        self.terminals.insert(id, pane);
    }

    /// Watch a page of the daemon's browser for `view`.
    pub fn subscribe_page(
        &mut self,
        id: loft_protocol::PageId,
        view: WeakEntity<crate::panel::page::PageView>,
    ) {
        self.page_subs.retain(|_, page| *page != id);
        if let Some(client) = &self.client {
            let sub = client.subscribe(Topic::Page(id.clone()));
            self.page_subs.insert(sub, id.clone());
        }
        self.pages.insert(id, view);
    }

    /// Nobody waits for what is answered to this.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn tells_the_stand_in(&self, body: &Request) {
        crate::items::built::send(body);
        if let Some(engine) = &self.stand_in {
            _ = engine(body);
        }
    }

    /// Who looks at a page.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn page_shown(
        &self,
        id: &loft_protocol::PageId,
    ) -> Option<Entity<crate::panel::page::PageView>> {
        self.pages.get(id)?.upgrade()
    }

    pub fn forget_page(&mut self, id: &loft_protocol::PageId) {
        self.pages.remove(id);
        let subs: Vec<u64> = self
            .page_subs
            .iter()
            .filter(|(_, page)| *page == id)
            .map(|(sub, _)| *sub)
            .collect();
        for sub in subs {
            self.page_subs.remove(&sub);
            if let Some(client) = &self.client {
                client.unsubscribe(sub);
            }
        }
    }

    /// Remember the devices' names (a Device tab out of sight, which
    /// watches nothing, still names its device).
    fn name_devices(&mut self, devices: &[loft_protocol::DeviceInfo]) {
        for d in devices {
            self.device_names.insert(d.id.clone(), d.name.clone());
        }
    }

    /// Watch a device topic (the list, or one device) for a Device panel.
    pub fn watch_device(
        &mut self,
        topic: Topic,
        view: WeakEntity<crate::panel::device::DeviceView>,
    ) {
        let sub = self
            .client
            .as_ref()
            .filter(|_| self.pages_allowed())
            .map(|client| client.subscribe(topic.clone()));
        self.device_watch.push(DeviceWatch { topic, view, sub });
    }

    /// Stop watching what `view` watches that `which` picks.
    pub fn unwatch_device(&mut self, view: gpui_kit::EntityId, which: impl Fn(&Topic) -> bool) {
        let client = self.client.clone();
        self.device_watch.retain(|w| {
            let gone = w.view.entity_id() == view && which(&w.topic);
            if gone && let (Some(client), Some(sub)) = (&client, w.sub) {
                client.unsubscribe(sub);
            }
            !gone
        });
    }

    fn device_view(&self, sub_id: u64) -> Option<WeakEntity<crate::panel::device::DeviceView>> {
        self.device_watch
            .iter()
            .find(|w| w.sub == Some(sub_id))
            .map(|w| w.view.clone())
    }

    fn page_view(&self, sub_id: u64) -> Option<WeakEntity<crate::panel::page::PageView>> {
        self.pages.get(self.page_subs.get(&sub_id)?).cloned()
    }

    /// For tests: the engine says that these chats are there, and whether another device may come in.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn hears(&mut self, threads: Vec<Thread>, lets_in: bool, cx: &mut Context<Self>) {
        self.workspace.threads = threads;
        self.ws_ready = true;
        self.machines.lets_in = Some(lets_in);
        self.is_listed(cx);
        cx.notify();
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn stood_in_the_windows(&self) -> Vec<ThreadId> {
        self.stood_there.keys().cloned().collect()
    }

    /// For tests: nothing listens where the engine would.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn hears_nobody(&mut self, cx: &mut Context<Self>) {
        self.conn = ConnState::Disconnected("connect".into());
        cx.notify();
    }

    /// The list of chats is in.
    pub(crate) fn has_workspace(&self) -> bool {
        self.ws_ready
    }

    /// Whether this client may use the daemon's browser (a browser session
    /// only when the daemon allows it: `[web] allow_browser`, ADR-0017).
    pub fn pages_allowed(&self) -> bool {
        self.client
            .as_ref()
            .and_then(|client| client.welcome().remote.as_ref())
            .is_none_or(|remote| remote.browser)
    }

    pub fn forget_terminal(&mut self, id: &TerminalId) {
        self.terminals.remove(id);
        let subs: Vec<u64> = self
            .terminal_subs
            .iter()
            .filter(|(_, t)| *t == id)
            .map(|(s, _)| *s)
            .collect();
        for sub in subs {
            self.terminal_subs.remove(&sub);
            if let Some(client) = &self.client {
                client.unsubscribe(sub);
            }
        }
    }

    fn terminal_pane(&self, sub_id: u64) -> Option<WeakEntity<TerminalPane>> {
        let id = self.terminal_subs.get(&sub_id)?;
        self.terminals.get(id).cloned()
    }

    fn on_disconnected(&mut self, cx: &mut Context<Self>) {
        self.client = None;
        for watch in &mut self.device_watch {
            watch.sub = None;
        }
        self.ws_ready = false;
        self.nobody_asks(cx);
        crate::host::set_client(None);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(host) = &self.remote {
            crate::host::set_remote_client(host, None);
        }
        self.conn = ConnState::Disconnected(match &self.remote {
            Some(host) => format!("Lost the connection to {host}. Reconnecting…"),
            None => "connection to aere-agentsd lost".into(),
        });
        cx.notify();
        // Reconnect (respawning the daemon if it died).
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |store, cx| store.connect(cx));
        })
        .detach();
    }

    fn on_client_event(&mut self, event: ClientEvent, cx: &mut Context<Self>) {
        let Some(event) = self.on_other_machines(event, cx) else {
            return;
        };
        match event {
            ClientEvent::Snapshot { sub_id, snapshot } => {
                if let Snapshot::AgentSetup { agents } = snapshot {
                    self.on_agent_setups(sub_id, agents, cx);
                } else if let Snapshot::Door { status } = snapshot {
                    self.on_machines(sub_id, status, cx);
                } else if let Snapshot::Terminal {
                    terminal, replay, ..
                } = &snapshot
                {
                    if let Some(pane) = self.terminal_pane(sub_id) {
                        let _ = pane.update(cx, |p, cx| p.on_replay(&replay.0, terminal, cx));
                    }
                } else if let Snapshot::Devices { devices, support } = snapshot {
                    self.name_devices(&devices);
                    if let Some(view) = self.device_view(sub_id) {
                        let _ = view.update(cx, |v, cx| v.on_list(devices, support, cx));
                    }
                } else if let Snapshot::Device { device, frame, .. } = snapshot {
                    match self.device_view(sub_id) {
                        Some(view) => {
                            let _ = view.update(cx, |v, cx| {
                                v.on_state(device, cx);
                                if let Some(frame) = frame {
                                    v.on_frame(sub_id, frame.seq, frame.jpeg.0, frame.on_cover, cx);
                                }
                            });
                        }
                        None => {
                            if let (Some(client), Some(frame)) = (&self.client, frame) {
                                client.ack_page_frame(sub_id, frame.seq);
                            }
                        }
                    }
                } else if let Snapshot::Page { page, frame, .. } = snapshot {
                    if let Some(view) = self.page_view(sub_id) {
                        let _ = view.update(cx, |v, cx| {
                            v.on_state(page, cx);
                            if let Some(frame) = frame {
                                v.on_frame(sub_id, frame.seq, frame.jpeg.0, cx);
                            }
                        });
                    }
                } else if Some(sub_id) == self.ws_sub {
                    let mut before = self.all_stood();
                    if before.is_empty() {
                        before = std::mem::take(&mut self.stood_there);
                    }
                    let drafts = self.drafts_there(None);
                    self.forgets_drafts_under_way();
                    self.workspace.apply_snapshot(snapshot);
                    self.hear_of_drafts(drafts, cx);
                    self.note_where_things_are();
                    self.on_workspace_snapshot(cx);
                    self.catch_up(before, cx);
                    self.is_listed(cx);
                    self.note_all_unread(cx);
                    self.refresh_badge();
                    // Reopen the most recently active thread on launch.
                    if self.selected.is_none()
                        && !self.is_behind
                        && self.other_machines.open().is_none()
                        && let Some(first) = self
                            .workspace
                            .threads
                            .iter()
                            .find(|t| t.status != loft_protocol::ThreadStatus::Archived)
                    {
                        let id = first.id.clone();
                        self.select_thread(id, cx);
                    }
                    cx.notify();
                } else if let Some(id) = self.subs.get(&sub_id)
                    && let Some(entity) = self.threads.get(id)
                {
                    entity.update(cx, |t, cx| t.apply_snapshot(snapshot, cx));
                }
            }
            ClientEvent::Event { sub_id, event } => {
                if Some(sub_id) == self.ws_sub {
                    match &event.event {
                        Event::ModelsChanged { harness } => {
                            self.models_changed(harness.clone(), cx);
                        }
                        Event::NotesChanged { project_id } => cx.emit(StoreEvent::NotesChanged {
                            project_id: project_id.clone(),
                        }),
                        Event::MarketplacesChanged => cx.emit(StoreEvent::MarketplacesChanged),
                        Event::AgentHasChanged { agent } => cx.emit(StoreEvent::AgentHasChanged {
                            agent: agent.clone(),
                        }),
                        Event::ProjectContextChanged { project_id } => {
                            cx.emit(StoreEvent::ProjectContextChanged {
                                project_id: project_id.clone(),
                            })
                        }
                        Event::AllowedChanged { project_id } => {
                            cx.emit(StoreEvent::AllowedChanged {
                                project_id: project_id.clone(),
                            })
                        }
                        Event::ArtifactsChanged {
                            project_id,
                            artifact_id,
                            open_in,
                            by_itself,
                        } => {
                            self.invalidate_project_artifacts(project_id);
                            cx.emit(StoreEvent::ArtifactsChanged {
                                project_id: project_id.clone(),
                                artifact_id: artifact_id.clone(),
                                open_in: open_in.clone(),
                                by_itself: *by_itself,
                            });
                        }
                        _ => {}
                    }
                    let before = match &event.event {
                        Event::ThreadUpdated { thread } => self.stood(&thread.id),
                        _ => None,
                    };
                    let had_session = match &event.event {
                        Event::ThreadUpdated { thread } => self
                            .workspace
                            .threads
                            .iter()
                            .find(|t| t.id == thread.id)
                            .is_some_and(|t| t.native_session_id.is_some()),
                        _ => true,
                    };
                    let commands_changed = match &event.event {
                        Event::ThreadUpdated { thread } => self
                            .workspace
                            .threads
                            .iter()
                            .find(|t| t.id == thread.id)
                            .is_some_and(|t| {
                                t.command_info != thread.command_info
                                    || t.slash_commands != thread.slash_commands
                                    || t.harness != thread.harness
                            }),
                        _ => false,
                    };
                    self.is_leaving(&event, cx);
                    let drafts = match &event.event {
                        Event::ThreadUpdated { thread } => self.drafts_there(Some(&thread.id)),
                        _ => Vec::new(),
                    };
                    let has_changed = self.workspace.apply_event(&event);
                    self.hear_of_drafts(drafts, cx);
                    self.hear_of_deletions(&event.event, cx);
                    self.hear_of_notices(&event.event, cx);
                    if has_changed {
                        if matches!(
                            event.event,
                            Event::ThreadCreated { .. } | Event::ProjectAdded { .. }
                        ) {
                            self.note_where_things_are();
                        }
                        if let Event::ThreadCreated { thread } = &event.event {
                            self.notes_folder(thread);
                        }
                        if let Event::ThreadUpdated { thread } = &event.event {
                            self.note_unread(thread, cx);
                            self.on_status_change(&thread.id, before, cx);
                            self.refresh_parent(&thread.id, cx);
                            // A first session may have told the daemon which
                            // models this agent offers (ACP).
                            let session_started =
                                !had_session && thread.native_session_id.is_some();
                            let turn_ended = before.map(|(status, ..)| status)
                                == Some(loft_protocol::ThreadStatus::Running)
                                && thread.status != loft_protocol::ThreadStatus::Running;
                            if (session_started || turn_ended)
                                && self.models.get(&thread.harness).is_none_or(Vec::is_empty)
                            {
                                self.fetch_models(thread.harness.clone(), cx);
                            }
                            if commands_changed {
                                cx.emit(StoreEvent::CommandsUpdated);
                            }
                        }
                        cx.notify();
                    }
                } else if let Some(id) = self.subs.get(&sub_id).cloned()
                    && let Some(entity) = self.threads.get(&id).cloned()
                {
                    entity.update(cx, |t, cx| t.apply_event(&event, cx));
                }
            }
            ClientEvent::Delta { sub_id, delta } => {
                if let Some(id) = self.subs.get(&sub_id)
                    && let Some(entity) = self.threads.get(id)
                {
                    entity.update(cx, |t, cx| t.apply_delta(&delta, cx));
                }
            }
            ClientEvent::TerminalOutput { sub_id, data, .. } => {
                if let Some(pane) = self.terminal_pane(sub_id) {
                    let _ = pane.update(cx, |p, cx| p.on_output(&data, cx));
                }
            }
            // (Taken by `on_other_machines`.)
            ClientEvent::TerminalThere { .. } => {}
            ClientEvent::TerminalSized {
                sub_id,
                cols,
                rows,
                is_elsewhere,
                ..
            } => {
                if let Some(pane) = self.terminal_pane(sub_id) {
                    let _ = pane.update(cx, |p, cx| p.on_sized(cols, rows, is_elsewhere, cx));
                }
            }
            ClientEvent::TerminalExited { sub_id, code, .. } => {
                if let Some(pane) = self.terminal_pane(sub_id) {
                    let _ = pane.update(cx, |p, cx| p.on_exit(code, cx));
                }
            }
            ClientEvent::PageFrame {
                sub_id, seq, jpeg, ..
            } => match self.page_view(sub_id) {
                Some(view) => {
                    let _ = view.update(cx, |v, cx| v.on_frame(sub_id, seq, jpeg, cx));
                }
                // Nobody to show it to: don't hold the stream up.
                None => {
                    if let Some(client) = &self.client {
                        client.ack_page_frame(sub_id, seq);
                    }
                }
            },
            ClientEvent::PageState { sub_id, page } => {
                if let Some(view) = self.page_view(sub_id) {
                    let _ = view.update(cx, |v, cx| v.on_state(page, cx));
                }
            }
            ClientEvent::PageAction { sub_id, action, .. } => {
                if let Some(view) = self.page_view(sub_id) {
                    let _ = view.update(cx, |v, cx| v.on_action(action, cx));
                }
            }
            ClientEvent::PageClosed { sub_id, id, reason } => {
                let view = self.page_view(sub_id);
                self.forget_page(&id);
                if let Some(view) = view {
                    let _ = view.update(cx, |v, cx| v.on_closed(reason, cx));
                }
            }
            // An agent is using a thread's page of the daemon's browser.
            // An agent is using a thread's browser tab: its window shows it.
            ClientEvent::PageDriven { thread_id, page } => {
                cx.emit(StoreEvent::PageDriven {
                    thread_id,
                    page: Box::new(page),
                });
            }
            // A thread's tabs opened or closed somewhere: its windows follow.
            ClientEvent::PageTabs { thread_id, pages } => {
                cx.emit(StoreEvent::PageTabs { thread_id, pages });
            }
            // Simulators and emulators (ADR-0020), for Device panels.
            ClientEvent::DeviceFrame {
                sub_id,
                seq,
                jpeg,
                on_cover,
                ..
            } => match self.device_view(sub_id) {
                Some(view) => {
                    let _ = view.update(cx, |v, cx| v.on_frame(sub_id, seq, jpeg, on_cover, cx));
                }
                // Nobody to show it to: don't hold the stream up.
                None => {
                    if let Some(client) = &self.client {
                        client.ack_page_frame(sub_id, seq);
                    }
                }
            },
            ClientEvent::DeviceState { sub_id, device } => {
                if let Some(view) = self.device_view(sub_id) {
                    let _ = view.update(cx, |v, cx| v.on_state(device, cx));
                }
            }
            ClientEvent::DeviceList {
                sub_id,
                devices,
                support,
            } => {
                self.name_devices(&devices);
                if let Some(view) = self.device_view(sub_id) {
                    let _ = view.update(cx, |v, cx| v.on_list(devices, support, cx));
                }
            }
            // An agent is using a device for a thread: its window shows it.
            ClientEvent::DeviceDriven { thread_id, device } => {
                cx.emit(StoreEvent::DeviceDriven {
                    thread_id,
                    device: Box::new(device),
                });
            }
            ClientEvent::Fatal(err) => self.fail(err.message, cx),
            ClientEvent::Disconnected => self.on_disconnected(cx),
        }
    }

    /// Dock badge: threads waiting for approval.
    fn refresh_badge(&self) {
        let waiting = self
            .workspace
            .threads
            .iter()
            .filter(|t| t.needs_person())
            .count();
        crate::attention::set_badge(waiting);
    }

    // -- actions ------------------------------------------------------------

    /// A thread's live state, loading it if needed (without selecting it).
    /// Threads `parent`'s agent started that are still running.
    fn live_spawned(&self, parent: &ThreadId) -> std::collections::HashSet<ThreadId> {
        self.workspace
            .threads
            .iter()
            .filter(|t| {
                t.parent.as_ref().is_some_and(|p| {
                    &p.thread_id == parent && p.kind == loft_protocol::ForkKind::Spawned
                }) && (matches!(
                    t.status,
                    loft_protocol::ThreadStatus::Running
                        | loft_protocol::ThreadStatus::WaitingApproval
                ) || t.is_waiting())
            })
            .map(|t| t.id.clone())
            .collect()
    }

    /// A spawned thread changed: its parent's cards follow.
    fn refresh_parent(&mut self, child: &ThreadId, cx: &mut Context<Self>) {
        let Some(parent) = self
            .workspace
            .threads
            .iter()
            .find(|t| &t.id == child)
            .and_then(|t| t.parent.clone())
            .filter(|p| p.kind == loft_protocol::ForkKind::Spawned)
        else {
            return;
        };
        if let Some(entity) = self.threads.get(&parent.thread_id).cloned() {
            let live = self.live_spawned(&parent.thread_id);
            entity.update(cx, |t, cx| t.set_live_spawned(live, cx));
        }
    }

    pub fn ensure_thread(&mut self, id: &ThreadId, cx: &mut Context<Self>) -> Entity<ThreadState> {
        if let Some(entity) = self.threads.get(id) {
            return entity.clone();
        }
        let store = cx.entity().downgrade();
        let elsewhere = self.is_elsewhere();
        let entity = cx.new(|cx| {
            let mut thread = ThreadState::new(id.clone(), store, cx);
            thread.elsewhere = elsewhere;
            thread
        });
        let live = self.live_spawned(id);
        entity.update(cx, |t, cx| t.set_live_spawned(live, cx));
        self.threads.insert(id.clone(), entity.clone());
        if self.ws_ready
            && let Some(client) = &self.client
        {
            let sub = client.subscribe(Topic::Thread(id.clone()));
            self.subs.insert(sub, id.clone());
        }
        entity
    }

    /// In a window on another computer: its threads' and projects' images
    /// come from its daemon.
    fn note_where_things_are(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(host) = &self.remote {
            crate::host::note_remote(
                host,
                self.workspace.threads.iter().map(|t| t.id.clone()),
                self.workspace.projects.iter().map(|p| p.id.clone()),
            );
        }
    }

    /// The daemon's thread list is in: let go of threads it no longer has
    /// (one deleted since this window last showed it, say), then watch the
    /// open ones.
    fn on_workspace_snapshot(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<ThreadId> = self
            .threads
            .keys()
            .chain(self.layout.iter().flatten())
            .chain(self.selected.iter())
            .filter(|id| !self.workspace.threads.iter().any(|t| &t.id == *id))
            .cloned()
            .collect();
        for id in gone {
            // (With none left, whoever called shows the one used last.)
            if self.selected.as_ref() == Some(&id) {
                self.take_pane(&id);
                self.selected = self.panes().first().cloned();
            }
            self.forget_thread(&id, None, cx);
        }
        self.ws_ready = true;
        if !std::mem::replace(&mut self.knows_last_agent, true)
            && let Some(last) = self.agent_used_last()
        {
            self.default_harness = last;
        }
        let Some(client) = &self.client else {
            return;
        };
        for id in self.threads.keys() {
            if !self.subs.values().any(|watched| watched == id) {
                let sub = client.subscribe(Topic::Thread(id.clone()));
                self.subs.insert(sub, id.clone());
            }
        }
    }

    pub fn select_thread(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if id.is_there().is_some() {
            return self.open_there(&id, cx);
        }
        self.leave_place(cx);
        self.unfold_here(cx);
        self.selection_revision = self.selection_revision.wrapping_add(1);
        // Somewhere else than where it was going: it stays where it is.
        if let Some((_, to)) = self.moved.take_if(|(_, to)| *to != id) {
            self.set_aside.insert(to);
            self.save_sidebar();
        }
        // A list of agents that was left open is done with too.
        let others = self.choosing.keys().filter(|k| **k != id).cloned();
        for other in others.collect::<Vec<_>>() {
            self.agent_chosen(other, cx);
        }
        self.leave_page();
        self.ensure_thread(&id, cx);
        self.note_opened(&id);
        self.see(vec![id.clone()], cx);
        // Into a pane: its own if open, else a new one when asked (beside
        // the focused one while columns fit, else under it), else the
        // focused pane's place.
        if self.pane_at(&id).is_none() {
            let focused = self.selected.clone().and_then(|s| self.pane_at(&s));
            let new_pane = std::mem::take(&mut self.next_in_new_pane);
            match focused {
                Some((c, r)) if !new_pane => self.layout[c][r] = id.clone(),
                Some((c, r)) => {
                    if self.layout.len() < self.max_cols {
                        self.layout.insert(c + 1, vec![id.clone()]);
                    } else if self.layout[c].len() < self.max_rows {
                        self.layout[c].insert(r + 1, id.clone());
                    } else {
                        self.layout[c][r] = id.clone();
                    }
                }
                None => self.layout.push(vec![id.clone()]),
            }
        }
        self.next_in_new_pane = false;
        if self.selected.as_ref() != Some(&id) {
            self.beside_was_left();
        }
        let harness = self.workspace.thread(&id).map(|t| t.harness.clone());
        self.selected = Some(id);
        if let Some(harness) = harness {
            if self
                .harness_status
                .get(&harness)
                .is_some_and(|s| s.installed)
                && !self.disabled_agents.contains(harness.as_str())
                && !self.signed_out_explicitly.contains(&harness)
            {
                self.ensure_models(harness.clone(), cx);
            }
            self.maybe_fetch_plan_limits(&harness, cx);
        }
        self.evict_inactive_threads(cx);
        cx.notify();
    }

    /// Whether `harness` is displayed in any open pane or beside a project page,
    /// or is the default harness when no thread is open yet.
    pub(crate) fn is_harness_in_use(&self, harness: &HarnessId) -> bool {
        let mut any_known = false;
        for id in self
            .layout
            .iter()
            .flatten()
            .chain(self.selected.iter())
            .chain(self.thread_beside())
        {
            if let Some(thread) = self.workspace.thread(id) {
                any_known = true;
                if thread.harness == *harness {
                    return true;
                }
            }
        }
        !any_known && self.default_harness == *harness
    }

    /// Bound cached background [`ThreadState`] entities (each holds parsed
    /// markdown views, scroller state, and a live `Topic::Thread` subscription).
    /// Active panes, beside threads, running/waiting threads, and threads with
    /// open report cards or pending notices are never evicted.
    fn evict_inactive_threads(&mut self, cx: &App) {
        const MAX_CACHED_THREADS: usize = 8;
        if self.threads.len() <= MAX_CACHED_THREADS {
            return;
        }
        let excess = self.threads.len() - MAX_CACHED_THREADS;
        let active: HashSet<&ThreadId> = self
            .layout
            .iter()
            .flatten()
            .chain(self.selected.iter())
            .chain(self.thread_beside())
            .chain(self.unheard.keys())
            .collect();
        let mut candidates: Vec<(i64, ThreadId)> = self
            .threads
            .iter()
            .filter(|(id, state)| {
                if active.contains(id) {
                    return false;
                }
                if self.workspace.thread(id).is_some_and(|t| {
                    matches!(
                        t.status,
                        ThreadStatus::Running | ThreadStatus::WaitingApproval
                    ) || t.is_waiting()
                }) {
                    return false;
                }
                let s = state.read(cx);
                s.cards.is_empty() && s.card_forms.is_empty() && s.ticker.is_none()
            })
            .map(|(id, _)| {
                let updated = self.workspace.thread(id).map_or(0, |t| t.updated_at_ms);
                (updated, id.clone())
            })
            .collect();
        candidates.sort_by_key(|(updated, _)| *updated);
        for (_, id) in candidates.into_iter().take(excess) {
            self.threads.remove(&id);
            let subs: Vec<u64> = self
                .subs
                .iter()
                .filter(|(_, watched)| **watched == id)
                .map(|(sub, _)| *sub)
                .collect();
            for sub in subs {
                self.subs.remove(&sub);
                if let Some(client) = &self.client {
                    client.unsubscribe(sub);
                }
            }
        }
    }

    /// By what [`Self::commands`] has those for `thread`.
    pub fn commands_key(thread: &Thread) -> (String, String, ProjectId) {
        let harness = thread.harness.as_str().to_owned();
        (harness, thread.cwd.clone(), thread.project_id.clone())
    }

    /// Ask (once) which commands its agent offers `thread`.
    pub fn ensure_commands(&mut self, thread: &Thread, cx: &mut Context<Self>) {
        let key = Self::commands_key(thread);
        if self.commands.contains_key(&key) || self.client.is_none() {
            return;
        }
        self.commands.insert(key.clone(), None);
        let body = Request::ListCommands {
            harness: thread.harness.clone(),
            cwd: thread.cwd.clone(),
            thread_id: Some(thread.id.clone()),
        };
        // Background discovery: don't flash an error toast if an agent isn't
        // installed or signed in yet.
        self.request_result(body, cx, move |s, result, cx| {
            if let Ok(Response::Commands { commands }) = result {
                s.commands.insert(key, Some(commands));
                cx.emit(StoreEvent::CommandsUpdated);
                cx.notify();
            }
        });
    }

    /// Show `thread` in a pane of its own beside the focused one.
    pub fn open_pane(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        self.next_in_new_pane = true;
        self.select_thread(thread, cx);
    }

    /// The next thread selected (e.g. one being created) gets a new pane.
    pub fn expect_new_pane(&mut self) {
        self.next_in_new_pane = true;
    }

    /// Fold or unfold the threads under `thread` in the sidebar.
    pub fn set_thread_folded(&mut self, thread: ThreadId, folded: bool, cx: &mut Context<Self>) {
        if folded {
            self.folded_threads.insert(thread);
        } else {
            self.folded_threads.remove(&thread);
        }
        self.save_sidebar();
        cx.notify();
    }

    /// Pin a project to the top, or unpin it.
    pub fn toggle_pinned(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        match self.pinned_projects.iter().position(|p| *p == project) {
            Some(at) => {
                self.pinned_projects.remove(at);
            }
            None => self.pinned_projects.push(project),
        }
        self.save_sidebar();
        cx.notify();
    }

    /// Pin threads to the top of the sidebar, or unpin them.
    pub fn set_threads_pinned(&mut self, threads: &[ThreadId], pin: bool, cx: &mut Context<Self>) {
        for t in threads {
            let at = self.pinned_threads.iter().position(|p| p == t);
            match (pin, at) {
                (true, None) => self.pinned_threads.push(t.clone()),
                (false, Some(at)) => {
                    self.pinned_threads.remove(at);
                }
                _ => {}
            }
        }
        self.save_sidebar();
        cx.notify();
    }

    pub fn mark_inbox_read(&mut self, id: ThreadId, stamp: i64, cx: &mut Context<Self>) {
        self.see(vec![id.clone()], cx);
        self.inbox_read.insert(id, stamp);
        self.save_sidebar();
        cx.notify();
    }

    pub fn mark_inbox_unread(&mut self, id: &ThreadId, cx: &mut Context<Self>) {
        if self.inbox_read.remove(id).is_some() {
            self.save_sidebar();
            cx.notify();
        }
    }

    pub fn mark_all_inbox_read(&mut self, items: Vec<(ThreadId, i64)>, cx: &mut Context<Self>) {
        self.see(self.unread.iter().cloned().collect(), cx);
        for (id, stamp) in items {
            self.inbox_read.insert(id, stamp);
        }
        self.save_sidebar();
        cx.notify();
    }

    fn save_sidebar(&self) {
        let threads: Vec<&str> = self.folded_threads.iter().map(|t| t.as_str()).collect();
        let pinned: Vec<&str> = self.pinned_projects.iter().map(|p| p.as_str()).collect();
        let pinned_threads: Vec<&str> = self.pinned_threads.iter().map(|t| t.as_str()).collect();
        // Other windows write the same file.
        let there = load_list::<ThreadId>(&self.paths, "set_aside");
        let set_aside = still_aside(there, &self.set_aside, |id| {
            self.workspace.thread(id).is_some_and(|t| t.is_started())
        });
        let inbox_read: HashMap<&str, i64> = self
            .inbox_read
            .iter()
            .map(|(id, &at)| (id.as_str(), at))
            .collect();
        if let Ok(json) = serde_json::to_vec_pretty(&serde_json::json!({
            "folded_threads": threads, "pinned_projects": pinned,
            "pinned_threads": pinned_threads, "inbox_read": inbox_read, "set_aside": set_aside,
            (named_projects::FOLDER_MODE): self.chat_folders.mode(),
            (named_projects::FOLDERS): self.kept_folders(),
        })) {
            let _ = crate::host::write(&sidebar_file(&self.paths), &json);
        }
    }

    /// Where `thread` is shown: (column, row).
    pub fn pane_at(&self, thread: &ThreadId) -> Option<(usize, usize)> {
        self.layout
            .iter()
            .enumerate()
            .find_map(|(c, col)| col.iter().position(|t| t == thread).map(|r| (c, r)))
    }

    /// Every thread shown, column by column.
    pub fn panes(&self) -> Vec<ThreadId> {
        self.layout.iter().flatten().cloned().collect()
    }

    /// Nothing of this computer's is on the screen: what is open is on another one.
    pub(crate) fn leave_selected(&mut self) -> Shown {
        self.next_in_new_pane = false;
        Shown {
            selected: self.selected.take(),
            layout: std::mem::take(&mut self.layout),
        }
    }

    /// What was on the screen before, as far as it is still there.
    pub(crate) fn come_back(&mut self, before: Shown, cx: &mut Context<Self>) {
        let is_there = |id: &ThreadId| {
            let thread = self.workspace.thread(id);
            thread.is_some_and(|t| t.status != ThreadStatus::Archived)
        };
        let mut layout = before.layout;
        layout.iter_mut().for_each(|column| column.retain(is_there));
        layout.retain(|column| !column.is_empty());
        let selected = before.selected.filter(is_there);
        self.selected = selected.or_else(|| Some(layout.first()?.first()?.clone()));
        self.layout = layout;
        for id in self.panes() {
            self.ensure_thread(&id, cx);
        }
    }

    /// Take `thread` out of the layout (dropping a column left empty).
    fn take_pane(&mut self, thread: &ThreadId) -> Option<(usize, usize)> {
        let (c, r) = self.pane_at(thread)?;
        self.layout[c].remove(r);
        if self.layout[c].is_empty() {
            self.layout.remove(c);
        }
        Some((c, r))
    }

    /// Close a pane; the focus moves to its neighbour.
    pub fn close_pane(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if self.panes().len() <= 1 {
            return;
        }
        let Some((c, r)) = self.take_pane(thread) else {
            return;
        };
        if self.selected.as_ref() == Some(thread) {
            let c = c.min(self.layout.len() - 1);
            let r = r.min(self.layout[c].len() - 1);
            self.selected = Some(self.layout[c][r].clone());
        }
        cx.notify();
    }

    /// Drop `thread` on the pane at (`c`, `r`): beside it, above or below it,
    /// or (`Center`) in its place, the two swapping if `thread` was shown.
    /// It gets the focus.
    pub fn place_pane(
        &mut self,
        thread: ThreadId,
        (c, r): (usize, usize),
        zone: DropZone,
        max_panes: usize,
        cx: &mut Context<Self>,
    ) {
        let target = self.layout.get(c).and_then(|col| col.get(r)).cloned();
        let Some(target) = target else {
            return;
        };
        if target == thread {
            return;
        }
        if zone == DropZone::Center {
            match self.pane_at(&thread) {
                Some((fc, fr)) => {
                    self.layout[fc][fr] = target;
                    self.layout[c][r] = thread.clone();
                }
                None => self.layout[c][r] = thread.clone(),
            }
            self.select_thread(thread, cx);
            return;
        }
        // Move it if shown; else it's one more pane (if there's room).
        let shown = self.take_pane(&thread).is_some();
        if !shown && self.panes().len() >= max_panes {
            if let Some((tc, tr)) = self.pane_at(&target) {
                self.layout[tc][tr] = thread.clone();
            }
            self.select_thread(thread, cx);
            return;
        }
        let Some((tc, tr)) = self.pane_at(&target) else {
            return;
        };
        let stack = matches!(zone, DropZone::Top | DropZone::Bottom);
        if stack && self.layout[tc].len() < self.max_rows {
            let at = if zone == DropZone::Top { tr } else { tr + 1 };
            self.layout[tc].insert(at, thread.clone());
        } else if !stack && self.layout.len() < self.max_cols {
            let at = if zone == DropZone::Left { tc } else { tc + 1 };
            self.layout.insert(at, vec![thread.clone()]);
        } else {
            // No room that way: stack it instead, or take the target's place.
            if !stack && self.layout[tc].len() < self.max_rows {
                self.layout[tc].insert(tr + 1, thread.clone());
            } else if stack && self.layout.len() < self.max_cols {
                self.layout.insert(tc + 1, vec![thread.clone()]);
            } else {
                self.layout[tc][tr] = thread.clone();
            }
        }
        self.select_thread(thread, cx);
    }

    /// The SSH host whose Aere Agents this is, if not this computer's.
    pub fn remote(&self) -> Option<&str> {
        self.remote.as_deref()
    }

    /// The daemon runs on another computer: its files and apps aren't
    /// this one's (no Finder, no editor, no reading its paths directly).
    pub fn is_elsewhere(&self) -> bool {
        crate::host::IS_WEB || self.remote.is_some()
    }

    /// Try to connect now (after a failure), rather than at the next retry.
    pub fn retry_now(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.conn, ConnState::Connected | ConnState::Connecting) {
            self.failures = 0;
            self.connect(cx);
        }
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// Whether this client may open terminals. The desktop app always may;
    /// a browser session only when the daemon allows it (`[web]
    /// allow_terminal`, ADR-0016).
    pub fn terminals_allowed(&self) -> bool {
        self.client
            .as_ref()
            .and_then(|client| client.welcome().remote.as_ref())
            .is_none_or(|remote| remote.terminal)
    }

    pub fn client(&self) -> Option<Client> {
        self.client.clone()
    }

    /// The folder a thread works in, if the thread is loaded.
    pub fn thread_cwd(&self, thread_id: &ThreadId, cx: &App) -> Option<String> {
        let state = self.threads.get(thread_id)?.read(cx);
        Some(state.model.as_ref()?.thread.cwd.clone())
    }

    pub fn open_file(&mut self, thread_id: ThreadId, rel_path: String, cx: &mut Context<Self>) {
        // Its files aren't here.
        if thread_id.is_there().is_some() {
            return;
        }
        cx.emit(StoreEvent::OpenFile {
            thread_id,
            rel_path,
        });
    }

    pub fn open_agent(&mut self, thread_id: ThreadId, item_id: ItemId, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::OpenAgent { thread_id, item_id });
    }

    pub fn open_turn_diff(
        &mut self,
        thread_id: ThreadId,
        turn_id: loft_protocol::TurnId,
        path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(StoreEvent::OpenTurnDiff {
            thread_id,
            turn_id,
            path,
        });
    }

    pub fn selected_thread(&self) -> Option<Entity<ThreadState>> {
        self.selected
            .as_ref()
            .and_then(|id| self.threads.get(id).cloned())
    }

    /// Tell the user something went wrong (an error toast).
    pub(crate) fn fail(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::Notify {
            message: message.into(),
            error: true,
        });
    }

    /// Fire a request; errors are shown to the user as a toast.
    pub fn request(
        &mut self,
        body: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Response, &mut Context<Self>) + 'static,
    ) {
        #[cfg(all(test, feature = "test-support"))]
        if self.stand_in.is_some() {
            return self.request_result(body, cx, |store, result, cx| {
                if let Ok(answer) = result {
                    then(store, answer, cx);
                }
            });
        }
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::send(&body);
        // Not connected: the "reconnecting" banner already says so.
        let Some(client) = self.client.clone() else {
            return;
        };
        let fut = client.request(body);
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result: Result<Response, ErrorBody> = fut.await;
            let _ = this.update(cx, |store, cx| match result {
                Ok(resp) => then(store, resp, cx),
                Err(err) => store.fail(err.message, cx),
            });
        })
        .detach();
    }

    /// Create or clone a project (`CreateProject` / `CloneProject`), then
    /// open a new thread in it.
    /// The new thread there takes over from the chat `from`.
    pub fn make_project(
        &mut self,
        request: Request,
        from: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        self.request(request, cx, |store, resp, cx| {
            if let Response::Project { project } = resp {
                store.new_thread(project.id, from, cx);
            }
        });
    }

    /// On an SSH host, learn where things are on it: its Aere Agents home,
    /// its user's home, and its settings (for where projects go).
    fn ask_where_things_are_there(&mut self, client: &Client, cx: &mut Context<Self>) {
        let pending = client.request(Request::UiFiles { known: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Response::UiFiles { files: Some(files) }) = pending.await {
                let config = toml::from_str(&files.config_toml).unwrap_or_default();
                let _ = this.update(cx, |store, cx| {
                    store.there = Some(There {
                        paths: Paths::new(&files.home),
                        user_home: files.user_home.into(),
                        config,
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Aere Agents' folders on the computer the daemon runs on.
    fn daemon_paths(&self) -> Paths {
        match (&self.remote, &self.there) {
            (Some(_), Some(there)) => there.paths.clone(),
            // Not known yet: nothing on this computer will do.
            (Some(_), None) => Paths::new("~/.aere-agents"),
            (None, _) => self.paths.clone(),
        }
    }

    /// The user's home folder on the computer the daemon runs on.
    fn daemon_user_home(&self) -> std::path::PathBuf {
        match (&self.remote, &self.there) {
            (Some(_), Some(there)) => there.user_home.clone(),
            (Some(_), None) => "~".into(),
            (None, _) => crate::host::user_home(),
        }
    }

    /// A `[projects]` folder setting, `~` expanded, if set.
    fn projects_setting(
        &self,
        pick: impl Fn(&loft_config::ProjectsConfig) -> Option<String>,
    ) -> Option<std::path::PathBuf> {
        let home = self.daemon_user_home();
        let config = match (&self.remote, &self.there) {
            (Some(_), Some(there)) => Some(there.config.clone()),
            (Some(_), None) => None,
            (None, _) => crate::host::load_config(&self.paths).ok(),
        };
        config
            .and_then(|c| pick(&c.projects))
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
            .map(|d| match d.strip_prefix('~') {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => d.into(),
            })
    }

    /// Where Add Project's folder browser opens and clones go: Settings ▸
    /// Projects ▸ "Add project starts in", else the home folder.
    pub fn projects_base(&self) -> std::path::PathBuf {
        self.projects_setting(|p| p.base_dir.clone())
            .unwrap_or_else(|| self.daemon_user_home())
    }

    /// Where new projects (made from a name) go: Settings ▸ Projects ▸ "New
    /// projects go in", else ~/.aere-agents/projects.
    pub fn new_projects_dir(&self) -> std::path::PathBuf {
        self.projects_setting(|p| p.new_dir.clone())
            .unwrap_or_else(|| self.daemon_paths().projects_dir())
    }

    pub fn projects_parent(&self) -> String {
        // A browser session may only clone where projects are kept.
        let parent = if crate::host::IS_WEB {
            self.new_projects_dir()
        } else {
            self.projects_base()
        };
        parent.to_string_lossy().into_owned()
    }

    /// Ask (once) which GitHub account `gh` is signed in to.
    pub fn ensure_github_login(&mut self, cx: &mut Context<Self>) {
        if self.github_login.is_some() {
            return;
        }
        self.github_login = Some(None);
        self.request(Request::GitHubLogin, cx, |store, resp, cx| {
            if let Response::Text { text } = resp
                && !text.is_empty()
            {
                store.github_login = Some(Some(text));
                cx.notify();
            }
        });
    }

    /// What new threads in a project start with.
    pub fn set_project_defaults(
        &mut self,
        project_id: ProjectId,
        defaults: loft_protocol::ProjectDefaults,
        cx: &mut Context<Self>,
    ) {
        self.request(
            Request::SetProjectDefaults {
                project_id,
                defaults,
            },
            cx,
            |_, _, _| {},
        );
    }

    /// The person wants to hear nothing of this project's threads outside the
    /// app.
    pub fn is_muted(&self, project: &ProjectId) -> bool {
        let project = self.workspace.projects.iter().find(|p| p.id == *project);
        project.is_some_and(|project| project.is_muted)
    }

    pub fn mute_project(&mut self, project_id: ProjectId, is_muted: bool, cx: &mut Context<Self>) {
        let request = Request::MuteProject {
            project_id,
            is_muted,
        };
        self.request(request, cx, |_, _, _| {});
    }

    pub fn rename_project(&mut self, project_id: ProjectId, name: String, cx: &mut Context<Self>) {
        self.request(
            Request::RenameProject { project_id, name },
            cx,
            |_, _, _| {},
        );
    }

    /// The built-in "Chats" project (threads without a project): its root
    /// is Aere Agents' chats folder.
    pub fn is_chats(&self, project: &loft_protocol::Project) -> bool {
        let root = std::path::Path::new(&project.root_path);
        self.chats_dirs().iter().any(|dir| root == dir)
    }

    /// Its folder, as it is called and as it really is.
    fn chats_dirs(&self) -> [std::path::PathBuf; 2] {
        let dir = self.daemon_paths().chats_dir();
        if self.remote.is_some() {
            return [dir.clone(), dir];
        }
        // (This is asked for with every frame: the disk is looked at once, when the folder is there.)
        let known = self.chats_really.get().cloned();
        let really = known.or_else(|| {
            let really = loft_config::canonicalize(&dir).ok()?;
            Some(self.chats_really.get_or_init(|| really).clone())
        });
        [dir.clone(), really.unwrap_or(dir)]
    }

    /// A chat: a thread without a project (an unsent one is reused).
    /// What is typed in the chat `from` goes along.
    pub fn new_chat(&mut self, from: Option<ThreadId>, cx: &mut Context<Self>) {
        let chats = self.chats_projects();
        let from = from.filter(|from| self.is_unstarted(from));
        self.hear_of_set_aside();
        let blank = self
            .workspace
            .threads
            .iter()
            .filter(|t| !self.begins_once_placed(&t.id))
            .find(|t| chats.contains(&t.project_id) && is_blank(t, &self.set_aside))
            .map(|t| t.id.clone());
        // What was begun elsewhere gets a fresh one: this may be set up
        // already.
        if let Some(id) = blank.filter(|_| from.is_none()) {
            self.forgets_folders(&id, cx);
            self.select_thread(id, cx);
            return;
        }
        let revision = self.selection_revision;
        let new_pane = std::mem::take(&mut self.next_in_new_pane);
        self.request(
            Request::CreateChat {
                harness: self.usual_agent(),
                folder: None,
                own_copy: false,
            },
            cx,
            move |store, resp, cx| {
                if let Response::Thread { thread } = resp
                    && store.selection_revision == revision
                {
                    match from {
                        Some(from) => store.take_over(from, thread, new_pane, cx),
                        None => {
                            store.next_in_new_pane = new_pane;
                            store.select_thread(thread.id, cx);
                        }
                    }
                }
            },
        );
    }

    /// Open a new thread in `project_id`. It isn't really started until the
    /// first message, so an untouched one (no messages, no draft) is reused
    /// rather than piling up empty threads.
    /// What is typed in the chat `from` goes along.
    pub fn new_thread(
        &mut self,
        project_id: ProjectId,
        from: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        let from = from.filter(|from| self.is_unstarted(from));
        self.hear_of_set_aside();
        let blank = self
            .workspace
            .threads
            .iter()
            .filter(|t| !self.begins_once_placed(&t.id))
            .find(|t| t.project_id == project_id && is_blank(t, &self.set_aside))
            .map(|t| t.id.clone());
        // What was begun elsewhere gets a fresh one: this may be set up
        // already.
        if let Some(id) = blank.filter(|_| from.is_none()) {
            self.forgets_folders(&id, cx);
            self.select_thread(id, cx);
            return;
        }
        let revision = self.selection_revision;
        let new_pane = std::mem::take(&mut self.next_in_new_pane);
        self.request(
            Request::CreateThread {
                project_id,
                harness: self.usual_agent(),
                title: None,
            },
            cx,
            move |store, resp, cx| {
                if let Response::Thread { thread } = resp
                    && store.selection_revision == revision
                {
                    match from {
                        Some(from) => store.take_over(from, thread, new_pane, cx),
                        None => {
                            store.next_in_new_pane = new_pane;
                            store.select_thread(thread.id, cx);
                        }
                    }
                }
            },
        );
    }

    /// A new chat with the same agent, on the same model, in the same place ("/new"). `words`: what it begins with.
    pub fn new_chat_like(&mut self, thread_id: &ThreadId, words: String, cx: &mut Context<Self>) {
        let Some(like) = self.workspace.thread(thread_id).cloned() else {
            return;
        };
        let is_plain =
            (self.workspace.projects.iter()).any(|p| p.id == like.project_id && self.is_chats(p));
        let harness = like.harness.clone();
        let request = if is_plain {
            Request::CreateChat {
                harness,
                folder: like.folder.clone(),
                own_copy: like.workspace.is_apart(),
            }
        } else {
            Request::CreateThread {
                project_id: like.project_id.clone(),
                harness,
                title: None,
            }
        };
        let revision = self.selection_revision;
        let like_copy = like.workspace != loft_protocol::ThreadWorkspace::Local;
        self.request_result(request, cx, move |store, result, cx| {
            let thread = match result {
                Ok(Response::Thread { thread }) => thread,
                Ok(_) => return,
                Err(err) => {
                    store.fail(err.message, cx);
                    // What it was to begin with isn't lost.
                    if !words.is_empty() {
                        store.give_back(like.id, Outgoing::new(words, Vec::new()), cx);
                    }
                    return;
                }
            };
            let thread_id = thread.id.clone();
            if like.model != thread.model {
                let agent = Some(like.harness);
                let (thread_id, model) = (thread_id.clone(), like.model);
                let set = Request::SetModel {
                    thread_id,
                    model,
                    agent,
                };
                store.request(set, cx, |_, _, _| {});
            }
            // Its own copy of the folder, if this one had that.
            let is_copy = thread.workspace != loft_protocol::ThreadWorkspace::Local;
            if !is_plain && like_copy != is_copy {
                store.set_thread_workspace(thread_id.clone(), like_copy, None, cx);
            }
            let select = move |store: &mut Self, cx: &mut Context<Self>| {
                if store.selection_revision == revision {
                    store.select_thread(thread_id, cx);
                }
            };
            if words.is_empty() {
                return select(store, cx);
            }
            // There before it opens.
            let set = Request::SetDraft {
                thread_id: thread.id.clone(),
                text: words.clone(),
            };
            store.request_result(set, cx, move |store, result, cx| {
                select(store, cx);
                if result.is_err() {
                    let words = Outgoing::new(words, Vec::new());
                    store.give_back(thread.id, words, cx);
                }
            });
        });
    }

    /// The chat that plans `project`'s work, once there is one.
    pub fn coordinator(&self, project: &ProjectId) -> Option<&Thread> {
        (self.workspace.threads.iter()).find(|t| t.is_coordinator() && &t.project_id == project)
    }

    /// The project whose page shows: its coordinator's chat has the focus.
    pub fn project_shown(&self) -> Option<&ProjectId> {
        let thread = self.workspace.thread(self.selected.as_ref()?)?;
        thread.is_coordinator().then_some(&thread.project_id)
    }

    /// What `thread` goes by: a coordinator is its project's own chat, and is called what the project is.
    pub fn title_of(&self, thread: &Thread) -> String {
        let project = thread.is_coordinator().then(|| {
            let mut projects = self.workspace.projects.iter();
            projects.find(|p| p.id == thread.project_id)
        });
        match project.flatten() {
            Some(project) => project.name.clone(),
            None => thread.title.clone(),
        }
    }

    /// The engine isn't there. Whoever asked it something asks again when it is back.
    pub(crate) fn is_away(&self) -> bool {
        !matches!(self.conn, ConnState::Connected)
    }

    /// The project's page. No agent starts: its coordinator does with the first message.
    pub fn open_project(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        if let Some(id) = self.coordinator(&project_id).map(|t| t.id.clone()) {
            self.select_thread(id, cx);
            return;
        }
        let revision = self.selection_revision;
        let new_pane = std::mem::take(&mut self.next_in_new_pane);
        let open = Request::OpenCoordinator {
            project_id,
            harness: self.usual_agent(),
        };
        self.request(open, cx, move |store, resp, cx| {
            if let Response::Thread { thread } = resp
                && store.selection_revision == revision
            {
                store.next_in_new_pane = new_pane;
                store.select_thread(thread.id, cx);
            }
        });
    }

    /// The person answers one of the project's threads on its card in the coordinator's chat.
    pub fn press_card(
        &mut self,
        project_id: ProjectId,
        thread_id: ThreadId,
        request_id: RequestId,
        press: loft_protocol::CardPress,
        cx: &mut Context<Self>,
        not_taken: impl FnOnce(&mut Context<Self>) + 'static,
    ) {
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&thread_id, "answer");
        let now = cx.background_executor().now();
        self.requests_just_came.borrow_mut().start_over(now);
        if thread_id.is_there().is_some() {
            return self.press_there(&project_id, &thread_id, &request_id, press, cx, not_taken);
        }
        let request = Request::PressCard {
            project_id,
            thread_id,
            request_id,
            press,
        };
        self.request_result(request, cx, |store, result, cx| {
            if let Err(err) = result {
                store.fail(err.message, cx);
                not_taken(cx);
            }
        });
    }

    /// The person starts what is on a plan's card in `chat`: one `step`, or all.
    pub(crate) fn start_planned(
        &mut self,
        chat: Entity<ThreadState>,
        project_id: ProjectId,
        card: ItemId,
        step: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let pressed = (card.clone(), step);
        let is_new = chat.update(cx, |chat, cx| {
            cx.notify();
            chat.plans_starting.insert(pressed.clone())
        });
        if !is_new {
            return;
        }
        let there = chat.read(cx).model.as_ref().and_then(|model| {
            model.thread.id.is_there()?;
            let item = model.items.iter().find(|item| item.id == card)?;
            let ItemBody::Card { card, .. } = &item.body else {
                return None;
            };
            Some((model.thread.id.clone(), card.clone()))
        });
        if let Some((id, card)) = there {
            return self.start_planned_there(&id, &card, step, cx, move |cx| {
                chat.update(cx, |chat, cx| {
                    chat.plans_starting.remove(&pressed);
                    cx.notify();
                });
            });
        }
        let request = Request::StartPlanned {
            project_id,
            card,
            step,
        };
        self.request_result(request, cx, move |store, result, cx| {
            chat.update(cx, |chat, cx| {
                chat.plans_starting.remove(&pressed);
                cx.notify();
            });
            if let Err(err) = result {
                store.fail(err.message, cx);
            }
        });
    }

    /// Nothing is left for a thread to do, or there is again: one of a project is resolved, a chat is put away.
    pub fn set_done(&mut self, thread_id: ThreadId, resolved: bool, cx: &mut Context<Self>) {
        let thread = self.workspace.thread(&thread_id);
        // A project keeps its own chat.
        if thread.is_some_and(Thread::is_coordinator) {
            return;
        }
        if !resolved && thread.is_some_and(|t| t.status == ThreadStatus::Archived) {
            if thread.is_some_and(|t| t.number().is_none()) {
                self.unarchive_thread(thread_id, cx);
                return;
            }
            // The project's page stays. It may have been done besides.
            let is_resolved = thread.is_some_and(Thread::is_resolved);
            let request = Request::UnarchiveThread {
                thread_id: thread_id.clone(),
            };
            self.request_result(request, cx, move |store, result, cx| match result {
                Ok(_) if is_resolved => {
                    let request = Request::SetThreadResolved {
                        thread_id,
                        resolved: false,
                    };
                    store.request(request, cx, |_, _, _| {});
                }
                Ok(_) => {}
                Err(err) => store.notify_result(Err(err), cx),
            });
            return;
        }
        if resolved && thread.is_some_and(|t| t.number().is_none()) {
            self.close_chat(thread_id, false, cx);
            return;
        }
        let request = Request::SetThreadResolved {
            thread_id: thread_id.clone(),
            resolved,
        };
        self.request(request, cx, move |store, _, cx| {
            // Done with it: the list is there again. (One that its agent resolves while it is read stays.)
            if resolved && store.thread_beside() == Some(&thread_id) {
                cx.emit(StoreEvent::DoneBeside);
            }
        });
    }

    /// Another window may have set some aside meanwhile.
    fn hear_of_set_aside(&mut self) {
        let there = load_list::<ThreadId>(&self.paths, "set_aside");
        self.set_aside.extend(there);
    }

    fn is_unstarted(&self, id: &ThreadId) -> bool {
        (self.workspace.thread(id)).is_some_and(|t| !t.is_started() && !t.is_coordinator())
    }

    /// The blank thread `to` is for what was begun in the chat `from`. It
    /// shows once it is set up the same; if that fails, all stays as it was.
    fn take_over(&mut self, from: ThreadId, to: Thread, new_pane: bool, cx: &mut Context<Self>) {
        let Some(old) = self.workspace.thread(&from) else {
            return;
        };
        let steps = match self.picked.get(&from) {
            Some(picked) => picked.steps(old, &to),
            None => Picked::default().steps(old, &to),
        };
        let revision = self.selection_revision;
        self.set_aside.insert(to.id.clone());
        self.save_sidebar();
        self.one_by_one(steps.into_iter(), cx, move |store, cx| {
            if store.selection_revision != revision || !store.is_unstarted(&from) {
                return;
            }
            store.set_aside.remove(&to.id);
            store.next_in_new_pane = new_pane;
            store.moved = Some((from, to.id.clone()));
            store.select_thread(to.id, cx);
        });
    }

    /// What was begun in `from` is in `to` now.
    /// `shown`: the browser tab it showed.
    pub fn moved_over(
        &mut self,
        from: ThreadId,
        to: &ThreadId,
        shown: Option<loft_protocol::PageId>,
        cx: &mut Context<Self>,
    ) {
        if let Some(picked) = self.picked.remove(&from) {
            self.picked.insert(to.clone(), picked);
        }
        let thread = self.workspace.thread(&from);
        if thread.is_some_and(|t| t.draft_text().is_some()) {
            self.set_draft(from.clone(), String::new(), cx);
        }
        self.set_aside.insert(from.clone());
        self.save_sidebar();
        self.move_pages(from, to.clone(), shown, cx);
    }

    /// The browser tabs of `from` open in `to` and close where they were:
    /// each project has a browser of its own, which runs while it has a tab.
    /// They load anew there, signed in to what that project is.
    fn move_pages(
        &mut self,
        from: ThreadId,
        to: ThreadId,
        shown: Option<loft_protocol::PageId>,
        cx: &mut Context<Self>,
    ) {
        if !self.pages_allowed() {
            return;
        }
        let list = Request::PageList {
            thread_id: from.clone(),
        };
        self.request_result(list, cx, move |store, answer, cx| {
            let Ok(Response::Pages { mut pages }) = answer else {
                return;
            };
            // A message was on its way there: its agent may be using them.
            if store.is_unstarted(&from) {
                // The last one opened is the one an agent is asked about.
                pages.sort_by_key(|p| Some(&p.id) == shown.as_ref());
                store.next_page(pages.into_iter(), to, cx);
            }
        });
    }

    fn next_page(
        &mut self,
        mut pages: std::vec::IntoIter<loft_protocol::PageInfo>,
        to: ThreadId,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = pages.next() else {
            return;
        };
        let close = Request::PageClose {
            id: page.id.clone(),
        };
        let Some(open) = same_page(&page, &to) else {
            // On its way to an address that isn't known yet: it stays.
            if !page.loading {
                self.request_result(close, cx, |_, _, _| {});
            }
            return self.next_page(pages, to, cx);
        };
        self.request_result(open, cx, move |store, opened, cx| {
            // One that can't open there stays.
            if opened.is_ok() {
                store.request_result(close, cx, |_, _, _| {});
            }
            store.next_page(pages, to, cx);
        });
    }

    /// Each once the one before is done; `then`, if none failed.
    fn one_by_one(
        &mut self,
        mut steps: std::vec::IntoIter<Request>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        match steps.next() {
            None => then(self, cx),
            Some(step) => self.request(step, cx, move |store, _, cx| {
                store.one_by_one(steps, cx, then)
            }),
        }
    }

    /// Remember a choice made in a chat that hasn't begun.
    fn pick(&mut self, thread_id: &ThreadId, pick: impl FnOnce(&mut Picked)) {
        let thread = self.workspace.thread(thread_id);
        if thread.is_some_and(|t| !t.is_started()) {
            pick(self.picked.entry(thread_id.clone()).or_default());
        } else {
            self.picked.remove(thread_id);
        }
    }

    /// Switch a thread to another harness (before its first message, or
    /// between turns with cross-harness context handoff).
    /// The agent that was picked last for a thread, though another may still
    /// have to stop there.
    pub(crate) fn agent_to_be(&self, thread: &ThreadId) -> Option<&HarnessId> {
        let choosing = self.choosing.get(thread);
        (choosing.and_then(|c| c.on_its_way()))
            .or_else(|| self.workspace.thread(thread).map(|t| &t.harness))
    }

    pub fn set_thread_harness(
        &mut self,
        thread_id: ThreadId,
        harness: HarnessId,
        cx: &mut Context<Self>,
    ) {
        let started = self
            .threads
            .get(&thread_id)
            .and_then(|t| t.read(cx).model.as_ref())
            .is_some_and(|m| !m.turns.is_empty());
        if !started {
            self.default_harness = harness.clone();
        } else {
            self.choosing
                .entry(thread_id.clone())
                .or_default()
                .pick(harness.clone());
        }
        let picked = self.picked.get(&thread_id).and_then(|p| p.harness.as_ref());
        let now = picked.or_else(|| self.workspace.thread(&thread_id).map(|t| &t.harness));
        if now != Some(&harness) {
            self.pick(&thread_id, |p| p.switch_agent(harness.clone()));
        }
        let set = Request::SetThreadHarness {
            thread_id: thread_id.clone(),
            harness,
            model: None,
            effort: None,
        };
        self.choose(thread_id, set, cx);
    }

    /// Set something of the agent that is being picked for a thread.
    fn choose(&mut self, thread_id: ThreadId, set: Request, cx: &mut Context<Self>) {
        let Some(choosing) = self.choosing.get_mut(&thread_id) else {
            return self.request(set, cx, |_, _, _| {});
        };
        choosing.asked();
        self.request_result(set, cx, move |store, set, cx| {
            if let Err(err) = set {
                store.choosing.remove(&thread_id);
                return store.fail(err.message, cx);
            }
            if let Some(choosing) = store.choosing.get_mut(&thread_id) {
                choosing.answered();
            }
            store.goes_on(thread_id, cx);
        });
    }

    /// The list of agents was closed: whoever was picked in it goes on, if the
    /// one before was cut off.
    pub fn agent_chosen(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        if let Some(choosing) = self.choosing.get_mut(&thread_id) {
            choosing.closed();
            self.goes_on(thread_id, cx);
        }
    }

    /// With the model and the mode picked for it, not before.
    fn goes_on(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let to = (self.choosing.get(&thread_id)).and_then(crate::picks_up::Choosing::goes_on);
        if to.is_some() {
            self.choosing.remove(&thread_id);
            self.hand_off(thread_id, to, cx);
        }
    }

    /// Like [`Self::request`], but the callback also gets errors.
    pub(crate) fn request_result(
        &mut self,
        body: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Response, ErrorBody>, &mut Context<Self>) + 'static,
    ) {
        let client = self.client.clone();
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::send(&body);
        #[cfg(all(test, feature = "test-support"))]
        if let Some(engine) = &self.stand_in {
            let result = engine(&body);
            let held = crate::items::built::held();
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                held.await;
                let _ = this.update(cx, |store, cx| then(store, result, cx));
            })
            .detach();
            return;
        }
        let fut: std::pin::Pin<Box<dyn Future<Output = Result<Response, ErrorBody>>>> = match client
        {
            Some(client) => Box::pin(client.request(body)),
            None => Box::pin(async {
                Err(ErrorBody::new(
                    loft_protocol::ErrorCode::Internal,
                    "not connected to aere-agentsd",
                ))
            }),
        };
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result = fut.await;
            let _ = this.update(cx, |store, cx| then(store, result, cx));
        })
        .detach();
    }

    /// An error toast in this store's windows.
    pub fn toast_error(&mut self, message: String, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::Notify {
            message,
            error: true,
        });
    }

    fn notify_result(&mut self, result: Result<String, ErrorBody>, cx: &mut Context<Self>) {
        let (message, error) = match result {
            Ok(message) => (message, false),
            Err(err) => (err.message, true),
        };
        cx.emit(StoreEvent::Notify { message, error });
    }

    /// Refresh a project's branch list.
    pub fn fetch_branches(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        if !self.branches_loading.insert(project_id.clone()) {
            return;
        }
        let body = Request::ListBranches {
            project_id: project_id.clone(),
        };
        self.request_result(body, cx, move |store, result, cx| {
            store.branches_loading.remove(&project_id);
            if let Ok(Response::Branches { branches }) = result {
                store.branches.insert(project_id, branches);
                cx.notify();
            }
        });
    }

    /// Load a project's branches once.
    pub fn ensure_branches(&mut self, project_id: &ProjectId, cx: &mut Context<Self>) {
        if !self.branches.contains_key(project_id) {
            self.fetch_branches(project_id.clone(), cx);
        }
    }

    /// Project checkout or a new worktree (before the first message),
    /// starting from `base` (`None` = the main branch).
    pub fn set_thread_workspace(
        &mut self,
        thread_id: ThreadId,
        worktree: bool,
        base: Option<loft_protocol::WorktreeBase>,
        cx: &mut Context<Self>,
    ) {
        let body = Request::SetThreadWorkspace {
            thread_id,
            worktree,
            base,
        };
        self.request_result(body, cx, |store, result, cx| {
            if let Err(err) = result {
                store.notify_result(Err(err), cx);
            }
        });
    }

    /// Squash-merge a worktree thread back into its base branch.
    pub fn merge_thread(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let body = Request::MergeThread {
            thread_id,
            message: None,
        };
        self.request_result(body, cx, |store, result, cx| {
            let result = result.map(|r| match r {
                Response::Text { text } => text,
                _ => "Merged".into(),
            });
            store.notify_result(result, cx);
        });
    }

    /// Remove a worktree whose work is in its base (and per the settings
    /// its branch); the thread stays and gets a new one with its next
    /// message.
    pub fn clean_up_worktree(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let body = Request::CleanUpWorktree { thread_id };
        self.request_result(body, cx, |store, result, cx| {
            let result = result.map(|r| match r {
                Response::Thread { thread } => match thread.workspace {
                    loft_protocol::ThreadWorkspace::Released { tip: Some(_), .. } => {
                        "Worktree and branch removed".into()
                    }
                    _ => "Worktree removed".into(),
                },
                _ => "Worktree removed".into(),
            });
            store.notify_result(result, cx);
        });
    }

    /// Bring back the branch a worktree cleanup deleted.
    pub fn restore_branch(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let body = Request::RestoreBranch { thread_id };
        self.request_result(body, cx, |store, result, cx| {
            store.notify_result(result.map(|_| "Branch restored".into()), cx);
        });
    }

    /// Worktrees and branches no active thread works in, into
    /// `worktree_leftovers` (`None` while asking).
    pub fn fetch_worktree_leftovers(&mut self, cx: &mut Context<Self>) {
        self.worktree_leftovers = None;
        cx.notify();
        self.request_result(Request::WorktreeLeftovers, cx, |store, result, cx| {
            match result {
                Ok(Response::WorktreeLeftovers { leftovers }) => {
                    store.worktree_leftovers = Some(leftovers);
                }
                Ok(_) => store.worktree_leftovers = Some(Vec::new()),
                Err(err) => {
                    store.worktree_leftovers = Some(Vec::new());
                    store.notify_result(Err(err), cx);
                }
            }
            cx.notify();
        });
    }

    /// Remove these leftovers (each checked again by the daemon), then
    /// list what is left.
    pub fn remove_worktree_leftovers(
        &mut self,
        leftovers: Vec<loft_protocol::WorktreeLeftover>,
        cx: &mut Context<Self>,
    ) {
        let body = Request::RemoveWorktreeLeftovers { leftovers };
        self.request_result(body, cx, |store, result, cx| {
            let result = result.map(|r| match r {
                Response::Text { text } => text,
                _ => "Removed".into(),
            });
            store.notify_result(result, cx);
            store.fetch_worktree_leftovers(cx);
        });
    }

    /// Fork into `harness` (ADR-0011) and open it with context already saved.
    /// `at_turn` forks from the end of that turn instead of the latest.
    pub fn fork_thread(
        &mut self,
        thread_id: ThreadId,
        harness: HarnessId,
        at_turn: Option<loft_protocol::TurnId>,
        cx: &mut Context<Self>,
    ) {
        if self.forking {
            return;
        }
        self.forking = true;
        cx.emit(StoreEvent::Progress {
            message: Some("Creating fork…".into()),
        });
        let body = Request::ForkThread {
            thread_id,
            harness: Some(harness),
            share_workspace: false,
            at_turn,
        };
        self.request_result(body, cx, |store, result, cx| {
            store.forking = false;
            cx.emit(StoreEvent::Progress { message: None });
            match result {
                Ok(Response::Forked { thread, .. }) => {
                    store.select_thread(thread.id.clone(), cx);
                    cx.emit(StoreEvent::FocusComposer {
                        thread_id: thread.id,
                    });
                }
                Ok(_) => {}
                Err(err) => store.notify_result(Err(err), cx),
            }
        });
    }

    pub fn rename_thread(&mut self, thread_id: ThreadId, title: String, cx: &mut Context<Self>) {
        let body = Request::RenameThread { thread_id, title };
        self.request_result(body, cx, |store, result, cx| {
            if let Err(err) = result {
                store.notify_result(Err(err), cx);
            }
        });
    }

    /// Restore the thread's files to before `turn_id`.
    /// Ask what a failed turn asked again, as a new turn.
    pub fn retry_turn(
        &mut self,
        thread_id: ThreadId,
        turn_id: loft_protocol::TurnId,
        cx: &mut Context<Self>,
    ) {
        self.request(Request::RetryTurn { thread_id, turn_id }, cx, |_, _, _| {});
    }

    pub fn revert_turn(
        &mut self,
        thread_id: ThreadId,
        turn_id: loft_protocol::TurnId,
        cx: &mut Context<Self>,
    ) {
        let body = Request::RevertTurn { thread_id, turn_id };
        self.request_result(body, cx, |store, result, cx| {
            let result = result.map(|r| match r {
                Response::Text { text } => text,
                _ => "Files restored".into(),
            });
            store.notify_result(result, cx);
        });
    }

    /// Have Aere Agents ask GitHub about the thread's pull request now (or
    /// look for one on its branch). What is new comes as a thread update;
    /// no pull request, or no `gh`, is nothing to tell the user.
    pub fn refresh_pull_request(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        self.request_result(Request::RefreshPullRequest { thread_id }, cx, |_, _, _| {});
    }

    /// Push the worktree branch and open a PR with `gh`; opens it in the
    /// browser when done. The thread shows it from then on (it comes with
    /// the thread's update).
    pub fn create_pull_request(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        cx.emit(StoreEvent::Progress {
            message: Some("Pushing and opening a pull request…".into()),
        });
        self.request_result(
            Request::CreatePullRequest { thread_id },
            cx,
            |store, result, cx| {
                cx.emit(StoreEvent::Progress { message: None });
                match result {
                    Ok(Response::Text { text: url }) => {
                        // What `gh` printed (on another computer, maybe).
                        crate::file_links::open_outside(&url, cx);
                        store.notify_result(Ok(format!("Pull request: {url}")), cx);
                    }
                    Ok(_) => {}
                    Err(err) => store.notify_result(Err(err), cx),
                }
            },
        );
    }

    /// A thread is gone for good: close its pane and drop what we held for
    /// it, so nothing asks the daemon about it again.
    fn forget_thread(
        &mut self,
        thread_id: &ThreadId,
        next: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        self.show_instead(thread_id, next, cx);
        self.opened.retain(|id| id != thread_id);
        self.threads.remove(thread_id);
        self.unread.remove(thread_id);
        self.unsent.remove(thread_id);
        let subs: Vec<u64> = self
            .subs
            .iter()
            .filter(|(_, id)| *id == thread_id)
            .map(|(sub, _)| *sub)
            .collect();
        for sub in subs {
            self.subs.remove(&sub);
            if let Some(client) = &self.client {
                client.unsubscribe(sub);
            }
        }
        cx.notify();
    }

    // -- the queue (the daemon holds it; `ThreadModel::queue` mirrors it) ----

    /// Hold a message until the running turn completes (the daemon sends
    /// it then, whether or not this window is still open). If the daemon
    /// doesn't take it, it goes back to the composer.
    pub fn enqueue(&mut self, thread_id: ThreadId, message: Outgoing, cx: &mut Context<Self>) {
        self.queue(thread_id, message, None, cx);
    }

    /// What the person typed in the message box with the question `asked`
    /// before them: the answer to that. If it no longer waits, a message.
    pub fn answer(
        &mut self,
        thread_id: ThreadId,
        asked: RequestId,
        message: Outgoing,
        cx: &mut Context<Self>,
    ) {
        self.queue(thread_id, message, Some(asked), cx);
    }

    fn queue(
        &mut self,
        thread_id: ThreadId,
        message: Outgoing,
        answers: Option<RequestId>,
        cx: &mut Context<Self>,
    ) {
        let body = Request::Enqueue {
            thread_id: thread_id.clone(),
            text: message.text.clone(),
            attachments: message.attachments(),
            answers,
            reply: message.reply.clone(),
        };
        self.hand_over(thread_id, message, body, cx, |_, _, _, _| false);
    }

    /// A message into the running turn. If it can't go in (the agent can't
    /// take one mid-turn, say), it waits in the queue instead, and nothing
    /// is lost.
    pub fn steer(&mut self, thread_id: ThreadId, message: Outgoing, cx: &mut Context<Self>) {
        let body = Request::Steer {
            thread_id: thread_id.clone(),
            text: message.text.clone(),
            attachments: message.attachments(),
            reply: message.reply.clone(),
        };
        self.hand_over(
            thread_id,
            message,
            body,
            cx,
            |store, thread_id, message, cx| {
                store.enqueue(thread_id, message, cx);
                true
            },
        );
    }

    /// Send `body`, which carries `message`. Refused: `otherwise` may deal
    /// with it (and say so); if it doesn't, the message goes back to the
    /// composer.
    fn hand_over(
        &mut self,
        thread_id: ThreadId,
        message: Outgoing,
        body: Request,
        cx: &mut Context<Self>,
        otherwise: fn(&mut Self, ThreadId, Outgoing, &mut Context<Self>) -> bool,
    ) {
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::send(&body);
        #[cfg(all(test, feature = "test-support"))]
        if (self.stand_in.as_ref()).is_some_and(|engine| engine(&body).is_ok()) {
            cx.emit(StoreEvent::Sent { thread_id });
            return;
        }
        let Some(client) = self.client.clone() else {
            self.give_back(thread_id, message, cx);
            return;
        };
        let fut = client.request(body);
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let result = fut.await;
            let _ = this.update(cx, |store, cx| {
                let Err(err) = result else {
                    return cx.emit(StoreEvent::Sent { thread_id });
                };
                store.fail(err.message, cx);
                if !otherwise(store, thread_id.clone(), message.clone(), cx) {
                    store.give_back(thread_id, message, cx);
                }
            });
        })
        .detach();
    }

    /// A message that reached nobody goes back to the message box.
    pub(crate) fn give_back(
        &mut self,
        thread_id: ThreadId,
        message: Outgoing,
        cx: &mut Context<Self>,
    ) {
        self.unsent
            .entry(thread_id.clone())
            .or_default()
            .push(message);
        cx.emit(StoreEvent::Unsent { thread_id });
    }

    /// A queued message as the daemon holds it.
    pub fn queued(
        &self,
        thread_id: &ThreadId,
        id: u64,
        cx: &gpui_kit::App,
    ) -> Option<loft_protocol::QueuedMessage> {
        let thread = self.threads.get(thread_id)?.read(cx);
        thread
            .model
            .as_ref()?
            .queue
            .iter()
            .find(|m| m.id == id)
            .cloned()
    }

    /// Take a queued message out of line. (One that went in the meantime isn't there any more: nothing to say.)
    pub fn dequeue(&mut self, thread_id: &ThreadId, id: u64, cx: &mut Context<Self>) {
        let thread_id = thread_id.clone();
        let body = Request::Dequeue { thread_id, id };
        self.request_result(body, cx, |store, result, cx| match result {
            Err(err) if err.code != loft_protocol::ErrorCode::NotFound => {
                store.fail(err.message, cx)
            }
            _ => {}
        });
    }

    /// Everything the person has in line goes now, message `first` before the rest. A turn that runs is stopped for it.
    pub fn send_queue_now(
        &mut self,
        thread_id: ThreadId,
        first: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.request(Request::SendQueueNow { thread_id, first }, cx, |_, _, _| {});
    }

    /// A message behind those that wait, and then all of them now.
    pub fn enqueue_and_send(
        &mut self,
        thread_id: ThreadId,
        message: Outgoing,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = self.once_placed(&thread_id, message, cx) else {
            return;
        };
        let body = Request::Enqueue {
            thread_id: thread_id.clone(),
            text: message.text.clone(),
            attachments: message.attachments(),
            answers: None,
            reply: message.reply.clone(),
        };
        self.request_result(body, cx, move |store, result, cx| match result {
            Ok(_) => {
                let sent = thread_id.clone();
                cx.emit(StoreEvent::Sent { thread_id: sent });
                store.send_queue_now(thread_id, None, cx);
            }
            Err(err) => {
                store.fail(err.message, cx);
                store.give_back(thread_id, message, cx);
            }
        });
    }

    /// Send a queued message now: into the running turn (the agent reads
    /// it at its next step; nothing stops), or as the next turn when none
    /// is running. The rest stay queued.
    pub fn send_queued_now(&mut self, thread_id: ThreadId, id: u64, cx: &mut Context<Self>) {
        self.request(Request::SendQueued { thread_id, id }, cx, |_, _, _| {});
    }

    /// Move queued message `id` to where message `to` is (moving down, it
    /// lands after it; up, before). The first in line goes next. By id, so
    /// a message sent meanwhile doesn't shift the wrong one.
    pub fn move_queued(&mut self, thread_id: &ThreadId, id: u64, to: u64, cx: &mut Context<Self>) {
        let thread_id = thread_id.clone();
        self.request(Request::MoveQueued { thread_id, id, to }, cx, |_, _, _| {});
    }

    /// For a thread its agent's usage limit stopped: carry on by itself
    /// when the limit resets, or don't.
    pub fn resume_at_reset(&mut self, thread_id: ThreadId, on: bool, cx: &mut Context<Self>) {
        self.request(Request::ResumeAtReset { thread_id, on }, cx, |_, _, _| {});
    }

    /// The answer when a thread's agent is nearly out of its plan: `to` goes
    /// on, or (`None`) nobody else does.
    pub fn hand_off(&mut self, thread_id: ThreadId, to: Option<HarnessId>, cx: &mut Context<Self>) {
        self.request(Request::HandOff { thread_id, to }, cx, |_, _, _| {});
    }

    /// Say something in a thread as the user, from outside the composer
    /// (a button in a view the agent drew): sent now, or queued behind the
    /// turn that is running, as a typed message would be.
    ///
    /// In a project it goes into the composer instead: the person's word
    /// allows more there than the click on a button that an agent named.
    pub fn say(&mut self, thread_id: ThreadId, text: String, cx: &mut Context<Self>) {
        let is_plain = self.threads.get(&thread_id).is_some_and(|t| {
            let model = &t.read(cx).model;
            model.as_ref().is_some_and(|m| m.thread.role.is_none())
        });
        if !is_plain {
            self.give_back(thread_id, Outgoing::new(text, Vec::new()), cx);
            return;
        }
        let running = self.threads.get(&thread_id).is_some_and(|t| {
            t.read(cx)
                .model
                .as_ref()
                .is_some_and(|m| m.running_turn().is_some())
        });
        if running {
            self.enqueue(thread_id, Outgoing::new(text, Vec::new()), cx);
        } else {
            self.send_message(thread_id, text, Vec::new(), cx);
        }
    }

    /// Send a composer message; if the daemon refuses it (or we're
    /// disconnected), put its text and images back into the composer so
    /// nothing typed is lost.
    pub fn send_outgoing(
        &mut self,
        thread_id: ThreadId,
        message: Outgoing,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = self.once_placed(&thread_id, message, cx) else {
            return;
        };
        let body = Request::SendMessage {
            thread_id: thread_id.clone(),
            text: message.text.clone(),
            attachments: message.attachments(),
        };
        self.hand_over(thread_id, message, body, cx, |_, _, _, _| false);
    }

    pub fn send_message(
        &mut self,
        thread_id: ThreadId,
        text: String,
        attachments: Vec<Attachment>,
        cx: &mut Context<Self>,
    ) {
        let body = Request::SendMessage {
            thread_id,
            text,
            attachments,
        };
        self.request(body, cx, |_, _, _| {});
    }

    pub fn set_permission_mode(
        &mut self,
        thread_id: ThreadId,
        mode: Option<loft_protocol::PermissionMode>,
        id: Option<String>,
        agent: HarnessId,
        cx: &mut Context<Self>,
    ) {
        self.pick(&thread_id, |p| p.mode = Some((mode, id.clone())));
        let set = Request::SetPermissionMode {
            thread_id: thread_id.clone(),
            mode,
            id,
            agent: Some(agent),
        };
        self.choose(thread_id, set, cx);
    }

    /// Compact idle threads before a message (`threads.compact_when_idle`,
    /// for every thread); the daemon reads it at the next message.
    pub fn set_compact_when_idle(&mut self, on: bool, cx: &mut Context<Self>) {
        // Off is the default.
        let value = if on {
            loft_config::SettingValue::Bool(true)
        } else {
            loft_config::SettingValue::Unset
        };
        if let Err(err) =
            crate::host::write_setting(&self.paths, &["threads", "compact_when_idle"], value)
        {
            self.fail(format!("Couldn't save: {err:#}"), cx);
            return;
        }
        self.threads_config.compact_when_idle = on;
        self.request(Request::ReloadConfig, cx, |_, _, _| {});
        cx.notify();
    }

    pub fn set_model(
        &mut self,
        thread_id: ThreadId,
        model: Option<String>,
        agent: HarnessId,
        cx: &mut Context<Self>,
    ) {
        self.pick(&thread_id, |p| p.model = Some(model.clone()));
        let set = Request::SetModel {
            thread_id: thread_id.clone(),
            model,
            agent: Some(agent),
        };
        self.choose(thread_id, set, cx);
    }

    pub fn set_effort(
        &mut self,
        thread_id: ThreadId,
        effort: Option<String>,
        agent: HarnessId,
        cx: &mut Context<Self>,
    ) {
        self.pick(&thread_id, |p| p.effort = Some(effort.clone()));
        let set = Request::SetEffort {
            thread_id: thread_id.clone(),
            effort,
            agent: Some(agent),
        };
        self.choose(thread_id, set, cx);
    }

    /// Stop one running subagent.
    pub fn stop_subagent(&mut self, thread_id: ThreadId, item_id: ItemId, cx: &mut Context<Self>) {
        self.request(
            Request::StopSubagent { thread_id, item_id },
            cx,
            |_, _, _| {},
        );
    }

    /// Stops what runs in this chat, here or on another machine.
    pub fn interrupt(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        if let Some((machine, chat)) = thread_id.is_there() {
            let act = loft_protocol::MachineAct::Stop { chat: chat.into() };
            return self.do_there(machine, act, cx);
        }
        self.request(Request::Interrupt { thread_id }, cx, |_, _, _| {});
    }

    /// Stops what works on in this chat though its answer is over.
    pub fn stop_work(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        self.request(Request::StopWork { thread_id }, cx, |_, _, _| {});
    }

    pub fn respond(
        &mut self,
        thread_id: ThreadId,
        request_id: RequestId,
        decision: DecisionKind,
        cx: &mut Context<Self>,
    ) {
        self.respond_with(thread_id, request_id, decision, None, cx, |_, _| {});
    }

    /// Answer a request, with answers to its questions or feedback on its
    /// plan.
    pub fn respond_with(
        &mut self,
        thread_id: ThreadId,
        request_id: RequestId,
        decision: DecisionKind,
        reply: Option<loft_protocol::RequestReply>,
        cx: &mut Context<Self>,
        not_taken: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&thread_id, "answer");
        let now = cx.background_executor().now();
        self.requests_just_came.borrow_mut().start_over(now);
        let sets_up_a_browser = decision == DecisionKind::AllowOnce
            && self.threads.get(&thread_id).is_some_and(|state| {
                let model = state.read(cx).model.as_ref();
                model.is_some_and(|model| {
                    let mut requests = model.requests.iter();
                    requests.any(|r| r.id == request_id && r.sets_up_a_browser())
                })
            });
        let allowed = matches!(
            decision,
            DecisionKind::AllowOnce | DecisionKind::AllowSession
        );
        let request = Request::RespondRequest {
            thread_id,
            request_id,
            decision,
            reply,
        };
        self.request_result(request, cx, move |store, result, cx| {
            if let Err(err) = result {
                store.fail(err.message, cx);
                not_taken(store, cx);
                return;
            }
            if sets_up_a_browser {
                store.browser_allowed(cx);
            }
            if allowed {
                // It may have been for the project's own commands: the
                // daemon is asked again, which keeps them.
                store.commands.retain(|_, listed| listed.is_none());
            }
        });
    }

    /// The person's yes to a change an agent wants, with the keys they typed.
    /// Only its card says it (`ask/change.rs`), and hears how it went.
    pub(crate) fn allow_change(
        &mut self,
        thread_id: ThreadId,
        request_id: RequestId,
        keys: std::collections::BTreeMap<String, loft_protocol::SecretString>,
        cx: &mut Context<Self>,
        told: crate::ask::change::Told,
    ) {
        let request = Request::AllowChange {
            thread_id,
            request_id,
            keys,
        };
        self.request_result(request, cx, |_, result, cx| {
            told(result.map(|_| ()).map_err(|err| err.message), cx)
        });
    }

    pub(crate) fn deny_change(
        &mut self,
        thread_id: ThreadId,
        request_id: RequestId,
        cx: &mut Context<Self>,
        told: crate::ask::change::Told,
    ) {
        let request = Request::RespondRequest {
            thread_id,
            request_id,
            decision: DecisionKind::Deny,
            reply: None,
        };
        self.request_result(request, cx, |_, result, cx| {
            told(result.map(|_| ()).map_err(|err| err.message), cx)
        });
    }

    /// Submit (or cancel) an out-of-band secret request. The value goes
    /// straight to the daemon for host-side delivery and never enters chat
    /// history, transcripts, or logs.
    pub fn submit_secret(
        &mut self,
        thread_id: ThreadId,
        request_id: RequestId,
        value: Option<loft_protocol::SecretString>,
        cx: &mut Context<Self>,
        on_result: impl FnOnce(Result<(), String>, &mut AsyncApp) + 'static,
    ) {
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&thread_id, "answer");
        let Some(client) = self.client.clone() else {
            return;
        };
        let fut = client.request(Request::SubmitSecret {
            thread_id,
            request_id,
            value,
        });
        cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| match fut.await {
                Ok(_) => on_result(Ok(()), cx),
                Err(err) => {
                    let msg = err.message.clone();
                    let _ = this.update(cx, |store, cx| store.fail(err.message, cx));
                    on_result(Err(msg), cx);
                }
            },
        )
        .detach();
    }
}

/// Drain client events into the store until the connection ends.
async fn pump(
    this: WeakEntity<AppStore>,
    mut rx: UnboundedReceiver<ClientEvent>,
    cx: &mut AsyncApp,
) {
    while let Some(event) = rx.recv().await {
        let disconnected = matches!(event, ClientEvent::Disconnected);
        if this
            .update(cx, |store, cx| store.on_client_event(event, cx))
            .is_err()
        {
            return;
        }
        if disconnected {
            return;
        }
    }
}

fn sidebar_file(paths: &Paths) -> std::path::PathBuf {
    paths.home.join("ui-sidebar.json")
}

fn load_list<T: serde::de::DeserializeOwned>(paths: &Paths, key: &str) -> Vec<T> {
    crate::host::read(&sidebar_file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get(key).cloned())
        .and_then(|v| serde_json::from_value::<Vec<T>>(v).ok())
        .unwrap_or_default()
}

fn load_folded_threads(paths: &Paths) -> std::collections::HashSet<ThreadId> {
    crate::host::read(&sidebar_file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("folded_threads").cloned())
        .and_then(|v| serde_json::from_value::<Vec<ThreadId>>(v).ok())
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn load_inbox_read(paths: &Paths) -> HashMap<ThreadId, i64> {
    crate::host::read(&sidebar_file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("inbox_read").cloned())
        .and_then(|v| serde_json::from_value::<HashMap<String, i64>>(v).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|(id, at)| (ThreadId(id), at))
        .collect()
}

/// Where on a pane a dragged thread is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

/// What a turn's work came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkStats {
    pub steps: usize,
    pub reads: usize,
    pub edits: usize,
    pub commands: usize,
    pub searches: usize,
    pub fetches: usize,
    pub mcp: usize,
    pub agents: usize,
    pub other: usize,
}

impl WorkStats {
    /// "Read 6 files, ran 4 commands": the most telling three.
    pub fn label(&self) -> Option<String> {
        let kinds = [
            (self.edits, "edited", "file", "files"),
            (self.reads, "read", "file", "files"),
            (self.commands, "ran", "command", "commands"),
            (self.searches, "ran", "search", "searches"),
            (self.agents, "ran", "agent", "agents"),
            (self.fetches, "read", "page", "pages"),
            (self.mcp, "used", "tool", "tools"),
            (self.other, "used", "tool", "tools"),
        ];
        let said: Vec<String> = kinds
            .into_iter()
            .filter(|(n, ..)| *n > 0)
            .take(3)
            .map(|(n, verb, one, many)| format!("{verb} {n} {}", if n == 1 { one } else { many }))
            .collect();
        let text = said.join(", ");
        let first = text.chars().next()?.to_uppercase();
        Some(first.chain(text.chars().skip(1)).collect())
    }
}

/// A display row in the timeline. Consecutive tool calls fold into one
/// group row; each finished turn gets a footer row.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Item(usize),
    /// A run of top-level tool calls (item indices).
    ToolGroup {
        members: Vec<usize>,
    },
    /// A turn's work (thinking, tools, interim notes) in one line: what the
    /// agent does now while it runs, "Read 6 files · 1m 58s ›" after.
    Work {
        turn_ix: usize,
        open: bool,
        stats: WorkStats,
        /// While it runs: the steps since the agent last said something
        /// (item indices), folded behind this line.
        behind: Vec<usize>,
    },
    /// Steps of a running turn (item indices) that something else came
    /// after, folded into one line.
    WorkRollup {
        key: ItemId,
        steps: Vec<usize>,
        expanded: bool,
    },
    /// One step of a turn's work on the timeline rail: an optional thought
    /// paired with the tool calls it immediately led to.
    WorkStep {
        reasoning: Option<usize>,
        tools: Vec<usize>,
        active: bool,
        first: bool,
        last: bool,
    },
    /// No turn running, but background work the agent started is.
    Waiting,
    /// A report asked for with `/context` or `/usage` (index into `cards`).
    Card(usize),
    TurnFooter {
        turn_ix: usize,
    },
    /// The agent's usage limit stopped the thread: when it resets, and
    /// whether the thread carries on then.
    Limit,
    /// Another agent was picked and waits for the next message, which it
    /// gets with what was said so far.
    PicksUp,
    /// The worktree's work is all in its base (offer to clean it up), or
    /// it was cleaned up (the next message makes a new one).
    Worktree,
    /// A message of yours waiting for the turn to end (its id in the
    /// thread's queue): the last rows, in the order they'll go.
    Queued(u64),
}

impl Row {
    fn same_kind(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    /// Whether `self` and `other` occupy the same logical row slot even if
    /// in-place metadata (e.g. a live turn's step counts, active/last flags,
    /// or appended tool group members) changed. Keeping matching slots out of
    /// `ListState::splice` preserves measured heights and the reader's scroll
    /// anchor while new responses arrive.
    fn same_slot(&self, other: &Self) -> bool {
        match (self, other) {
            (Row::Item(a), Row::Item(b)) => a == b,
            (Row::ToolGroup { members: a }, Row::ToolGroup { members: b }) => {
                !a.is_empty() && a.first() == b.first()
            }
            (
                Row::Work {
                    turn_ix: a,
                    open: oa,
                    ..
                },
                Row::Work {
                    turn_ix: b,
                    open: ob,
                    ..
                },
            ) => a == b && oa == ob,
            (Row::WorkRollup { key: a, .. }, Row::WorkRollup { key: b, .. }) => a == b,
            (
                Row::WorkStep {
                    reasoning: ra,
                    tools: ta,
                    ..
                },
                Row::WorkStep {
                    reasoning: rb,
                    tools: tb,
                    ..
                },
            ) => {
                (ra.is_some() && ra == rb)
                    || (ra.is_none() && rb.is_none() && !ta.is_empty() && ta.first() == tb.first())
            }
            (Row::Waiting, Row::Waiting)
            | (Row::Limit, Row::Limit)
            | (Row::PicksUp, Row::PicksUp)
            | (Row::Worktree, Row::Worktree) => true,
            (Row::Card(a), Row::Card(b)) => a == b,
            (Row::TurnFooter { turn_ix: a }, Row::TurnFooter { turn_ix: b }) => a == b,
            (Row::Queued(a), Row::Queued(b)) => a == b,
            _ => false,
        }
    }
}

/// Stable identity for the row at the top of the viewport, used to keep a
/// scrolled-up reader in place across snapshot resyncs and row rebuilds.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ScrollBookmark {
    Item(ItemId),
    TurnWork(loft_protocol::TurnId),
    TurnFooter(loft_protocol::TurnId),
    Row(usize),
}

/// Minimal virtual-list update between two timeline row slices.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowSyncPlan {
    /// Ranges of old rows to replace, and how many new rows go in place of
    /// each, last range first (so earlier ones keep their indexes).
    splices: Vec<(std::ops::Range<usize>, usize)>,
    /// Indices in `new_rows` whose slot stayed in place but whose content
    /// changed (must be remeasured without losing their size hint or scroll
    /// anchor).
    remeasure: Vec<usize>,
    /// Row to scroll to when the row a scrolled-up reader was on is gone
    /// (folded away, say). One that is still there is spliced around instead,
    /// which keeps how far into it they had read.
    restore_row: Option<usize>,
}

/// Replace `old` rows with `new` ones, leaving the row `keep` (its old and new
/// index) in the list. A splice over the row at the top of the viewport would
/// send the reader to that row's start.
fn splices_around(
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
    keep: Option<(usize, usize)>,
) -> Vec<(std::ops::Range<usize>, usize)> {
    let mut splices = match keep {
        Some((was, now)) => vec![
            (was + 1..old.end, new.end - (now + 1)),
            (old.start..was, now - new.start),
        ],
        None => vec![(old, new.len())],
    };
    splices.retain(|(range, count)| !range.is_empty() || *count > 0);
    splices
}

fn plan_row_sync(
    old: &[Row],
    new: &[Row],
    was_following: bool,
    top_ix: usize,
    changed_row: Option<usize>,
    bookmark_row: impl FnOnce() -> Option<usize>,
) -> RowSyncPlan {
    let old_len = old.len();
    let new_len = new.len();
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(a, b)| a.same_slot(b))
        .count();
    let rem_old = old_len - prefix;
    let rem_new = new_len - prefix;
    let suffix = (0..rem_old.min(rem_new))
        .take_while(|&j| old[old_len - 1 - j].same_slot(&new[new_len - 1 - j]))
        .count();
    let old_mid_end = old_len - suffix;
    let new_mid = prefix..new_len - suffix;

    let mut remeasure = Vec::new();
    for i in 0..prefix {
        if old[i] != new[i] {
            remeasure.push(i);
        }
    }
    for j in 0..suffix {
        if old[old_len - 1 - j] != new[new_len - 1 - j] {
            remeasure.push(new_len - 1 - j);
        }
    }
    if let Some(row) = changed_row
        && !new_mid.contains(&row)
        && !remeasure.contains(&row)
    {
        remeasure.push(row);
    }

    let mut keep = None;
    let mut restore_row = None;
    if !was_following && (prefix..old_mid_end).contains(&top_ix) {
        let row = &old[top_ix];
        // The bookmark first: it names the item, and indexes may have moved.
        let now = bookmark_row().or_else(|| {
            new[new_mid.clone()]
                .iter()
                .position(|r| row.same_slot(r))
                .map(|off| prefix + off)
        });
        match now {
            Some(now) if new_mid.contains(&now) && row.same_kind(&new[now]) => {
                keep = Some((top_ix, now));
                if !remeasure.contains(&now) {
                    remeasure.push(now);
                }
            }
            Some(now) => restore_row = Some(now),
            None => restore_row = (new_len > 0 && prefix >= new_len).then(|| new_len - 1),
        }
    }

    RowSyncPlan {
        splices: splices_around(prefix..old_mid_end, new_mid, keep),
        remeasure,
        restore_row,
    }
}

/// One open thread: its mirrored model plus view-side state (display rows,
/// scroll list, markdown documents, expansion state).
pub struct ThreadState {
    pub id: ThreadId,
    pub model: Option<ThreadModel>,
    pub rows: Vec<Row>,
    pub scroller: Entity<MessageScrollerState>,
    /// The size the chats had when its rows were measured (`chat_zoom.rs`).
    zoom: f32,
    pub markdown: HashMap<ItemId, Entity<TextViewState>>,
    /// What the answers name, as links.
    pub(crate) named: HashMap<ItemId, crate::named::Made>,
    /// The pictures, videos and sounds the answers name.
    pub(crate) media: crate::media::Shelf,
    /// The views agents drew (`show_ui`, ADR-0018): each one's page, and
    /// the watch kept on its height.
    views: HashMap<ItemId, (crate::view::Shown, gpui_kit::Subscription)>,
    /// Tool groups / reasoning items the user expanded or collapsed,
    /// keyed by their first item id. `true` = expanded.
    pub expanded: HashMap<ItemId, bool>,
    /// The forms of questions on cards from the project's threads.
    pub(crate) card_forms: HashMap<RequestId, Entity<crate::ask::AskForm>>,
    /// Compact question cards the person unfolded with "More…".
    pub(crate) expanded_cards: HashSet<RequestId>,
    /// What the person pressed Start for on a plan's card, `None` for all of it, until the engine answers.
    pub(crate) plans_starting: std::collections::HashSet<(ItemId, Option<usize>)>,
    /// Goes up when a card from the project's threads comes or changes.
    pub(crate) card_changes: usize,
    /// Reports asked for in this window (`/context`, `/usage`); not saved.
    pub cards: Vec<InfoCard>,
    /// What a running turn's line says, and when to look at it again.
    pub(crate) now_line: NowLine,
    stands_still: bool,
    /// How far the clock of the computer the engine is on is ahead of ours.
    engine_ahead_ms: Option<i64>,
    pub(crate) ticker: Option<gpui_kit::Task<()>>,
    /// A message to scroll to once the thread has loaded (a search hit).
    reveal: Option<ItemId>,
    /// Target message briefly highlighted after clicking a sent-reply ink tether.
    pub(crate) highlight: Option<(ItemId, web_time::Instant)>,
    /// Threads this one's agent started that are still running: their
    /// cards stay in view even under a folded "Worked for …".
    live_spawned: std::collections::HashSet<ThreadId>,
    /// Where your messages' rows were drawn this frame (row → bounds), and
    /// which of them were in view at the last paint (the turn map's lit
    /// ticks).
    pub drawn_messages:
        std::rc::Rc<std::cell::RefCell<HashMap<usize, gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    pub visible_messages: std::rc::Rc<std::cell::RefCell<Vec<usize>>>,
    /// Which items share a quiet line, or aren't drawn: for `rows`.
    pub(crate) passing: crate::project::passing::Lines,
    /// Consecutive resolved non-denied permissions collapsed into whisper fold lines (`a8` Option A).
    pub(crate) perm_runs: crate::project::perm_history::Groups,
    /// How wide the rows' words were drawn last.
    pub(crate) row_width: std::rc::Rc<std::cell::Cell<Option<gpui_kit::Pixels>>>,
    /// Turns from before turns kept their changes, asked for once (the
    /// daemon then keeps them on the turn).
    asked_changes: HashSet<loft_protocol::TurnId>,
    /// Turns whose "changed files" card is open (they start folded).
    pub open_diffs: HashSet<loft_protocol::TurnId>,
    store: WeakEntity<AppStore>,
    /// Earlier turns have been asked for and haven't come yet.
    loading_older: bool,
    /// Subagents whose whole run has been asked for (since the snapshot).
    steps_asked: HashSet<ItemId>,
    /// The daemon is on another computer (a browser, an SSH host): paths in
    /// replies are asked about rather than looked at.
    elsewhere: bool,
}

/// How close to the top of a thread's loaded turns the reader gets before
/// the turns before them are asked for, in rows.
const OLDER_WITHIN_ROWS: usize = 8;

impl ThreadState {
    /// A chat on another machine: nothing it names is a file here.
    pub(crate) fn of_another_machine(
        id: ThreadId,
        store: WeakEntity<AppStore>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            elsewhere: true,
            ..Self::new(id, store, cx)
        }
    }

    pub(crate) fn id(&self) -> &ThreadId {
        &self.id
    }

    /// Its engine is on another computer than this window.
    pub(crate) fn is_elsewhere(&self) -> bool {
        self.elsewhere
    }

    /// Nobody hears how it goes on there: nothing counts, until it is heard of again.
    pub(crate) fn stands_still(&mut self, stands: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.stands_still, stands) != stands {
            self.look_at_line(cx);
            cx.notify();
        }
    }

    /// Before its rows are drawn: at another size than before they are measured again, and what is read stays in its place.
    pub(crate) fn drawn_at(&mut self, zoom: f32, cx: &mut Context<Self>) {
        if self.zoom != zoom {
            self.zoom = zoom;
            self.scroller.update(cx, |rows, cx| rows.remeasure(cx));
        }
    }

    fn new(id: ThreadId, store: WeakEntity<AppStore>, cx: &mut Context<Self>) -> Self {
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        // Near the top of what is here: the turns before come in.
        cx.observe(&scroller, |this: &mut Self, scroller, cx| {
            if this.has_older()
                && !this.loading_older
                && scroller.read(cx).logical_scroll_top().item_ix < OLDER_WITHIN_ROWS
            {
                this.load_older(cx);
            }
        })
        .detach();
        Self {
            zoom: crate::chat_zoom::of(cx),
            id,
            asked_changes: HashSet::new(),
            open_diffs: HashSet::new(),
            store,
            model: None,
            rows: Vec::new(),
            scroller,
            markdown: HashMap::new(),
            named: HashMap::new(),
            media: Default::default(),
            views: HashMap::new(),
            expanded: HashMap::new(),
            now_line: NowLine::default(),
            stands_still: false,
            engine_ahead_ms: None,
            ticker: None,
            cards: Vec::new(),
            card_forms: HashMap::new(),
            expanded_cards: HashSet::new(),
            plans_starting: Default::default(),
            card_changes: 0,
            reveal: None,
            highlight: None,
            live_spawned: Default::default(),
            drawn_messages: Default::default(),
            passing: Default::default(),
            perm_runs: Default::default(),
            row_width: Default::default(),
            visible_messages: Default::default(),
            loading_older: false,
            steps_asked: HashSet::new(),
            elsewhere: false,
        }
    }

    /// Whether earlier turns are still to come (a long thread comes in
    /// part, its last turns first).
    pub fn has_older(&self) -> bool {
        self.model.as_ref().is_some_and(|m| m.older)
    }

    /// Ask for the turns before those here (once at a time).
    pub fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(ordinal) = self
            .model
            .as_ref()
            .filter(|m| m.older)
            .and_then(|m| m.first_ordinal())
        else {
            return;
        };
        if std::mem::replace(&mut self.loading_older, true) {
            return;
        }
        let body = Request::ThreadItems {
            thread_id: self.id.clone(),
            page: loft_protocol::ItemsPage::Before { ordinal },
        };
        self.fetch(body, cx, |this, result, cx| {
            this.loading_older = false;
            match result {
                Ok(Response::Items { items, older }) => this.take_older(items, older, cx),
                Ok(_) => {}
                Err(err) => tracing::warn!(err = %err.message, "earlier turns"),
            }
        });
    }

    /// Ask for everything subagent `of` did (its row only has its latest
    /// steps), once.
    pub fn load_steps(&mut self, of: &ItemId, cx: &mut Context<Self>) {
        if self.model.is_none() || !self.steps_asked.insert(of.clone()) {
            return;
        }
        let body = Request::ThreadItems {
            thread_id: self.id.clone(),
            page: loft_protocol::ItemsPage::Steps { of: of.clone() },
        };
        let of = of.clone();
        self.fetch(body, cx, move |this, result, cx| match result {
            Ok(Response::Items { items, .. }) => this.take_steps(items, cx),
            Ok(_) => {}
            Err(err) => {
                // Asked again the next time its tab is drawn.
                this.steps_asked.remove(&of);
                tracing::warn!(err = %err.message, "a subagent's steps");
            }
        });
    }

    /// Send `body` once the update this runs in is over (it may be the
    /// store's own, which can't be read until then).
    fn fetch(
        &mut self,
        body: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Response, ErrorBody>, &mut Context<Self>) + 'static,
    ) {
        let (this, store) = (cx.entity().downgrade(), self.store.clone());
        cx.defer(move |cx| {
            let Some(store) = store.upgrade() else {
                return;
            };
            let _ = this.update(cx, |_, cx| request_in(&store, body, cx, then));
        });
    }

    /// Earlier turns came: they go in above, where the reader is stays put.
    fn take_older(&mut self, items: Vec<loft_protocol::Item>, older: bool, cx: &mut Context<Self>) {
        let Some(model) = self.model.as_mut() else {
            return;
        };
        let items = model.brought_up_to_date(items);
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let bookmark = self.scroll_bookmark(top);
        // Cards belong to no turn, so a page may begin in the middle of one, whose rows then change too.
        let first = (self.model.iter().flat_map(|m| &m.items)).find(|i| i.parent_id.is_none());
        let is_cut = first.is_some_and(|first| {
            let turn = &first.turn_id;
            is_card(first) || items.iter().any(|i| is_card(i) || i.turn_id == *turn)
        });
        self.merge_keeping_cards(items.clone());
        if let Some(model) = self.model.as_mut() {
            model.older = older;
        }
        for item in &items {
            self.sync_markdown(item, cx);
            self.sync_view(item, cx);
        }
        if items.iter().any(is_card) {
            self.cards_changed(cx);
        }
        self.drawn_messages.borrow_mut().clear();
        self.visible_messages.borrow_mut().clear();
        let before = self.rows.len();
        if is_cut {
            self.sync_rows_from(None, bookmark, cx);
        } else {
            self.rebuild_rows();
        }
        let added = self.rows.len().saturating_sub(before);
        tracing::debug!(
            items = items.len(),
            rows = added,
            older,
            "earlier turns came"
        );
        if !is_cut {
            self.scroller.update(cx, |s, cx| {
                s.prepend(added, cx);
            });
        }
        // A message asked to be shown may be in what came.
        if let Some(id) = self.reveal.take() {
            match self.row_of_item(&id) {
                Some(row) => self.scroller.update(cx, |s, cx| {
                    tracing::debug!(row, "showing the message asked for");
                    s.scroll_to_item(row, cx);
                }),
                None => {
                    self.reveal = Some(id);
                    self.load_older(cx);
                }
            }
        }
        cx.notify();
    }

    /// Merge fetched items in. Reports sit before a given item (by index),
    /// so they are pinned to that item's place again after.
    fn merge_keeping_cards(&mut self, items: Vec<loft_protocol::Item>) {
        let Some(model) = self.model.as_mut() else {
            return;
        };
        let pins: Vec<Option<u64>> = self
            .cards
            .iter()
            .map(|card| model.items.get(card.after).map(|i| i.ordinal))
            .collect();
        model.merge(items);
        for (card, pin) in self.cards.iter_mut().zip(pins) {
            card.after = match pin {
                Some(ordinal) => model.items.partition_point(|i| i.ordinal < ordinal),
                None => model.items.len(),
            };
        }
    }

    /// The forms of questions that no card asks any more go. One whose card stands on a page that isn't here stays.
    fn cards_changed(&mut self, cx: &mut Context<Self>) {
        self.card_changes += 1;
        let (Some(model), false) = (self.model.as_ref(), self.card_forms.is_empty()) else {
            return;
        };
        let known = model.items.iter().chain(model.early.values());
        let asked: HashMap<RequestId, bool> = known
            .filter_map(crate::project::cards::request_of)
            .collect();
        let is_open = |request: &RequestId| asked.get(request).copied().unwrap_or(model.older);
        let closed = self.card_forms.extract_if(|request, _| !is_open(request));
        let mut gone: Vec<_> = closed.map(|(_, form)| (form, true)).collect();
        let is_away = self.card_forms.iter();
        let is_away = is_away.filter(|(request, _)| !asked.contains_key(*request));
        gone.extend(is_away.map(|(_, form)| (form.clone(), false)));
        for (form, is_closed) in gone {
            let (store, thread_id) = (self.store.clone(), self.id.clone());
            cx.defer(move |cx| {
                let event = StoreEvent::FormGone {
                    thread_id,
                    form,
                    is_closed,
                };
                _ = store.update(cx, |_, cx| cx.emit(event));
            });
        }
    }

    /// A subagent's whole run came (for its tab).
    fn take_steps(&mut self, items: Vec<loft_protocol::Item>, cx: &mut Context<Self>) {
        if self.model.is_none() {
            return;
        }
        // Taken before the merge: it moves the indexes the rows hold.
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let bookmark = self.scroll_bookmark(top);
        self.merge_keeping_cards(items.clone());
        for item in &items {
            self.sync_markdown(item, cx);
            self.sync_view(item, cx);
        }
        tracing::debug!(items = items.len(), "a subagent's steps came");
        // Steps aren't timeline rows; their indexes moved, though.
        self.sync_rows_from(None, bookmark, cx);
        cx.notify();
    }

    /// Which of the threads this one started are running (from the store).
    pub fn set_live_spawned(
        &mut self,
        live: std::collections::HashSet<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        if live == self.live_spawned {
            return;
        }
        self.live_spawned = live;
        if self.model.is_none() {
            return;
        }
        self.sync_rows(None, cx);
        let Some(model) = self.model.as_ref() else {
            return;
        };
        // Agent rows change size as their agents finish (a group folds).
        let agent_rows: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                matches!(r, Row::ToolGroup { members }
                    if members.iter().any(|&i| is_agent(&model.items[i])))
            })
            .map(|(ix, _)| ix)
            .collect();
        self.scroller.update(cx, |s, cx| {
            for row in agent_rows {
                s.remeasure_items(row..row + 1, cx);
            }
        });
        cx.notify();
    }

    /// What the answers call `target` takes another room.
    pub(crate) fn media_changed_size(&mut self, target: &str, cx: &mut Context<Self>) {
        let Some(model) = &self.model else {
            return;
        };
        // (An address in HTML has its signs written out.)
        let names = |item: &&loft_protocol::Item| {
            matches!(&item.body, ItemBody::AssistantMessage { text }
            if text.contains(target) || text.contains("<img") && text.replace("&amp;", "&").replace("&quot;", "\"").contains(target))
        };
        let items = model.items.iter().filter(names);
        let rows: Vec<_> = items.filter_map(|i| self.row_of_item(&i.id)).collect();
        self.scroller.update(cx, |s, cx| {
            for row in rows {
                s.remeasure_items(row..row + 1, cx);
            }
        });
    }

    /// Scroll to a message: now if it's loaded, else once it is.
    pub fn reveal(&mut self, id: ItemId, cx: &mut Context<Self>) {
        match self.row_of_item(&id) {
            Some(row) => self.scroller.update(cx, |s, cx| {
                s.scroll_to_item(row, cx);
            }),
            None if self.model.is_none() => self.reveal = Some(id),
            // In an earlier turn not here yet: bring turns in until it is.
            None if self.has_older() => {
                self.reveal = Some(id);
                self.load_older(cx);
            }
            None => {}
        }
    }

    /// Scroll to a message and briefly highlight it (used when clicking a sent-reply ink tether).
    pub(crate) fn jump_to(&mut self, id: ItemId, cx: &mut Context<Self>) {
        let now = web_time::Instant::now();
        self.highlight = Some((id.clone(), now));
        self.reveal(id.clone(), cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(web_time::Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |state, cx| {
                if state
                    .highlight
                    .as_ref()
                    .is_some_and(|(cur, at)| cur == &id && at == &now)
                {
                    state.highlight = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle(&mut self, key: ItemId, default_open: bool, cx: &mut Context<Self>) {
        let open = self.expanded.get(&key).copied().unwrap_or(default_open);
        self.expanded.insert(key.clone(), !open);
        if let Some(row) = self.row_of_item(&key) {
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(row..row + 1, cx);
            });
        }
        cx.notify();
    }

    pub fn is_expanded(&self, key: &ItemId, default_open: bool) -> bool {
        self.expanded.get(key).copied().unwrap_or(default_open)
    }

    fn row_of_item(&self, id: &ItemId) -> Option<usize> {
        if let Some(queued) = id.0.strip_prefix(crate::items::QUEUED) {
            let queued = queued.parse().ok()?;
            return self.rows.iter().position(|r| *r == Row::Queued(queued));
        }
        let model = self.model.as_ref()?;
        // Group and fold keys are an item's id, prefixed.
        let id =
            id.0.strip_prefix("group:")
                .or_else(|| id.0.strip_prefix("fold:"))
                .unwrap_or(&id.0);
        let mut ix = model.items.iter().position(|i| i.id.0 == id)?;
        // A subagent's step shows on its subagent's row.
        while let Some(parent) = &model.items[ix].parent_id {
            match model.items.iter().position(|i| &i.id == parent) {
                Some(p) => ix = p,
                None => break,
            }
        }
        let row = |ix: usize| {
            self.rows.iter().position(|r| match r {
                Row::Item(i) => *i == ix,
                Row::ToolGroup { members } => members.contains(&ix),
                Row::WorkStep {
                    reasoning, tools, ..
                } => *reasoning == Some(ix) || tools.contains(&ix),
                // (Opened, each has a row of its own.)
                Row::WorkRollup {
                    steps, expanded, ..
                } => !expanded && steps.contains(&ix),
                Row::Work { behind, .. } => behind.contains(&ix),
                Row::Waiting
                | Row::TurnFooter { .. }
                | Row::Card(_)
                | Row::Limit
                | Row::PicksUp
                | Row::Worktree
                | Row::Queued(_) => false,
            })
        };
        // Part of another's line.
        let row = |ix: usize| row(ix).or_else(|| row(self.passing.shows_at(ix)?));
        // One that is folded shows with its news.
        row(ix).or_else(|| {
            let news = model.items[..=ix].iter().rposition(is_said)?;
            folded_into(&model.items[news..=ix])[ix - news]?;
            row(news)
        })
    }

    fn rebuild_rows(&mut self) -> Vec<Row> {
        let Some(model) = self.model.as_ref() else {
            return std::mem::take(&mut self.rows);
        };
        let mut rows = Vec::with_capacity(model.items.len());
        let items = &model.items;
        let passing = crate::project::passing::Lines::of(model);
        let perm_runs = crate::project::perm_history::Groups::of(items);
        // Subagent activity lives in its own panel tab, not the main timeline.
        // Questions that are on the card now aren't said twice.
        let on_card: HashSet<&ItemId> = (model.open_requests())
            .filter(|request| request.is_ask_person())
            .filter_map(|request| request.item_id.as_ref())
            .collect();
        // Nor is what they answered folded away.
        let answered: HashSet<usize> = match model.requests.iter().any(|r| r.asked_in().is_some()) {
            true => (0..items.len())
                .filter(|&i| crate::ask::is_answered_message(model, &items[i]))
                .collect(),
            false => HashSet::new(),
        };
        let top: Vec<usize> = (0..items.len())
            .filter(|&i| items[i].parent_id.is_none() && !is_noise(&items[i]))
            .filter(|&i| !on_card.contains(&items[i].id))
            // (A message that isn't drawn still begins its turn: below.)
            .filter(|&i| !passing.is_hidden(i) || is_said(&items[i]))
            .collect();
        let into = folded_into(items);
        let is_folded = |i: usize| {
            into[i].is_some_and(|news| !self.is_expanded(&opens_news(&items[news]), false))
        };
        let runs = |turn: &Option<loft_protocol::TurnId>| {
            (model.turns.iter()).any(|t| Some(&t.id) == turn.as_ref() && !t.status.is_terminal())
        };
        let mut k = 0;
        while k < top.len() {
            let turn_id = items[top[k]].turn_id.clone();
            let mut end = k + 1;
            while end < top.len() && turn_id.is_some() && items[top[end]].turn_id == turn_id {
                end += 1;
                // Cards belong to no turn: those that came during this one
                // stand in it, so that it stays one.
                let cards = top[end..].iter().take_while(|&&i| is_card(&items[i]));
                let after = end + cards.count();
                let goes_on = match top.get(after) {
                    Some(&i) => items[i].turn_id == turn_id,
                    None => runs(&turn_id),
                };
                if goes_on {
                    end = after;
                }
            }
            let run = &top[k..end];
            k = end;
            let turn_ix = turn_id
                .as_ref()
                .and_then(|id| model.turns.iter().position(|t| &t.id == id));
            let Some(turn_ix) = turn_ix else {
                // (What another machine tells of a turn that is over.)
                let shown = |i: &usize| {
                    let is_error = matches!(items[*i].body, ItemBody::Error { .. });
                    !is_folded(*i)
                        || is_error
                        || !shown_when_folded(items, &[*i], |i| answered.contains(&i)).is_empty()
                };
                let run: Vec<usize> = run.iter().copied().filter(shown).collect();
                push_runs(&mut rows, items, &run);
                continue;
            };
            let turn = &model.turns[turn_ix];
            let done = turn.status.is_terminal();
            // Any cross-harness handoff divider + the prompt and what was said
            // of how it begins, then the work,
            // then (once done) the answer.
            let lead = run
                .iter()
                .take_while(|&&i| match items[i].body {
                    ItemBody::UserMessage { .. } | ItemBody::Handoff { .. } => true,
                    // How the turn begins ("… so it carries on in a new
                    // session") is no step of its work.
                    ItemBody::Notice { .. } => !is_folded(i),
                    _ => false,
                })
                .count();
            push_runs(
                &mut rows,
                items,
                &crate::picks_up::said(items, &run[..lead]),
            );
            let rest = &run[lead..];
            let mut unfolded: Vec<usize> = Vec::new();
            let rest = if rest.iter().any(|&i| is_folded(i)) {
                // The person hears once, when the work is done. While it runs
                // its steps are behind its line as ever.
                let (folded, open): (Vec<_>, Vec<_>) =
                    rest.iter().copied().partition(|&i| is_folded(i));
                if done {
                    let is_agent_at_work = |i: usize| {
                        is_agent(&items[i]) && agent_running(&items[i], &self.live_spawned)
                    };
                    let mut shown = shown_when_folded(items, &folded, |i| {
                        is_agent_at_work(i)
                            || answered.contains(&i)
                            || matches!(items[i].body, ItemBody::Error { .. })
                    });
                    if open.is_empty() && crate::picks_up::went_on(model, turn_ix) {
                        shown.pop_if(|i| matches!(items[*i].body, ItemBody::Error { .. }));
                    }
                    push_runs(&mut rows, items, &shown);
                    if open.is_empty() {
                        continue;
                    }
                    unfolded.extend(open);
                } else {
                    let is_shown = |i: &usize| {
                        answered.contains(i) || !(is_folded(*i) && is_answer(&items[*i]))
                    };
                    unfolded.extend(rest.iter().copied().filter(is_shown));
                }
                &unfolded[..]
            } else {
                rest
            };
            // A turn that ends on a notice and no reply (a compaction: what
            // it saved) has that for its answer.
            let closing_notice = rest
                .last()
                .is_some_and(|&i| matches!(items[i].body, ItemBody::Notice { .. }))
                .then(|| rest.len() - 1);
            let answer_at = done
                .then(|| {
                    rest.iter()
                        .rposition(|&i| matches!(items[i].body, ItemBody::AssistantMessage { .. }))
                        .or(closing_notice)
                })
                .flatten()
                .unwrap_or(rest.len());
            let is_error = |i: usize| matches!(items[i].body, ItemBody::Error { .. });
            let work: Vec<usize> = rest[..answer_at]
                .iter()
                .copied()
                .filter(|&i| !(done && is_error(i)))
                .collect();
            // A finished turn that only drew views has nothing to unfold.
            let only_views = done
                && (work.iter()).all(|&i| crate::view::is_view(&items[i]) || is_card(&items[i]));
            if only_views {
                push_runs(&mut rows, items, &work);
            } else if !done || !work.is_empty() {
                let key = if done {
                    ItemId(format!("work:{}", turn.id.0))
                } else {
                    ItemId(format!("work-live:{}", turn.id.0))
                };
                let open = self.expanded.get(&key).copied().unwrap_or(false);
                let units = build_work_units(items, &work);
                let stats = work_stats(items, &work, &units);
                let line = |behind| Row::Work {
                    turn_ix,
                    open,
                    stats,
                    behind,
                };
                // Over what was done; under what is being done, where the
                // eye is.
                if !done {
                    let behind =
                        push_live_rows(&mut rows, items, &turn.id, units, open, &self.expanded);
                    rows.push(line(behind));
                    continue;
                }
                rows.push(line(Vec::new()));
                if open {
                    let steps = units.into_iter().map(|unit| unit.row(items, false));
                    rows.extend(on_a_rail(steps.collect()));
                } else {
                    let shown = shown_when_folded(items, &work, |i| {
                        answered.contains(&i)
                            || is_agent(&items[i]) && agent_running(&items[i], &self.live_spawned)
                    });
                    push_runs(&mut rows, items, &shown);
                }
            }
            if !done {
                continue;
            }
            let mut visible: Vec<usize> = rest[..answer_at]
                .iter()
                .copied()
                .filter(|&i| is_error(i))
                .chain(rest[answer_at..].iter().copied())
                .collect();
            if visible.last().is_some_and(|&i| is_error(i))
                && crate::picks_up::went_on(model, turn_ix)
            {
                visible.pop();
            }
            push_runs(&mut rows, items, &visible);
            rows.push(Row::TurnFooter { turn_ix });
        }
        if model.thread.is_waiting() {
            rows.push(Row::Waiting);
        }
        // Reports sit where they were asked: before the first row holding a
        // later item.
        for (ix, card) in self.cards.iter().enumerate() {
            let at = rows
                .iter()
                .position(|r| match r {
                    Row::Item(i) => *i >= card.after,
                    Row::ToolGroup { members } => members.first().is_some_and(|i| *i >= card.after),
                    Row::WorkStep {
                        reasoning, tools, ..
                    } => reasoning
                        .iter()
                        .chain(tools.iter())
                        .copied()
                        .min()
                        .is_some_and(|i| i >= card.after),
                    Row::WorkRollup { steps, .. } => {
                        steps.first().is_some_and(|i| *i >= card.after)
                    }
                    Row::Work { behind, .. } => behind.last().is_some_and(|i| *i >= card.after),
                    _ => false,
                })
                .unwrap_or(rows.len());
            rows.insert(at, Row::Card(ix));
        }
        if model.thread.limit.is_some() && model.running_turn().is_none() {
            rows.push(Row::Limit);
        }
        if crate::picks_up::waits(model).is_some() {
            rows.push(Row::PicksUp);
        }
        let released = matches!(
            model.thread.workspace,
            loft_protocol::ThreadWorkspace::Released { .. }
        );
        if (model.thread.landed || released)
            && model.running_turn().is_none()
            && model.thread.status != loft_protocol::ThreadStatus::Archived
            && !model.items.is_empty()
        {
            rows.push(Row::Worktree);
        }
        // (The person's own wait over the message box.)
        let from_agents = (model.queue.iter()).filter(|m| !crate::workspace::is_the_persons(m));
        rows.extend(from_agents.map(|m| Row::Queued(m.id)));
        rows.retain(
            |row| !matches!(row, Row::Item(i) if passing.is_hidden(*i) || perm_runs.is_hidden(*i)),
        );
        self.passing = passing;
        self.perm_runs = perm_runs;
        std::mem::replace(&mut self.rows, rows)
    }

    /// Ask the agent for a report and show it as a card here.
    pub fn add_card(
        &mut self,
        kind: loft_protocol::AgentInfoKind,
        client: Option<loft_client::Client>,
        cx: &mut Context<Self>,
    ) {
        let after = self.model.as_ref().map_or(0, |m| m.items.len());
        self.cards.push(InfoCard {
            kind,
            after,
            state: CardState::Loading,
            open: true,
            week: false,
            filter: 0,
            model: 0,
            expanded: Vec::new(),
        });
        let ix = self.cards.len() - 1;
        self.sync_rows(None, cx);
        self.load_card(ix, client, cx);
        self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
    }

    /// (Re)load card `ix` from the agent.
    pub fn load_card(
        &mut self,
        ix: usize,
        client: Option<loft_client::Client>,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.cards.get_mut(ix) else {
            return;
        };
        let Some(client) = client else {
            card.state = CardState::Failed("not connected to aere-agentsd".into());
            cx.notify();
            return;
        };
        card.state = CardState::Loading;
        let body = Request::AgentInfo {
            thread_id: self.id.clone(),
            kind: card.kind,
        };
        cx.spawn(async move |this, cx| {
            let state = match client.request(body).await {
                Ok(Response::AgentInfo { info }) => CardState::Ready(info),
                Ok(_) => CardState::Failed("unexpected answer".into()),
                Err(err) => CardState::Failed(err.message),
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(card) = this.cards.get_mut(ix) {
                    card.state = state;
                }
                if let Some(row) = this.rows.iter().position(|r| *r == Row::Card(ix)) {
                    this.scroller.update(cx, |s, cx| {
                        s.remeasure_items(row..row + 1, cx);
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn remove_card(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.cards.len() {
            self.cards.remove(ix);
            self.sync_rows(None, cx);
            cx.notify();
        }
    }

    /// Change how card `ix` is shown (its controls), then redraw it.
    pub fn card_ui(&mut self, ix: usize, f: impl FnOnce(&mut InfoCard), cx: &mut Context<Self>) {
        if let Some(card) = self.cards.get_mut(ix) {
            f(card);
            if let Some(row) = self.rows.iter().position(|r| *r == Row::Card(ix)) {
                self.scroller.update(cx, |s, cx| {
                    s.remeasure_items(row..row + 1, cx);
                });
            }
            cx.notify();
        }
    }

    /// Fold or unfold a card's details.
    pub fn toggle_card(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(card) = self.cards.get_mut(ix) {
            card.open = !card.open;
            if let Some(row) = self.rows.iter().position(|r| *r == Row::Card(ix)) {
                self.scroller.update(cx, |s, cx| {
                    s.remeasure_items(row..row + 1, cx);
                });
            }
            cx.notify();
        }
    }

    /// Fold or unfold a turn's work (finished or currently running).
    pub fn toggle_work(&mut self, turn: &loft_protocol::TurnId, cx: &mut Context<Self>) {
        let done = self
            .model
            .as_ref()
            .and_then(|m| m.turns.iter().find(|t| &t.id == turn))
            .is_none_or(|t| t.status.is_terminal());
        let key = if done {
            ItemId(format!("work:{}", turn.0))
        } else {
            ItemId(format!("work-live:{}", turn.0))
        };
        let open = self.expanded.get(&key).copied().unwrap_or(false);
        self.expanded.insert(key, !open);
        self.sync_rows(None, cx);
        cx.notify();
    }

    /// Show what the engine told the coordinator, and what is folded into that
    /// line, or fold it again.
    pub(crate) fn toggle_news(&mut self, news: &loft_protocol::Item, cx: &mut Context<Self>) {
        self.toggle(opens_news(news), false, cx);
        self.sync_rows(None, cx);
        cx.notify();
    }

    /// Expand or collapse a running turn's earlier steps.
    pub fn toggle_rollup(&mut self, key: ItemId, cx: &mut Context<Self>) {
        let open = self.expanded.get(&key).copied().unwrap_or(false);
        self.expanded.insert(key, !open);
        self.sync_rows(None, cx);
        cx.notify();
    }

    /// The engine's time, for what began there.
    pub(crate) fn engine_ms(&self, cx: &App) -> i64 {
        clock_ms(cx) + self.engine_ahead_ms.unwrap_or(0)
    }

    /// While a turn runs: what its line says now, and a look at it again
    /// when something on it may change, a second later at most.
    fn look_at_line(&mut self, cx: &mut Context<Self>) {
        self.ticker = None;
        if self.stands_still {
            self.now_line = NowLine::default();
            return;
        }
        let now_ms = self.engine_ms(cx);
        let running = self.model.as_ref().and_then(|model| {
            let turn = model.running_turn()?;
            Some((model, turn))
        });
        if self.now_line.turn.as_ref() != running.map(|(_, turn)| &turn.id) {
            self.now_line = NowLine {
                // (The next turn doesn't begin with the words this one ended on.)
                playful: std::mem::take(&mut self.now_line.playful),
                ..NowLine::default()
            };
        }
        let Some((model, turn)) = running else {
            return;
        };
        let mut wait = Duration::from_secs(1);
        self.now_line.turn = Some(turn.id.clone());
        if !waits_itself(model) {
            let steps = running_steps(model, &turn.id);
            let reads = || {
                let is_coordinator = model.thread.is_coordinator();
                let reads = is_coordinator
                    .then(|| crate::project::passing::reading(&model.items, &turn.id));
                reads.flatten()
            };
            wait = self.now_line.look(now_ms, &steps, turn, reads, cx);
        } else {
            self.now_line.waits(now_ms, cx);
            let is_helper =
                |i: &loft_protocol::Item| i.status == ItemStatus::InProgress && is_agent(i);
            if !model.items.iter().any(is_helper) {
                return;
            }
            // (A helper's card counts its seconds.)
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |t, cx| {
                t.look_at_line(cx);
                cx.notify();
            });
        }));
    }

    /// Turns that ended before turns kept their changes: ask the daemon
    /// once, and it keeps them on the turn (the card shows on its update).
    fn fetch_turn_diffs(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let wanted: Vec<_> = model
            .turns
            .iter()
            .filter(|t| t.status.is_terminal() && t.changes.is_none())
            .filter(|t| t.checkpoint_before.is_some() && t.checkpoint_after.is_some())
            .filter(|t| !self.asked_changes.contains(&t.id))
            .map(|t| t.id.clone())
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.asked_changes.extend(wanted.iter().cloned());
        // This runs inside the store's own updates (snapshots, events), so
        // the requests go out once that update is over.
        let (this, store) = (cx.entity().downgrade(), self.store.clone());
        cx.defer(move |cx| {
            let Some(store) = store.upgrade() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                for turn_id in wanted {
                    let body = Request::GetDiff {
                        thread_id: this.id.clone(),
                        scope: loft_protocol::DiffScope::Turn(turn_id),
                        from: None,
                    };
                    request_in(&store, body, cx, |_, _, _| {});
                }
            });
        });
    }

    /// The card under a turn changed height.
    fn remeasure_turn_footer(&mut self, turn_id: &loft_protocol::TurnId, cx: &mut Context<Self>) {
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let Some(turn_ix) = model.turns.iter().position(|t| &t.id == turn_id) else {
            return;
        };
        if let Some(row) = self
            .rows
            .iter()
            .position(|r| matches!(r, Row::TurnFooter { turn_ix: ix } if *ix == turn_ix))
        {
            self.scroller
                .update(cx, |s, cx| s.remeasure_items(row..row + 1, cx));
        }
        cx.notify();
    }

    pub fn toggle_turn_diff(&mut self, turn_id: &loft_protocol::TurnId, cx: &mut Context<Self>) {
        if !self.open_diffs.remove(turn_id) {
            self.open_diffs.insert(turn_id.clone());
        }
        self.remeasure_turn_footer(turn_id, cx);
    }

    /// Capture a stable bookmark for the row at `row_ix` so scroll position
    /// can be restored after a snapshot resync or row rebuild.
    fn scroll_bookmark(&self, row_ix: usize) -> ScrollBookmark {
        let Some(model) = self.model.as_ref() else {
            return ScrollBookmark::Row(row_ix);
        };
        let item_id = |ix: usize| {
            model
                .items
                .get(ix)
                .map(|i| ScrollBookmark::Item(i.id.clone()))
        };
        match self.rows.get(row_ix) {
            Some(Row::Item(i)) => item_id(*i).unwrap_or(ScrollBookmark::Row(row_ix)),
            Some(Row::ToolGroup { members }) => members
                .first()
                .and_then(|i| item_id(*i))
                .unwrap_or(ScrollBookmark::Row(row_ix)),
            Some(Row::WorkStep {
                reasoning, tools, ..
            }) => reasoning
                .or_else(|| tools.first().copied())
                .and_then(item_id)
                .unwrap_or(ScrollBookmark::Row(row_ix)),
            Some(Row::WorkRollup { steps, .. }) => steps
                .first()
                .and_then(|i| item_id(*i))
                .unwrap_or(ScrollBookmark::Row(row_ix)),
            Some(Row::Work { turn_ix, .. }) => model
                .turns
                .get(*turn_ix)
                .map(|t| ScrollBookmark::TurnWork(t.id.clone()))
                .unwrap_or(ScrollBookmark::Row(row_ix)),
            Some(Row::TurnFooter { turn_ix }) => model
                .turns
                .get(*turn_ix)
                .map(|t| ScrollBookmark::TurnFooter(t.id.clone()))
                .unwrap_or(ScrollBookmark::Row(row_ix)),
            _ => ScrollBookmark::Row(row_ix),
        }
    }

    fn row_of_bookmark(&self, bookmark: &ScrollBookmark) -> Option<usize> {
        let model = self.model.as_ref()?;
        match bookmark {
            ScrollBookmark::Item(id) => self.row_of_item(id),
            ScrollBookmark::TurnWork(turn_id) => {
                let turn_ix = model.turns.iter().position(|t| &t.id == turn_id)?;
                self.rows
                    .iter()
                    .position(|r| matches!(r, Row::Work { turn_ix: ix, .. } if *ix == turn_ix))
            }
            ScrollBookmark::TurnFooter(turn_id) => {
                let turn_ix = model.turns.iter().position(|t| &t.id == turn_id)?;
                self.rows
                    .iter()
                    .position(|r| matches!(r, Row::TurnFooter { turn_ix: ix } if *ix == turn_ix))
            }
            ScrollBookmark::Row(ix) => {
                (!self.rows.is_empty()).then(|| (*ix).min(self.rows.len() - 1))
            }
        }
    }

    /// Rebuild rows and tell the virtual list what changed.
    fn sync_rows(&mut self, changed_item: Option<&ItemId>, cx: &mut Context<Self>) {
        let top = self.scroller.read(cx).logical_scroll_top().item_ix;
        let bookmark = self.scroll_bookmark(top);
        self.sync_rows_from(changed_item, bookmark, cx);
    }

    /// `sync_rows`, for a reader whose top row is `bookmark`.
    fn sync_rows_from(
        &mut self,
        changed_item: Option<&ItemId>,
        bookmark: ScrollBookmark,
        cx: &mut Context<Self>,
    ) {
        let was_following = self.scroller.read(cx).is_following_tail();
        let top_ix = self.scroller.read(cx).logical_scroll_top().item_ix;
        let old = self.rebuild_rows();
        self.look_at_line(cx);
        self.fetch_turn_diffs(cx);
        let changed_row = changed_item.and_then(|id| self.row_of_item(id));
        let plan = plan_row_sync(&old, &self.rows, was_following, top_ix, changed_row, || {
            // A bare index says nothing about where the row went.
            (!matches!(bookmark, ScrollBookmark::Row(_)))
                .then(|| self.row_of_bookmark(&bookmark))
                .flatten()
        });

        self.scroller.update(cx, |s, cx| {
            for (range, count) in plan.splices {
                s.splice(range, count, cx);
            }
            for row in plan.remeasure {
                s.remeasure_items(row..row + 1, cx);
            }
            if let Some(row) = plan.restore_row {
                s.scroll_to_item(row, cx);
            }
        });
    }

    pub(crate) fn apply_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        let Some(model) = ThreadModel::from_snapshot(snapshot) else {
            return;
        };
        let preserve = (self.model.is_some()
            && self.reveal.is_none()
            && !self.scroller.read(cx).is_following_tail())
        .then(|| {
            let top = self.scroller.read(cx).logical_scroll_top().item_ix;
            (top, self.scroll_bookmark(top))
        });
        self.markdown.clear();
        self.media.growing.clear();
        self.named.clear();
        // What was fetched besides went with the old model.
        self.steps_asked.clear();
        self.loading_older = false;
        // Views keep their state across a reconnect: only those whose item
        // is gone are dropped. Markdown documents are built lazily when rows
        // scroll into view (`ensure_markdown_for_row`) so opening long threads
        // never blocks the UI thread parsing hundreds of off-screen replies.
        self.views
            .retain(|id, _| model.items.iter().any(|i| &i.id == id));
        self.model = Some(model);
        self.cards_changed(cx);
        let old = self.rebuild_rows();
        self.look_at_line(cx);
        self.fetch_turn_diffs(cx);
        let count = self.rows.len();
        let wanted = self.reveal.take();
        let reveal = wanted.as_ref().and_then(|id| self.row_of_item(id));
        let mut preserve_row = None;
        // The reader's row, when it is still there: where it was and is.
        let mut keep = None;
        if let Some(id) = wanted.filter(|_| reveal.is_none() && self.has_older()) {
            // In an earlier turn: bring turns in until it is here.
            self.reveal = Some(id);
            self.load_older(cx);
        } else if reveal.is_none()
            && let Some((old_ix, bookmark)) = preserve
        {
            match self.row_of_bookmark(&bookmark) {
                Some(row) => {
                    preserve_row = Some(row);
                    keep = old
                        .get(old_ix)
                        .is_some_and(|was| was.same_kind(&self.rows[row]))
                        .then_some((old_ix, row));
                }
                None => {
                    if let ScrollBookmark::Item(id) = bookmark
                        && self.has_older()
                    {
                        self.reveal = Some(id);
                        self.load_older(cx);
                        if count > 0 {
                            preserve_row = Some(0);
                        }
                    } else if count > 0 {
                        preserve_row = Some(old_ix.min(count - 1));
                    }
                }
            }
        }
        let target = reveal.or(preserve_row);
        self.scroller.update(cx, |s, cx| {
            if keep.is_some() && s.item_count() == old.len() {
                for (range, count) in splices_around(0..old.len(), 0..count, keep) {
                    s.splice(range, count, cx);
                }
                s.remeasure_items(0..count, cx);
                return;
            }
            s.reset(count, cx);
            match target {
                Some(row) => {
                    s.scroll_to_item(row, cx);
                }
                None => s.scroll_to_end(cx),
            }
        });
        cx.notify();
    }

    pub(crate) fn apply_event(
        &mut self,
        env: &loft_protocol::EventEnvelope,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.model.as_mut() else {
            return;
        };
        if self.elsewhere {
            let ahead = env.at_ms - clock_ms(cx);
            self.engine_ahead_ms = Some(ahead_by(self.engine_ahead_ms, ahead));
        }
        let queued = model.queue.len();
        if !model.apply_event(env) {
            return;
        }
        // A message joined the queue: bring it into view.
        let joined = model.queue.len() > queued;
        let changed = match &env.event {
            Event::ItemUpserted { item } => {
                if self.markdown.contains_key(&item.id) || item.status == ItemStatus::InProgress {
                    self.sync_markdown(item, cx);
                }
                self.sync_view(item, cx);
                if item.status != ItemStatus::InProgress
                    && crate::media::may_bring_files(&item.body)
                {
                    self.media.may_have_changed();
                }
                if is_card(item) {
                    self.cards_changed(cx);
                }
                Some(item.id.clone())
            }
            Event::RequestOpened { request } | Event::RequestUpdated { request } => {
                request.item_id.clone()
            }
            _ => None,
        };
        self.sync_rows(changed.as_ref(), cx);
        // One that waits for the person now says so, and is higher.
        if let (Event::QueueUpdated { .. }, Some(first)) = (
            &env.event,
            self.rows.iter().position(|r| matches!(r, Row::Queued(_))),
        ) {
            let queued = first..self.rows.len();
            self.scroller
                .update(cx, |s, cx| s.remeasure_items(queued, cx));
        }
        if joined {
            self.scroller.update(cx, |s, cx| s.scroll_to_end(cx));
        }
        // A turn's changes came in: its card appears under it.
        if let Event::TurnUpdated { turn } = &env.event {
            self.remeasure_turn_footer(&turn.id, cx);
            // (What runs beside its steps can have written files too.)
            if turn.status.is_terminal() {
                self.media.may_have_changed();
            }
        }
        cx.notify();
    }

    pub(crate) fn apply_delta(&mut self, delta: &Delta, cx: &mut Context<Self>) {
        let Some(model) = self.model.as_mut() else {
            return;
        };
        if !model.apply_delta(delta) {
            return;
        }
        let Some(item) = model.items.iter().find(|i| i.id == delta.item_id) else {
            return;
        };
        // Borrowed where it lies: a copy of the body for every chunk is the
        // whole of a reply (or of a command's output, megabytes of it) over
        // and over as it grows.
        if let ItemBody::AssistantMessage { text } = &item.body {
            // `set_text` appends incrementally when the new text extends the old.
            let shown = crate::items::arrived(text);
            let growing = self.media.growing.entry(item.id.clone()).or_default();
            if let Some(shown) = growing.grows(shown) {
                Self::show_markdown(&mut self.markdown, &item.id, &shown, cx);
            }
            // A chunk that may close an inline code span, on a daemon
            // elsewhere: what is in it might be a file there.
            if self.elsewhere && delta.text.contains('`') {
                let (id, text) = (item.id.clone(), text.clone());
                self.ask_which_are_files(&id, &text, cx);
            }
        }
        if let Some(row) = self.row_of_item(&delta.item_id) {
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(row..row + 1, cx);
            });
        }
        cx.notify();
    }

    /// A view's page goes when its item stops being a view (the call was
    /// turned down after all). Pages are made as rows are drawn
    /// ([`crate::view::ensure`]).
    fn sync_view(&mut self, item: &loft_protocol::Item, _cx: &mut Context<Self>) {
        if !crate::view::is_view(item) {
            self.views.remove(&item.id);
        }
    }

    /// The page of the view in item `id`, once its row has been drawn.
    pub(crate) fn view(&self, id: &ItemId) -> Option<crate::view::Shown> {
        self.views.get(id).map(|(shown, _)| shown.clone())
    }

    /// The thread's last view, if it has one (dev hooks).
    pub(crate) fn last_view_item(&self) -> Option<ItemId> {
        let model = self.model.as_ref()?;
        model
            .items
            .iter()
            .rev()
            .find(|item| crate::view::is_view(item))
            .map(|item| item.id.clone())
    }

    /// Where one of the thread's views is drawn right now (dev hooks).
    pub(crate) fn a_view_bounds(&self, cx: &App) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        self.views.values().find_map(|(shown, _)| shown.bounds(cx))
    }

    /// One of the thread's views that is a real page of the app's own (dev
    /// hooks).
    pub(crate) fn a_view_embed(&self) -> Option<Entity<crate::embed::EmbedView>> {
        self.views.values().find_map(|(shown, _)| match shown {
            crate::view::Shown::Embed(embed) => Some(embed.clone()),
            crate::view::Shown::Page(_) => None,
        })
    }

    /// Keep a view's page, and measure its row again whenever the page
    /// changes height.
    pub(crate) fn adopt_view(
        &mut self,
        id: ItemId,
        shown: crate::view::Shown,
        cx: &mut Context<Self>,
    ) {
        use crate::panel::page::PageResized;
        let item = id.clone();
        let resized = match &shown {
            crate::view::Shown::Page(page) => {
                cx.subscribe(page, move |this, _, _: &PageResized, cx| {
                    this.remeasure(&item, cx);
                    cx.notify();
                })
            }
            crate::view::Shown::Embed(embed) => {
                cx.subscribe(embed, move |this, _, _: &PageResized, cx| {
                    this.remeasure(&item, cx);
                    cx.notify();
                })
            }
        };
        self.views.insert(id, (shown, resized));
    }

    /// An item's row changed height by itself (a view's page grew):
    /// measure it again.
    pub(crate) fn remeasure(&mut self, id: &ItemId, cx: &mut Context<Self>) {
        if let Some(row) = self.row_of_item(id) {
            self.scroller.update(cx, |s, cx| {
                s.remeasure_items(row..row + 1, cx);
            });
        }
    }

    /// Cheap read-only check before calling [`Self::ensure_markdown_for_row`].
    pub(crate) fn needs_markdown_for_row(&self, row_ix: usize) -> bool {
        let (Some(model), Some(Row::Item(i))) = (self.model.as_ref(), self.rows.get(row_ix)) else {
            return false;
        };
        let Some(item) = model.items.get(*i) else {
            return false;
        };
        matches!(item.body, ItemBody::AssistantMessage { .. })
            && !self.markdown.contains_key(&item.id)
    }

    /// Lazily parse and cache the Markdown `TextViewState` for a visible row.
    pub(crate) fn ensure_markdown_for_row(&mut self, row_ix: usize, cx: &mut Context<Self>) {
        let Some(&Row::Item(i)) = self.rows.get(row_ix) else {
            return;
        };
        let Some((id, text)) = self
            .model
            .as_ref()
            .and_then(|m| m.items.get(i))
            .and_then(|item| match &item.body {
                ItemBody::AssistantMessage { text } if !self.markdown.contains_key(&item.id) => {
                    Some((item.id.clone(), text.clone()))
                }
                _ => None,
            })
        else {
            return;
        };
        Self::sync_markdown_text(&mut self.markdown, &id, &text, cx);
        if text.contains('`') {
            self.ask_which_are_files(&id, &text, cx);
        }
    }

    /// The Markdown document of item `ix`, a reply or a message of yours,
    /// made now if it has none yet (find in the conversation highlights
    /// in it, so it needs one even off screen).
    pub(crate) fn ensure_markdown_for_item(
        &mut self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TextViewState>> {
        let item = self.model.as_ref()?.items.get(ix)?;
        if let Some(md) = self.markdown.get(&item.id) {
            return Some(md.clone());
        }
        let (id, text, reply) = match &item.body {
            ItemBody::AssistantMessage { text } => (item.id.clone(), text.clone(), true),
            ItemBody::UserMessage { text, .. } => {
                let (text, _) = crate::thread_ref::split(text);
                // (As it is drawn: an agent's words are Markdown, the person's aren't.)
                let text = match is_news(&item.body) {
                    true => crate::items::user_markdown(&text),
                    false => crate::items::plain_markdown(&text),
                };
                (item.id.clone(), text, false)
            }
            _ => return None,
        };
        Self::sync_markdown_text(&mut self.markdown, &id, &text, cx);
        if reply && text.contains('`') {
            self.ask_which_are_files(&id, &text, cx);
        }
        self.markdown.get(&id).cloned()
    }

    /// Lazily parse Markdown for visible assistant messages of a subagent tab.
    pub(crate) fn ensure_markdown_for_parent(&mut self, parent: &ItemId, cx: &mut Context<Self>) {
        let missing: Vec<(ItemId, String)> = self
            .model
            .as_ref()
            .into_iter()
            .flat_map(|m| &m.items)
            .filter(|i| i.parent_id.as_ref() == Some(parent))
            .filter_map(|item| match &item.body {
                ItemBody::AssistantMessage { text } if !self.markdown.contains_key(&item.id) => {
                    Some((item.id.clone(), text.clone()))
                }
                _ => None,
            })
            .collect();
        for (id, text) in missing {
            Self::sync_markdown_text(&mut self.markdown, &id, &text, cx);
            if text.contains('`') {
                self.ask_which_are_files(&id, &text, cx);
            }
        }
    }

    /// Keep a markdown document per assistant message in sync with its text.
    fn sync_markdown(&mut self, item: &loft_protocol::Item, cx: &mut Context<Self>) {
        let id = &item.id;
        if let ItemBody::AssistantMessage { text } = &item.body {
            if item.status == ItemStatus::InProgress {
                self.grow_markdown(id, text, cx);
            } else {
                self.media.growing.remove(id);
                Self::sync_markdown_text(&mut self.markdown, id, text, cx);
            }
            self.ask_which_are_files(id, text, cx);
        }
    }

    /// On another computer (a browser, a window on an SSH host): ask its
    /// daemon which paths in the reply are files, so they link to them as
    /// they do on the desktop (`file_links`). The reply is read again once
    /// one is.
    fn ask_which_are_files(&mut self, id: &ItemId, text: &str, cx: &mut Context<Self>) {
        // (Not the store's to say here: it may be mid-update, with this
        // thread inside it.)
        if !self.elsewhere || self.id.is_there().is_some() {
            return;
        }
        let Some(cwd) = self.model.as_ref().map(|m| m.thread.cwd.clone()) else {
            return;
        };
        let paths = crate::file_links::paths_to_ask(&self.id, text, &cwd);
        if paths.is_empty() {
            return;
        }
        let body = Request::FilesExist {
            paths: paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            thread_id: Some(self.id.clone()),
        };
        let item = id.clone();
        self.fetch(body, cx, move |this, result, cx| {
            let files = match result {
                Ok(Response::FilesExist { files }) => Some(files),
                _ => None,
            };
            if crate::file_links::record(&this.id, &paths, files.as_deref()) {
                this.read_again(&item, cx);
            }
        });
    }

    /// Parse a reply's Markdown again (what its paths are has changed).
    fn read_again(&mut self, item: &ItemId, cx: &mut Context<Self>) {
        let Some(text) = self.model.as_ref().and_then(|m| {
            m.items
                .iter()
                .find(|i| &i.id == item)
                .and_then(|i| match &i.body {
                    ItemBody::AssistantMessage { text } => Some(text.clone()),
                    _ => None,
                })
        }) else {
            return;
        };
        if let Some(md) = self.markdown.get(item) {
            let text = crate::media::set_apart(&text).into_owned();
            md.update(cx, |md, cx| {
                // Set to something else first: the same text is no change.
                md.set_text("", cx);
                md.set_text(&text, cx);
            });
        }
        cx.notify();
    }

    /// [`Self::sync_markdown`] for a reply's text, with only the documents
    /// borrowed (the text may be the model's own).
    fn sync_markdown_text(
        markdown: &mut HashMap<ItemId, Entity<TextViewState>>,
        id: &ItemId,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        Self::show_markdown(markdown, id, &crate::media::set_apart(text), cx);
    }

    /// A reply that is still being written.
    fn grow_markdown(&mut self, id: &ItemId, text: &str, cx: &mut Context<Self>) {
        let growing = self.media.growing.entry(id.clone()).or_default();
        if let Some(shown) = growing.grows(text) {
            Self::show_markdown(&mut self.markdown, id, &shown, cx);
        }
    }

    fn show_markdown(
        markdown: &mut HashMap<ItemId, Entity<TextViewState>>,
        id: &ItemId,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        match markdown.get(id) {
            Some(md) => md.update(cx, |md, cx| md.set_text(text, cx)),
            None => {
                let md = cx.new(|cx| TextViewState::markdown(text, cx).selectable(true));
                markdown.insert(id.clone(), md);
            }
        }
    }
}

/// A report from the agent shown in the timeline.
pub struct InfoCard {
    pub kind: loft_protocol::AgentInfoKind,
    /// Shown after the first `after` items.
    pub after: usize,
    pub state: CardState,
    /// Details unfolded.
    pub open: bool,
    /// Usage: the last week rather than the last day.
    pub week: bool,
    /// Usage: which kind of source to list (0 = all).
    pub filter: usize,
    /// Usage: the model the breakdown shows.
    pub model: usize,
    /// Context: sections unfolded (MCP tools, memory files, …).
    pub expanded: Vec<&'static str>,
}

pub enum CardState {
    Loading,
    Ready(serde_json::Value),
    Failed(String),
}

/// The operation name when a tool call is one of Aere Agents' own MCP tools
/// (e.g. `mcp__agentloft__spawn_thread` → `Some("spawn_thread")`), including
/// legacy Kiro (`Other` / `@agentloft/<op>`) and Antigravity
/// (`Mcp_agentloft_<op>`) items recorded before ACP normalized them.
pub(crate) fn agentloft_mcp_op<'a>(tool: &'a str, title: &'a str) -> Option<&'a str> {
    let valid = |op: &'a str| (!op.is_empty() && !op.contains(' ')).then_some(op);
    if let Some((_, op)) = tool.split_once("agentloft__") {
        return valid(op);
    }
    if let Some(op) = tool
        .strip_prefix("mcp_agentloft_")
        .or_else(|| tool.strip_prefix("Mcp_agentloft_"))
    {
        return valid(op);
    }
    if tool == "Other"
        && let Some(op) = title.strip_prefix("@agentloft/")
    {
        return valid(op);
    }
    None
}

/// Whether a tool call is Aere Agents' `spawn_thread` MCP tool.
pub(crate) fn is_spawn_thread(tool: &str, title: &str) -> bool {
    agentloft_mcp_op(tool, title) == Some("spawn_thread")
}

/// A subagent (Task/Agent call) or a thread the agent started
/// (`spawn_thread`): shown as an agent card.
pub(crate) fn is_agent(item: &loft_protocol::Item) -> bool {
    matches!(&item.body, ItemBody::ToolCall { tool_kind, tool, title, .. }
        if *tool_kind == loft_protocol::ToolKind::Subagent
            || is_spawn_thread(tool, title))
}

/// The thread id in a `spawn_thread` result (its JSON, or the text around it).
pub(crate) fn spawned_thread_id(output: &str) -> Option<ThreadId> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(output)
        && let Some(id) = v.get("thread_id").and_then(|v| v.as_str())
    {
        return Some(ThreadId(id.to_owned()));
    }
    let at = output.find("\"thread_id\"")?;
    let rest = &output[at + 11..];
    let start = rest.find('"')? + 1;
    let len = rest[start..].find('"')?;
    Some(ThreadId(rest[start..start + len].to_owned()))
}

/// Whether an agent card's agent is still at work.
pub(crate) fn agent_running(
    item: &loft_protocol::Item,
    live_spawned: &std::collections::HashSet<ThreadId>,
) -> bool {
    match &item.body {
        // Not `subagent_status(..).running`: that also works out what the
        // card says (a walk through the thread's items and several copies
        // of the agent's report), and this is asked of every agent of every
        // folded turn each time the rows are rebuilt.
        ItemBody::ToolCall {
            tool_kind: loft_protocol::ToolKind::Subagent,
            ..
        } => crate::items::subagent_running(item),
        ItemBody::ToolCall { output, .. } => {
            item.status == ItemStatus::InProgress
                || output
                    .as_deref()
                    .and_then(spawned_thread_id)
                    .is_some_and(|id| live_spawned.contains(&id))
        }
        _ => false,
    }
}

/// Left out of timelines: Claude's internal deferred-tool loading, and a
/// finished thought with nothing to show (just a blank row).
pub(crate) fn is_noise(item: &loft_protocol::Item) -> bool {
    match &item.body {
        ItemBody::ToolCall { tool, .. } => tool == "ToolSearch",
        ItemBody::Reasoning { text } => {
            text.trim().is_empty() && item.status != ItemStatus::InProgress
        }
        body => is_about_change(body) || is_with_question(body),
    }
}

enum WorkUnit {
    Step {
        reasoning: Option<usize>,
        tools: Vec<usize>,
    },
    Other(Row),
}

impl WorkUnit {
    fn row(self, items: &[loft_protocol::Item], running: bool) -> Row {
        let (reasoning, tools) = match self {
            Self::Step { reasoning, tools } => (reasoning, tools),
            Self::Other(row) => return row,
        };
        let active = running
            && (reasoning.iter().chain(&tools)).any(|&i| items[i].status == ItemStatus::InProgress);
        Row::WorkStep {
            reasoning,
            tools,
            active,
            first: false,
            last: false,
        }
    }
}

/// What a running turn's line says (`aere-steps`), and since when its words
/// stand there: new ones fade in.
#[derive(Default)]
pub(crate) struct NowLine {
    turn: Option<loft_protocol::TurnId>,
    line: aere_steps::Line,
    playful: aere_steps::Playful,
    /// By GPUI's clock.
    verb_since: Option<Instant>,
    rest_since: Option<Instant>,
}

impl NowLine {
    /// Answers how long until the next look.
    fn look(
        &mut self,
        now_ms: i64,
        steps: &[aere_steps::Running],
        turn: &loft_protocol::Turn,
        reads: impl FnOnce() -> Option<String>,
        cx: &App,
    ) -> Duration {
        let now = cx.background_executor().now();
        let before = self.line.shown().cloned();
        let playful = || self.playful.next(now_ms as u64);
        let again = (self.line).look(now_ms, steps, turn.started_at_ms, reads, playful);
        self.fade(before, now);
        Duration::from_millis(again.saturating_sub(now_ms).clamp(1, 1000) as u64)
    }

    /// The agent waits for the person: that stands there until they answered.
    fn waits(&mut self, now_ms: i64, cx: &App) {
        if self.shown().is_some_and(|shown| shown.is_still) {
            return;
        }
        let before = self.line.shown().cloned();
        self.line.waits(now_ms, "Waiting for you");
        self.fade(before, cx.background_executor().now());
    }

    /// What is new on it fades in.
    fn fade(&mut self, before: Option<aere_steps::Shown>, now: Instant) {
        let (before, shown) = (before.as_ref(), self.line.shown());
        if before.map(|s| &s.verb) != shown.map(|s| &s.verb) {
            self.verb_since = Some(now);
        }
        let rest = |s: &aere_steps::Shown| (s.link, s.rest.clone(), s.more);
        if before.map(rest) != shown.map(rest) {
            self.rest_since = Some(now);
        }
    }

    pub(crate) fn shown(&self) -> Option<&aere_steps::Shown> {
        self.line.shown()
    }

    /// How far its verb and what follows it have faded in, 0 to 1.
    pub(crate) fn fades(&self, cx: &App) -> (f32, f32) {
        const FADE: f32 = 0.18;
        let now = cx.background_executor().now();
        let fade = |since: Option<Instant>| {
            since.map_or(1., |at| {
                (now.duration_since(at).as_secs_f32() / FADE).min(1.)
            })
        };
        (fade(self.verb_since), fade(self.rest_since))
    }
}

/// What the agent does in its running turn, for its line. One that still
/// runs from before its last words counts only while nothing newer runs.
/// Helpers have cards of their own in the chat: they are named only while
/// the agent does nothing else itself.
fn running_steps(model: &ThreadModel, turn: &loft_protocol::TurnId) -> Vec<aere_steps::Running> {
    /// So many at most: they are read at every event.
    const NAMED: usize = 50;
    let is_open = |item: &&loft_protocol::Item| item.status == ItemStatus::InProgress;
    let (mut own, mut helpers) = (Vec::new(), Vec::new());
    let items = (model.items.iter().rev())
        .filter(|item| item.turn_id.as_ref() == Some(turn) && item.parent_id.is_none());
    for item in items {
        let is_words = matches!(
            item.body,
            ItemBody::AssistantMessage { .. } | ItemBody::UserMessage { .. }
        );
        if is_words && !own.is_empty() || own.len() == NAMED {
            break;
        }
        if is_agent(item) {
            helpers.extend(Some(item).filter(is_open));
        } else if is_step_tool(item) && !is_noise(item) {
            own.extend(Some(item).filter(is_open));
        }
    }
    helpers.truncate(NAMED);
    let named = if own.is_empty() { helpers } else { own };
    named.into_iter().rev().filter_map(running_step).collect()
}

/// How far another computer's clock is ahead, now that an event says `now`. A late event only makes it look less, and one that was a moment
/// on its way changes nothing: the line's clock is to go on evenly.
fn ahead_by(before: Option<i64>, now: i64) -> i64 {
    before.filter(|before| now <= before + 2000).unwrap_or(now)
}

#[test]
fn a_late_event_doesnt_put_the_other_clock_back() {
    let mut ahead = None;
    for (now, expected) in [
        (-60_000, -60_000), // the first one, a minute late
        (5_000, 5_000),
        (5_900, 5_000),
        (-20_000, 5_000),
        (9_000, 9_000),
    ] {
        ahead = Some(ahead_by(ahead, now));
        assert_eq!(ahead, Some(expected));
    }
}

/// This computer's time.
fn clock_ms(cx: &App) -> i64 {
    // A test puts it forward with GPUI's clock.
    if cfg!(test) {
        static BEGAN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let now = cx.background_executor().now();
        let began = *BEGAN.get_or_init(|| now);
        let (after, before) = (now.duration_since(began), began.duration_since(now));
        return 1_700_000_000_000 + after.as_millis() as i64 - before.as_millis() as i64;
    }
    crate::items::now_ms()
}

fn running_step(item: &loft_protocol::Item) -> Option<aere_steps::Running> {
    use aere_steps::Kind;
    use loft_protocol::ToolKind;
    let ItemBody::ToolCall {
        tool,
        tool_kind,
        title,
        input,
        ..
    } = &item.body
    else {
        return None;
    };
    let kind = match tool_kind {
        ToolKind::Command => Kind::Command,
        ToolKind::FileChange => Kind::Change,
        ToolKind::FileRead => Kind::Read,
        ToolKind::Search => Kind::Search,
        ToolKind::WebFetch => Kind::Page,
        ToolKind::Mcp => Kind::Mcp,
        ToolKind::Subagent => Kind::Helper,
        ToolKind::Todo => Kind::Todo,
        ToolKind::Other => Kind::Other,
    };
    let words = aere_steps::words(aere_steps::Step {
        kind,
        tool,
        title,
        input,
    });
    Some(aere_steps::Running {
        id: item.id.0.clone(),
        words,
        began: item.started_at_ms.unwrap_or(item.updated_at_ms),
    })
}

fn is_step_tool(item: &loft_protocol::Item) -> bool {
    matches!(item.body, ItemBody::ToolCall { .. })
        && !is_agent(item)
        && !crate::ask::is_record(item)
        && !crate::view::is_view(item)
}

/// The agent waits for an answer; a helper of its own doing so leaves it
/// at work.
fn waits_itself(model: &ThreadModel) -> bool {
    let mut asked = model.open_requests().filter(|r| !r.holds_no_turn());
    asked.any(|r| {
        let item = (r.item_id.as_ref()).and_then(|id| model.items.iter().find(|i| i.id == *id));
        item.is_none_or(|i| i.parent_id.is_none())
    })
}

/// The mode a `default_permission_mode` says, `None` for the agent's own.
pub(crate) fn usual_mode(setting: &str) -> Option<loft_protocol::PermissionMode> {
    serde_json::from_value(serde_json::json!(setting)).ok()
}

/// `mode` as `default_permission_mode` has it.
pub(crate) fn usual_mode_setting(
    mode: Option<loft_protocol::PermissionMode>,
) -> loft_config::SettingValue {
    let said = mode.and_then(|mode| serde_json::to_value(mode).ok());
    let said = said.as_ref().and_then(|mode| mode.as_str());
    loft_config::SettingValue::Str(said.unwrap_or("harness-default").to_owned())
}

/// Pair each thought with the tool calls it immediately triggers; leave steers,
/// interim notes, subagents, views and questions as standalone rows.
fn build_work_units(items: &[loft_protocol::Item], work: &[usize]) -> Vec<WorkUnit> {
    let mut units = Vec::new();
    let mut k = 0;
    while k < work.len() {
        let ix = work[k];
        if matches!(items[ix].body, ItemBody::Reasoning { .. }) {
            k += 1;
            let mut tools = Vec::new();
            while k < work.len() && is_step_tool(&items[work[k]]) {
                tools.push(work[k]);
                k += 1;
            }
            units.push(WorkUnit::Step {
                reasoning: Some(ix),
                tools,
            });
        } else if is_step_tool(&items[ix]) {
            let mut tools = Vec::new();
            while k < work.len() && is_step_tool(&items[work[k]]) {
                tools.push(work[k]);
                k += 1;
            }
            units.push(WorkUnit::Step {
                reasoning: None,
                tools,
            });
        } else if is_agent(&items[ix]) {
            let mut members = Vec::new();
            while k < work.len() && is_agent(&items[work[k]]) {
                members.push(work[k]);
                k += 1;
            }
            units.push(WorkUnit::Other(Row::ToolGroup { members }));
        } else {
            units.push(WorkUnit::Other(Row::Item(ix)));
            k += 1;
        }
    }
    units
}

fn work_stats(items: &[loft_protocol::Item], work: &[usize], units: &[WorkUnit]) -> WorkStats {
    use loft_protocol::ToolKind;
    let mut stats = WorkStats::default();
    for unit in units {
        match unit {
            WorkUnit::Step { .. } => stats.steps += 1,
            WorkUnit::Other(Row::Item(i))
                if !is_said(&items[*i])
                    && !is_card(&items[*i])
                    && !crate::view::is_view(&items[*i]) =>
            {
                stats.steps += 1;
            }
            WorkUnit::Other(Row::ToolGroup { .. }) => stats.steps += 1,
            WorkUnit::Other(_) => {}
        }
    }
    for &i in work {
        if crate::ask::is_record(&items[i]) || crate::view::is_view(&items[i]) {
            continue;
        }
        if let ItemBody::ToolCall { tool_kind, .. } = &items[i].body {
            match tool_kind {
                ToolKind::FileRead => stats.reads += 1,
                ToolKind::FileChange => stats.edits += 1,
                ToolKind::Command => stats.commands += 1,
                ToolKind::Search => stats.searches += 1,
                ToolKind::WebFetch => stats.fetches += 1,
                ToolKind::Mcp => stats.mcp += 1,
                ToolKind::Subagent => stats.agents += 1,
                ToolKind::Todo | ToolKind::Other => stats.other += 1,
            }
        }
    }
    stats
}

/// Emit rows for a running turn's work: what the agent said and its cards as
/// they are, and the steps between them folded into one line each. Those
/// since the last of them are answered instead: they are behind the line at
/// the end, or on a rail over it when it is `open`.
fn push_live_rows(
    rows: &mut Vec<Row>,
    items: &[loft_protocol::Item],
    turn_id: &loft_protocol::TurnId,
    units: Vec<WorkUnit>,
    open: bool,
    expanded: &HashMap<ItemId, bool>,
) -> Vec<usize> {
    let members = |run: &[WorkUnit]| -> Vec<usize> {
        run.iter()
            .flat_map(|unit| match unit {
                WorkUnit::Step { reasoning, tools } => {
                    reasoning.iter().chain(tools).copied().collect()
                }
                WorkUnit::Other(_) => Vec::new(),
            })
            .collect()
    };
    let steps = |run: Vec<WorkUnit>| run.into_iter().map(|unit| unit.row(items, true));
    let fold = |run: &mut Vec<WorkUnit>, out: &mut Vec<Row>| {
        let run = std::mem::take(run);
        let folded = members(&run);
        let Some(first) = folded.first() else {
            return;
        };
        let key = ItemId(format!("rollup:{}:{}", turn_id.0, items[*first].id.0));
        let is_open = expanded.get(&key).copied().unwrap_or(false);
        out.push(Row::WorkRollup {
            key,
            steps: folded,
            expanded: is_open,
        });
        if is_open {
            out.extend(steps(run));
        }
    };

    let mut out: Vec<Row> = Vec::with_capacity(units.len());
    let mut run: Vec<WorkUnit> = Vec::new();
    for unit in units {
        if matches!(unit, WorkUnit::Step { .. }) {
            run.push(unit);
        } else {
            fold(&mut run, &mut out);
            out.push(unit.row(items, true));
        }
    }
    let behind = if open {
        out.extend(steps(run));
        Vec::new()
    } else {
        members(&run)
    };
    rows.extend(on_a_rail(out));
    behind
}

/// Steps next to each other share one rail.
fn on_a_rail(mut rows: Vec<Row>) -> Vec<Row> {
    let is_step: Vec<bool> = (rows.iter())
        .map(|row| matches!(row, Row::WorkStep { .. }))
        .collect();
    for (i, row) in rows.iter_mut().enumerate() {
        if let Row::WorkStep { first, last, .. } = row {
            *first = i == 0 || !is_step[i - 1];
            *last = !is_step.get(i + 1).copied().unwrap_or(false);
        }
    }
    rows
}

/// Rows for a list of top-level items: consecutive tool calls fold into
/// one group row; consecutive agents share an agents card.
pub(crate) fn push_runs(rows: &mut Vec<Row>, items: &[loft_protocol::Item], ixs: &[usize]) {
    let is_subagent = |i: usize| is_agent(&items[i]);
    // Questions, plans and views stand on their own, not in a tool group.
    let is_tool = |i: usize| is_step_tool(&items[i]);
    let mut k = 0;
    while k < ixs.len() {
        if is_tool(ixs[k]) {
            let mut members = Vec::new();
            while k < ixs.len() && is_tool(ixs[k]) {
                members.push(ixs[k]);
                k += 1;
            }
            rows.push(Row::ToolGroup { members });
        } else if is_subagent(ixs[k]) {
            let mut members = Vec::new();
            while k < ixs.len() && is_subagent(ixs[k]) {
                members.push(ixs[k]);
                k += 1;
            }
            rows.push(Row::ToolGroup { members });
        } else {
            rows.push(Row::Item(ixs[k]));
            k += 1;
        }
    }
}

type PlanLimitsCallback = Box<
    dyn FnOnce(
            &mut AppStore,
            u64,
            u64,
            Result<Response, loft_protocol::ErrorBody>,
            &mut Context<AppStore>,
        ) + 'static,
>;

/// Returns only the harnesses with a meter newly due in `[scheduled_due_ms, wake_now_ms]`
/// so older already-expired meters do not retrigger unrelated harness refreshes.
pub(crate) fn harnesses_due_at_wake(
    plan_limits: &HashMap<HarnessId, Vec<crate::info_cards::Limit>>,
    scheduled_due_ms: i64,
    wake_now_ms: i64,
) -> Vec<HarnessId> {
    plan_limits
        .iter()
        .filter(|(_, limits)| {
            limits.iter().any(|l| {
                l.resets_at_ms
                    .is_some_and(|at| at >= scheduled_due_ms && at <= wake_now_ms)
            })
        })
        .map(|(harness, _)| harness.clone())
        .collect()
}

#[cfg(all(test, feature = "test-support"))]
type StandIn = std::rc::Rc<dyn Fn(&Request) -> Result<Response, ErrorBody>>;

#[cfg(all(test, feature = "test-support"))]
#[path = "window_tests.rs"]
mod window_tests;

#[cfg(test)]
mod usual_mode_tests {
    use super::{usual_mode, usual_mode_setting};
    use loft_config::SettingValue;

    #[test]
    fn the_usual_mode_is_read_as_it_was_written() {
        let modes = crate::model_picker::MODES;
        assert!(modes.contains(&None) && modes.len() > 4);
        for mode in modes {
            let SettingValue::Str(setting) = usual_mode_setting(mode) else {
                panic!("{mode:?} isn't words");
            };
            assert_eq!(usual_mode(&setting), mode, "{setting}");
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod idle_tests {
    use super::*;
    use gpui::TestAppContext;

    fn fake_thread(id: &str, harness: &str, status: ThreadStatus, updated_at_ms: i64) -> Thread {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "project_id": "p",
            "title": id,
            "cwd": "/tmp",
            "harness": harness,
            "status": status,
            "created_at_ms": 0,
            "updated_at_ms": updated_at_ms,
        }))
        .unwrap()
    }

    #[gpui::test]
    fn settings_do_not_poll_while_idle_and_keep_theme_stamp_separate(cx: &mut TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        paths.ensure_dirs().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let handle = runtime.handle().clone();
        let store = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(paths.clone(), cx);
            crate::windows::init(handle.clone(), paths.clone(), cx);
            cx.new(|cx| AppStore::new(handle, paths.clone(), None, cx))
        });
        cx.run_until_parked();
        assert!(!store.read_with(cx, |s, _| s.disabled_agents.contains(HarnessId::CODEX)));

        // Advancing 60 seconds with no filesystem changes must wake no settings timer.
        let initial_themes = store.read_with(cx, |s, _| s.themes_stamp.clone());
        #[cfg(not(target_arch = "wasm32"))]
        let (_tx, rx) = tokio::sync::mpsc::channel::<()>(1);
        #[cfg(not(target_arch = "wasm32"))]
        {
            store.update(cx, |s, cx| s.attach_settings_watcher(None, rx, cx));
            assert!(store.read_with(cx, |s, _| s.settings_watcher.is_some()));
        }
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        assert!(!store.read_with(cx, |s, _| s.disabled_agents.contains(HarnessId::CODEX)));
        assert_eq!(
            store.read_with(cx, |s, _| s.themes_stamp.clone()),
            initial_themes
        );

        // External theme addition followed by an unrelated in-app `reload_agent_prefs`
        // must NOT swallow the pending `themes_stamp` change.
        std::fs::create_dir_all(paths.themes_dir()).unwrap();
        let theme_file = paths.themes_dir().join("custom.toml");
        std::fs::write(&theme_file, "name = \"Custom\"\n").unwrap();
        std::fs::write(paths.config_file(), "[harness.codex]\nenabled = false\n").unwrap();
        store.update(cx, |s, cx| s.reload_agent_prefs(cx));
        assert!(store.read_with(cx, |s, _| s.disabled_agents.contains(HarnessId::CODEX)));
        assert_ne!(
            store.read_with(cx, |s, _| s.themes_stamp.clone()),
            themes_stamp(&paths),
            "reload_agent_prefs must not acknowledge pending theme changes"
        );

        // Calling `reload_settings_if_changed` acknowledges the theme addition,
        // and deleting the theme file changes `themes_stamp` again.
        store.update(cx, |s, cx| s.reload_settings_if_changed(cx));
        cx.run_until_parked();
        let after_add = store.read_with(cx, |s, _| s.themes_stamp.clone());
        assert_eq!(after_add.len(), 1);
        std::fs::remove_file(&theme_file).unwrap();
        assert_ne!(themes_stamp(&paths), after_add);
        store.update(cx, |s, cx| s.reload_settings_if_changed(cx));
        cx.run_until_parked();
        assert!(store.read_with(cx, |s, _| s.themes_stamp.is_empty()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[gpui::test]
    fn settings_watcher_task_reloads_live_while_focused(cx: &mut TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        paths.ensure_dirs().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let handle = runtime.handle().clone();
        let store = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(paths.clone(), cx);
            crate::windows::init(handle.clone(), paths.clone(), cx);
            cx.new(|cx| AppStore::new(handle, paths.clone(), None, cx))
        });
        let _window = cx.add_window(|_, _| gpui_kit::EmptyView);
        let (tx, rx) = tokio::sync::mpsc::channel::<()>(1);
        store.update(cx, |s, cx| s.attach_settings_watcher(None, rx, cx));
        cx.run_until_parked();

        // Externally edit config.toml and create themes/ + a theme file while
        // the window stays open (without calling note_front or reload manually).
        std::fs::write(paths.config_file(), "[harness.codex]\nenabled = false\n").unwrap();
        std::fs::create_dir_all(paths.themes_dir()).unwrap();
        std::fs::write(paths.themes_dir().join("live.toml"), "name = \"Live\"\n").unwrap();
        tx.try_send(()).unwrap();
        cx.run_until_parked();

        assert!(
            store.read_with(cx, |s, _| s.disabled_agents.contains(HarnessId::CODEX)),
            "live watcher task should reload external config.toml while focused"
        );
        assert_eq!(
            store.read_with(cx, |s, _| s.themes_stamp.len()),
            1,
            "live watcher task should reload newly created themes/ while focused"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn live_os_watcher_detects_config_and_newly_created_themes_dir() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        paths.ensure_dirs().unwrap();
        assert!(
            !paths.themes_dir().exists(),
            "fresh home starts without themes/"
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (mut watcher, mut rx) = SettingsWatcher::start(&paths).expect("OS watcher available");
        assert!(!watcher.themes_watched);

        std::fs::write(paths.config_file(), "[harness.codex]\nenabled = false\n").unwrap();
        runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await })
            .expect("timed out waiting for config.toml event")
            .expect("watcher channel closed");

        std::fs::create_dir_all(paths.themes_dir()).unwrap();
        std::fs::write(paths.themes_dir().join("live.toml"), "name = \"Live\"\n").unwrap();
        runtime.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !watcher.themes_watched {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !left.is_zero(),
                    "timed out waiting for newly created themes/ event"
                );
                let _ = tokio::time::timeout(left, rx.recv()).await;
                watcher.sync_themes_watch();
            }
        });
        assert!(watcher.themes_watched);
        assert_eq!(themes_stamp(&paths).len(), 1);

        // Drain any coalesced creation events, then write a second file inside
        // the newly registered themes/ dir to prove it is actively watched.
        while rx.try_recv().is_ok() {}
        std::fs::write(paths.themes_dir().join("second.toml"), "name = \"Two\"\n").unwrap();
        runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await })
            .expect("timed out waiting for event inside newly registered themes/")
            .expect("watcher channel closed");
        assert_eq!(themes_stamp(&paths).len(), 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn settings_watcher_filters_db_noise_and_matches_config_and_themes() {
        let home = std::path::Path::new("/var/tmp/aere-home");
        let home_canon = std::path::Path::new("/private/var/tmp/aere-home");
        let config = home.join("private/config.toml");
        let themes = home.join("themes");
        let themes_canon = home_canon.join("themes");

        assert_eq!(
            should_reload_for_paths(
                &[home.join("private/config.toml")],
                home,
                home_canon,
                &config,
                &themes,
                &themes_canon,
            ),
            (true, false)
        );
        assert_eq!(
            should_reload_for_paths(
                &[home_canon.join("private/config.toml")],
                home,
                home_canon,
                &config,
                &themes,
                &themes_canon,
            ),
            (true, false)
        );
        assert_eq!(
            should_reload_for_paths(
                std::slice::from_ref(&themes_canon),
                home,
                home_canon,
                &config,
                &themes,
                &themes_canon,
            ),
            (true, true)
        );
        assert_eq!(
            should_reload_for_paths(
                &[themes_canon.join("ink.toml")],
                home,
                home_canon,
                &config,
                &themes,
                &themes_canon,
            ),
            (true, false)
        );
        assert_eq!(
            should_reload_for_paths(
                &[
                    home.join("private/aere-agents.db-wal"),
                    home.join("private/aere-agents.db-shm"),
                    home.join("ui-session.json"),
                ],
                home,
                home_canon,
                &config,
                &themes,
                &themes_canon,
            ),
            (false, false)
        );
    }

    #[gpui::test]
    fn inactive_threads_are_evicted_while_active_and_running_stay(cx: &mut TestAppContext) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let handle = runtime.handle().clone();
        let store = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.new(|cx| AppStore::unconnected(handle, paths, None, cx))
        });
        store.update(cx, |store, cx| {
            for i in 0..12 {
                let status = if i == 0 {
                    ThreadStatus::Running
                } else {
                    ThreadStatus::Idle
                };
                store.workspace.threads.push(fake_thread(
                    &format!("t{i}"),
                    HarnessId::CLAUDE,
                    status,
                    i as i64 * 1000,
                ));
            }
            for i in 0..12 {
                store.select_thread(ThreadId(format!("t{i}")), cx);
            }
        });
        store.read_with(cx, |store, _| {
            assert!(
                store.threads.len() <= 8,
                "expected bounded thread cache, got {}",
                store.threads.len()
            );
            assert!(store.threads.contains_key(&ThreadId("t0".into())));
            assert!(store.threads.contains_key(&ThreadId("t11".into())));
            assert!(!store.threads.contains_key(&ThreadId("t1".into())));
            assert!(store.is_harness_in_use(&HarnessId::claude()));
            assert!(!store.is_harness_in_use(&HarnessId(HarnessId::CODEX.into())));
        });
    }
}
