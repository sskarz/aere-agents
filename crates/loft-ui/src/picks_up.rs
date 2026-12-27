// Changed for Aere Agents: new here.
//! One agent goes on where another stopped: the line in the chat that says so,
//! and the card that asks when an agent is nearly out of its plan
//! (`Thread::low`).

use crate::ink;
use crate::items::chevron;
use crate::store::{AppStore, ThreadState};
use crate::theme::Palette;
use crate::workspace::harness_name;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, Entity, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};
use loft_client::model::ThreadModel;
use loft_protocol::{
    HarnessId, Item, ItemBody, ItemStatus, LowUsage, OtherAgent, ThreadStatus, Told,
};

/// The agent of the last turn, if the next one is another's. Not while that
/// one waits for its limit: it is said to.
pub(crate) fn waits(model: &ThreadModel) -> Option<&HarnessId> {
    if model.running_turn().is_some() || model.thread.limit.is_some() {
        return None;
    }
    let last = model.turns.last()?.harness.as_ref()?;
    (last != &model.thread.harness).then_some(last)
}

/// Another agent is picked for a running chat, in a list where its model and
/// mode are picked too. It goes on once the list is closed and all of that is
/// set.
#[derive(Debug, Default)]
pub(crate) struct Choosing {
    to: Option<HarnessId>,
    open_requests: usize,
    closed: bool,
}

impl Choosing {
    pub(crate) fn pick(&mut self, to: HarnessId) {
        self.to = Some(to);
        self.closed = false;
    }

    pub(crate) fn asked(&mut self) {
        self.open_requests += 1;
    }

    pub(crate) fn answered(&mut self) {
        self.open_requests = self.open_requests.saturating_sub(1);
    }

    pub(crate) fn closed(&mut self) {
        self.closed = true;
    }

    pub(crate) fn goes_on(&self) -> Option<HarnessId> {
        (self.closed && self.open_requests == 0)
            .then(|| self.to.clone())
            .flatten()
    }
}

/// Who makes an agent, for the person who lets it read a chat.
fn maker(agent: &str) -> Option<&'static str> {
    Some(match agent {
        HarnessId::CLAUDE => "Anthropic",
        HarnessId::CODEX => "OpenAI",
        HarnessId::ANTIGRAVITY => "Google",
        HarnessId::KIRO => "Amazon",
        HarnessId::COPILOT => "GitHub",
        HarnessId::OPENCODE => "your provider",
        _ => return None,
    })
}

/// What picking `agent` (called `name`) means for the chat.
pub(crate) fn reads(agent: &str, name: &str) -> String {
    match maker(agent) {
        Some(maker) => format!("{name} reads this chat · {maker}"),
        None => format!("{name} reads this chat"),
    }
}

/// The start of a turn without what the engine said in the person's place, to
/// have the new agent go on by itself.
pub(crate) fn said(items: &[Item], lead: &[usize]) -> Vec<usize> {
    let mut said = Vec::with_capacity(lead.len());
    let mut by_itself = false;
    for &i in lead {
        match items[i].body {
            ItemBody::Handoff { carries_on, .. } => by_itself = carries_on,
            ItemBody::UserMessage { .. } if std::mem::take(&mut by_itself) => continue,
            _ => {}
        }
        said.push(i);
    }
    said
}

/// Whether another agent went on with this turn, which a limit had ended: then
/// the line says why it stopped, and it hasn't failed.
pub(crate) fn went_on(model: &ThreadModel, turn_ix: usize) -> bool {
    let next = model.turns.get(turn_ix + 1);
    next.is_some_and(|next| {
        (model.items.iter())
            .find(|i| i.turn_id.as_ref() == Some(&next.id))
            .is_some_and(|i| {
                matches!(
                    i.body,
                    ItemBody::Handoff {
                        after_limit: true,
                        ..
                    }
                )
            })
    })
}

/// "Codex picks up", and why.
fn words(
    from: &HarnessId,
    to: &HarnessId,
    ran_low: bool,
    failed: bool,
) -> (String, Option<String>) {
    let to = harness_name(to);
    let what = if failed {
        format!("{to} didn't pick up")
    } else {
        format!("{to} picks up")
    };
    let why = ran_low.then(|| format!("· {} ran low", harness_name(from)));
    (what, why)
}

/// What the new agent was told: a word, and what it stands for.
fn rows(told: &Told, cwd: &str) -> Vec<(&'static str, String)> {
    let folder = cwd
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    [
        ("Asked", told.asked.as_str()),
        ("Last", &told.last),
        ("Got to", &told.got_to),
        ("Folder", folder),
    ]
    .into_iter()
    .filter(|(_, text)| !text.is_empty())
    .map(|(word, text)| (word, text.to_owned()))
    .collect()
}

fn stroke(
    from: &HarnessId,
    to: &HarnessId,
    ran_low: bool,
    failed: bool,
    p: &Palette,
) -> gpui_kit::Div {
    let (what, why) = words(from, to, ran_low, failed);
    h_flex()
        .gap(px(8.))
        .items_center()
        .text_sm()
        .text_color(p.foreground)
        .child(crate::brand::agent_logo(from.as_str(), px(17.), p))
        .child(ink::mark(&aere_ink::SWITCH, p.red))
        .child(crate::brand::agent_logo(to.as_str(), px(18.), p))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(what),
        )
        .when_some(why, |d, why| {
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(p.muted_foreground)
                    .child(why),
            )
        })
}

/// The line while the new agent waits for the next message.
pub(crate) fn waiting_line(model: &ThreadModel, p: &Palette) -> AnyElement {
    let Some(from) = waits(model) else {
        return div().into_any_element();
    };
    let thread = &model.thread;
    stroke(from, &thread.harness, thread.ran_low, false, p).into_any_element()
}

/// The line where another agent went on. Pressing it shows what it was told.
pub(crate) fn line(
    thread: &Entity<ThreadState>,
    item: &Item,
    open: bool,
    cwd: &str,
    p: &Palette,
) -> AnyElement {
    let ItemBody::Handoff {
        from_harness,
        to_harness,
        text,
        told,
        ran_low,
        ..
    } = &item.body
    else {
        return div().into_any_element();
    };
    let failed = item.status == ItemStatus::Failed;
    let (thread, key) = (thread.clone(), item.id.clone());
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex().child(
                stroke(from_harness, to_harness, *ran_low, failed, p)
                    .id(SharedString::from(format!("picks-up-{}", item.id)))
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        thread.update(cx, |t, cx| t.toggle(key.clone(), false, cx));
                    })
                    .child(div().text_color(p.muted_foreground).child(chevron(open))),
            ),
        )
        .when(open, |d| {
            d.child(match told {
                Some(told) => {
                    v_flex()
                        .gap_1()
                        .children(rows(told, cwd).into_iter().map(|(word, text)| {
                            h_flex()
                                .gap_2()
                                .items_start()
                                .text_sm()
                                .child(
                                    div()
                                        .w(px(56.))
                                        .flex_none()
                                        .text_color(p.muted_foreground)
                                        .child(word),
                                )
                                .child(div().flex_1().min_w_0().child(text))
                        }))
                }
                // From before it was kept in short.
                None => v_flex()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(text.clone()),
            })
        })
        .into_any_element()
}

/// Who may go on instead, while the person hasn't said.
fn offer(model: &ThreadModel, now_ms: i64) -> Option<(&LowUsage, &OtherAgent)> {
    let low = model.thread.low.as_ref().filter(|low| !low.staying)?;
    // Its agent has all of its plan again.
    if low.resets_at_ms.is_some_and(|at| at <= now_ms) {
        return None;
    }
    if model.running_turn().is_some() || model.thread.status == ThreadStatus::Archived {
        return None;
    }
    Some((low, low.others.first()?))
}

/// "Claude Code is almost used up": stay, or go on with another?
pub(crate) fn low_card(
    model: &ThreadModel,
    store: &Entity<AppStore>,
    p: &Palette,
) -> Option<AnyElement> {
    let (low, other) = offer(model, chrono::Utc::now().timestamp_millis())?;
    let thread = &model.thread;
    let how = if thread.limit.is_some() {
        "used up"
    } else {
        "almost used up"
    };
    let back = low
        .resets_at_ms
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(crate::info_cards::local_time);
    let answer = |to: Option<HarnessId>| {
        let (store, id) = (store.clone(), thread.id.clone());
        move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            let (id, to) = (id.clone(), to.clone());
            store.update(cx, |s, cx| s.hand_off(id, to, cx));
        }
    };
    let card = h_flex()
        .relative()
        .mt_2()
        .px(px(18.))
        .py(px(14.))
        .gap(px(12.))
        .flex_wrap()
        .justify_end()
        .child(ink::sheet(p.foreground, p))
        .child(crate::brand::agent_logo(
            thread.harness.as_str(),
            px(20.),
            p,
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(180.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{} is {how}", harness_name(&thread.harness))),
                )
                .when_some(back, |d, at| {
                    d.child(
                        div()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(format!("Back at {at}")),
                    )
                }),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("low-stay")
                        .cursor_pointer()
                        .secondary()
                        .label("Stay")
                        .on_click(answer(None)),
                )
                .child(
                    Button::new("low-go-on")
                        .cursor_pointer()
                        .primary()
                        .label(format!("Go on with {}", harness_name(&other.harness)))
                        .on_click(answer(Some(other.harness.clone()))),
                ),
        );
    Some(card.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const CLAUDE: &str = HarnessId::CLAUDE;
    const CODEX: &str = HarnessId::CODEX;

    /// A chat with `agent` whose turns were run by `turns`.
    fn chat(agent: &str, turns: &[&str], more: Value) -> ThreadModel {
        let id = loft_protocol::ThreadId::new();
        let mut thread = json!({
            "id": id, "project_id": loft_protocol::ProjectId::new(), "title": "",
            "cwd": "/home/me/kettle-shop", "harness": agent, "status": "idle",
            "created_at_ms": 0, "updated_at_ms": 0,
        });
        let fields = thread.as_object_mut().expect("an object");
        fields.extend(more.as_object().expect("an object").clone());
        let turns = turns.iter().enumerate().map(|(ordinal, harness)| {
            json!({
                "id": loft_protocol::TurnId::new(), "thread_id": id, "ordinal": ordinal,
                "status": "completed", "started_at_ms": 0, "harness": harness,
            })
        });
        ThreadModel {
            seq: 0,
            turns: serde_json::from_value(turns.collect()).expect("turns"),
            thread: serde_json::from_value(thread).expect("a thread"),
            items: Vec::new(),
            requests: Vec::new(),
            queue: Vec::new(),
            older: false,
            outline: Vec::new(),
            early: Default::default(),
        }
    }

    fn item(body: ItemBody) -> Item {
        serde_json::from_value(json!({
            "id": loft_protocol::ItemId::new(), "thread_id": loft_protocol::ThreadId::new(),
            "ordinal": 0, "status": "completed", "body": body,
            "created_at_ms": 0, "updated_at_ms": 0,
        }))
        .expect("an item")
    }

    fn handoff(carries_on: bool, after_limit: bool) -> Item {
        item(ItemBody::Handoff {
            from_harness: HarnessId::claude(),
            from_model: None,
            to_harness: HarnessId(CODEX.into()),
            to_model: None,
            strategy: loft_protocol::HandoffStrategy::Full,
            selected_items: 0,
            omitted_items: 0,
            delivery: None,
            text: String::new(),
            told: None,
            ran_low: false,
            carries_on,
            after_limit,
        })
    }

    #[test]
    fn a_picked_agent_goes_on_once_all_is_set() {
        let mut c = Choosing::default();
        c.pick(HarnessId(CODEX.into()));
        c.asked();
        // Its model, and the list closes with that.
        c.asked();
        c.closed();
        assert_eq!(c.goes_on(), None);
        c.answered();
        assert_eq!(c.goes_on(), None);
        c.answered();
        assert_eq!(c.goes_on(), Some(HarnessId(CODEX.into())));
        // The list is open again: nobody goes on yet.
        c.pick(HarnessId::claude());
        assert_eq!(c.goes_on(), None);
        c.closed();
        assert_eq!(c.goes_on(), Some(HarnessId::claude()));
    }

    #[test]
    fn the_list_says_who_reads_the_chat_and_who_makes_it() {
        assert_eq!(reads(CODEX, "Codex"), "Codex reads this chat · OpenAI");
        assert_eq!(reads("my-own", "Mine"), "Mine reads this chat");
    }

    #[test]
    fn a_turn_another_agent_went_on_with_has_not_failed() {
        // After a mistake or a stop, the chat still says so.
        for after_limit in [true, false] {
            let mut model = chat(CODEX, &[CLAUDE, CODEX], json!({}));
            assert!(!went_on(&model, 0));
            for (turn, item) in [(0, message("one")), (1, handoff(true, after_limit))] {
                let turn_id = Some(model.turns[turn].id.clone());
                model.items.push(Item { turn_id, ..item });
            }
            assert_eq!(went_on(&model, 0), after_limit);
            assert!(!went_on(&model, 1));
        }
    }

    fn message(text: &str) -> Item {
        item(ItemBody::UserMessage {
            text: text.into(),
            attachments: Vec::new(),
            from: None,
        })
    }

    #[test]
    fn the_line_is_there_from_the_pick_to_the_next_turn() {
        let none = json!({});
        let claude = HarnessId::claude();
        // A new chat, or one that stays with its agent.
        assert_eq!(waits(&chat(CODEX, &[], none.clone())), None);
        assert_eq!(waits(&chat(CLAUDE, &[CLAUDE], none.clone())), None);
        assert_eq!(
            waits(&chat(CODEX, &[CODEX, CLAUDE], none.clone())),
            Some(&claude)
        );
        // One that couldn't begin gave the chat back.
        let limit = json!({"limit": {"resets_at_ms": 1, "resume": true}});
        assert_eq!(waits(&chat(CLAUDE, &[CLAUDE, CODEX], limit)), None);
        // Picking the first one again takes it away.
        assert_eq!(waits(&chat(CLAUDE, &[CODEX, CLAUDE], none.clone())), None);
        // From the next turn on, the chat has a line of its own.
        let mut works = chat(CODEX, &[CLAUDE, CODEX], none);
        works.turns[1].status = loft_protocol::TurnStatus::Running;
        assert_eq!(waits(&works), None);
    }

    #[test]
    fn what_the_engine_said_for_the_person_is_not_shown_as_theirs() {
        let by_itself = [handoff(true, true), message("go on"), message("and hurry")];
        assert_eq!(said(&by_itself, &[0, 1, 2]), [0, 2]);
        // With the person's own next message, it is theirs.
        let by_hand = [handoff(false, false), message("now the third")];
        assert_eq!(said(&by_hand, &[0, 1]), [0, 1]);
        assert_eq!(said(&by_hand, &[1]), [1]);
    }

    #[test]
    fn the_line_says_who_goes_on_and_why() {
        let (claude, codex) = (HarnessId::claude(), HarnessId(CODEX.into()));
        assert_eq!(
            words(&claude, &codex, false, false),
            ("Codex picks up".to_owned(), None)
        );
        let why = Some("· Claude Code ran low".to_owned());
        assert_eq!(
            words(&claude, &codex, true, true),
            ("Codex didn't pick up".to_owned(), why)
        );
    }

    #[test]
    fn what_the_agent_was_told_is_up_to_four_rows() {
        let mut told = Told {
            asked: "Draw three layouts".into(),
            last: "Put the third on dark paper".into(),
            got_to: "1 and 2 are done".into(),
        };
        let named = |told: &Told, cwd: &str| -> Vec<String> {
            (rows(told, cwd).into_iter())
                .map(|(word, text)| format!("{word}: {text}"))
                .collect()
        };
        assert_eq!(
            named(&told, "/home/me/kettle-shop/"),
            [
                "Asked: Draw three layouts",
                "Last: Put the third on dark paper",
                "Got to: 1 and 2 are done",
                "Folder: kettle-shop"
            ]
        );
        told.last.clear();
        told.got_to.clear();
        assert_eq!(
            named(&told, r"C:\Users\me\kettle-shop"),
            ["Asked: Draw three layouts", "Folder: kettle-shop"]
        );
        assert_eq!(named(&Told::default(), "/"), [""; 0]);
    }

    #[test]
    fn it_asks_only_while_there_is_something_to_say() {
        let others = json!([{ "harness": CODEX, "left": 80 }, { "harness": "opencode" }]);
        let asks = |low: Value| {
            let model = chat(CLAUDE, &[CLAUDE], json!({ "low": low }));
            offer(&model, 1000).map(|(_, other)| other.harness.to_string())
        };
        assert_eq!(
            asks(json!({ "used": 96, "others": others })).as_deref(),
            Some(CODEX)
        );
        assert_eq!(asks(Value::Null), None);
        // Nobody else has enough, or they said they stay.
        assert_eq!(asks(json!({ "used": 96 })), None);
        assert_eq!(asks(json!({ "others": others, "staying": true })), None);
        // Until the limit resets, and no longer.
        assert!(asks(json!({ "others": others, "resets_at_ms": 1001 })).is_some());
        assert_eq!(
            asks(json!({ "others": others, "resets_at_ms": 1000 })),
            None
        );

        let low = json!({ "low": { "others": others } });
        let mut works = chat(CLAUDE, &[CLAUDE], low.clone());
        works.turns[0].status = loft_protocol::TurnStatus::Running;
        assert!(offer(&works, 0).is_none());
        let mut away = chat(CLAUDE, &[CLAUDE], low);
        away.thread.status = ThreadStatus::Archived;
        assert!(offer(&away, 0).is_none());
    }
}
