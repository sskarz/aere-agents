// Changed for Aere Agents: new here.
//! A chat on another machine asks the person something. What is allowed is allowed there, by that machine's own buttons, and only where all
//! of what it would do is shown.

use super::super::*;
use super::page::{Chat, ThereView};
use super::*;
use crate::ask::AskForm;
use crate::command_text;
use aere_wire::{Ask, AskOption, Tool};
use gpui_kit::Focusable as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use loft_protocol::{DecisionKind, QuestionOption, RequestKind, RequestStatus, RuntimeRequest};

const MOST_BUTTONS: usize = 6;
/// Of what a button says.
const BUTTON_CHARACTERS: usize = 90;

/// The question as it came.
pub(super) fn read(state: &MachineChatState) -> Option<Ask> {
    serde::Deserialize::deserialize(state.ask.as_ref()?).ok()
}

fn is_yes(option: &AskOption) -> bool {
    !option.kind.starts_with("reject")
}

/// The buttons it gets: no yes to what isn't shown whole.
fn buttons(ask: &Ask) -> Vec<&AskOption> {
    let is_cut = ask.tool.is_cut == Some(true);
    let mut options: Vec<_> = (ask.options.iter())
        .filter(|option| !(is_cut && is_yes(option)))
        .take(MOST_BUTTONS)
        .collect();
    // The yes stands last, at the end of the card.
    options.sort_by_key(|option| is_yes(option));
    options
}

fn headline(tool: &Tool) -> &'static str {
    match tool.kind.as_str() {
        _ if tool.plan.is_some() => "Has a plan for you",
        "execute" => "Run this command?",
        "edit" | "delete" | "move" => "Change files?",
        _ => "Use this tool?",
    }
}

/// All of what it would do, part for part.
fn parts(tool: &Tool) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut say = |text: &str| {
        let text = command_text::shown(text.trim_end());
        if !text.trim().is_empty() && !parts.contains(&text) {
            parts.push(text);
        }
    };
    say(&tool.title);
    if tool.plan.is_none() {
        tool.detail.iter().for_each(|detail| say(detail));
    }
    let changes = || tool.changes.iter().flatten();
    for path in tool.paths.iter().flatten() {
        if !changes().any(|change| change.path == *path) {
            say(path);
        }
    }
    for change in changes() {
        let mut text = change.path.clone();
        if change.is_patch == Some(true) {
            text = format!("{text}\n{}", change.new);
        } else {
            let old = change
                .old
                .iter()
                .flat_map(|old| old.lines())
                .map(|line| ('-', line));
            for (sign, line) in old.chain(change.new.lines().map(|line| ('+', line))) {
                text.push_str(&format!("\n{sign}{line}"));
            }
        }
        say(&text);
    }
    if tool.plan.is_none() {
        tool.input.iter().for_each(|input| say(input));
    }
    // A command's name is only its first line once more.
    if tool.kind == "execute" && parts.len() > 1 {
        let first = |text: &str| {
            text.split(['\n', '\u{23CE}'])
                .next()
                .map(|line| line.trim().to_owned())
        };
        if first(&parts[0]) == first(&parts[1]) {
            parts.remove(0);
        }
    }
    parts
}

/// The agent's own question, as the form takes it.
fn asked(ask: &Ask, chat: &ThreadId) -> Option<RuntimeRequest> {
    let question = ask.question.as_ref()?;
    let options = question.options.iter().map(|option| QuestionOption {
        label: command_text::words_on_a_line(&option.label, 200),
        description: option
            .detail
            .as_deref()
            .map(command_text::words)
            .unwrap_or_default(),
    });
    let one = loft_protocol::Question {
        id: String::new(),
        header: String::new(),
        question: command_text::words(&question.text),
        options: options.collect(),
        multi_select: question.multi_select,
        allow_other: question.allows_other,
        secret: question.is_secret,
    };
    Some(RuntimeRequest {
        id: request_there(chat, &ask.id),
        thread_id: chat.clone(),
        turn_id: None,
        item_id: None,
        kind: RequestKind::Question,
        title: String::new(),
        detail: serde_json::json!({ "questions": [one] }),
        options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        status: RequestStatus::Open,
        decision: None,
        opened_at_ms: 0,
        reply: None,
    })
}

impl ThereView {
    /// The card over the box, while the chat asks something.
    pub(super) fn ask_card(
        &mut self,
        chat: &Chat,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = chat.there()?;
        let ask = self.store.read(cx).other_machines.ask(&id).cloned();
        let name = match &ask {
            Some(ask) => request_there(&id, &ask.id),
            None => RequestId(String::new()),
        };
        self.let_go(chat, &id, &name, window, cx);
        let ask = ask?;
        let card = match &ask.question {
            Some(_) => self.question(chat, &id, &ask, p, window, cx)?,
            None => self.permission(chat, &id, &name, &ask, p, cx),
        };
        // A long one scrolls: its buttons and the box below stay in the window.
        let card = PinnedCards {
            id: SharedString::from(format!("{}-{}", name.0, position(&ask))),
            cards: vec![card],
        };
        Some(card.into_any_element())
    }

    /// What was asked in this chat before.
    fn let_go(
        &mut self,
        chat: &Chat,
        id: &ThreadId,
        now: &RequestId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let of_chat = format!("{id}:");
        let is_over = |request: &RequestId| request.0.starts_with(&of_chat) && request != now;
        self.answered.retain(|request| !is_over(request));
        let mut had_keys = false;
        let (window_now, app) = (&*window, &*cx);
        self.forms.retain(|request, (_, form)| {
            let goes = is_over(request);
            had_keys |= goes && form.read(app).unsent(window_now, app).1;
            !goes
        });
        // What is typed next is for the agent again.
        if had_keys {
            self.focus_box(Some(chat), window, cx);
        }
    }

    fn question(
        &mut self,
        chat: &Chat,
        id: &ThreadId,
        ask: &Ask,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let request = asked(ask, id)?;
        let (name, at) = (request.id.clone(), position(ask));
        // The next of several may come under the same name.
        if self.forms.get(&name).is_none_or(|(of, _)| *of != at) {
            let store = self.store.clone();
            let known = store.read(cx).known_there(id);
            let agent = known.map_or_else(|| "The agent".into(), |chat| chat.agent_name.clone());
            let project = ProjectId(format!("{CWD_THERE}{}", chat.machine));
            // Not from under somebody's hands: the rest of a sentence would answer it.
            let is_in_box = (self.boxes.get(&chat.key())).is_some_and(|writing| {
                let field = writing.field.read(cx);
                field.focus_handle(cx).is_focused(window) && field.value().is_empty()
            });
            let now = cx.background_executor().now();
            let is_typing = (store.read(cx).requests_just_came).borrow().is_typing(now);
            let takes_keys = is_in_box && !is_typing;
            let form = cx.new(|cx| {
                AskForm::from_there(
                    project,
                    request,
                    store,
                    agent.into(),
                    takes_keys,
                    window,
                    cx,
                )
            });
            self.forms.insert(name.clone(), (at, form));
        }
        let form = self.forms.get(&name)?.1.clone();
        let question = ask.question.as_ref()?;
        let count = question.position_count;
        let step = |way: &'static str, icon, is_on: bool, back: bool| {
            let (chat, request) = (chat.clone(), ask.id.clone());
            Button::new(way)
                .cursor_pointer()
                .ghost()
                .xsmall()
                .icon(Icon::new(icon))
                .tooltip(way)
                .disabled(!is_on)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(id) = chat.id.clone() else { return };
                    let act = MachineAct::Move {
                        chat: id,
                        request: request.clone(),
                        back,
                    };
                    let store = this.store.clone();
                    store.update(cx, |s, cx| s.do_there(&chat.machine, act, cx));
                }))
        };
        let steps = (count > 1).then(|| {
            let may_go_on = question.answered_before == Some(true) && at + 1 < count;
            h_flex()
                .justify_end()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(p.muted_foreground)
                .child(step("Back", IconName::ChevronLeft, at > 0, true))
                .child(format!("{} of {count}", at + 1))
                .child(step("Next", IconName::ChevronRight, may_go_on, false))
        });
        let earlier = question.earlier_answer.as_ref().map(|answer| {
            let words = answer.join(", ");
            div()
                .px_1()
                .text_sm()
                .text_color(p.muted_foreground)
                .child(format!(
                    "Your answer: {}",
                    command_text::words_on_a_line(&words, 200)
                ))
        });
        Some(
            v_flex()
                .gap_1()
                .children(steps)
                .children(earlier)
                .child(form)
                .into_any_element(),
        )
    }

    fn permission(
        &self,
        chat: &Chat,
        id: &ThreadId,
        name: &RequestId,
        ask: &Ask,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_answered = self.answered.contains(name);
        let tool = &ask.tool;
        let agent = self.store.read(cx).known_there(id);
        let who = agent.map(|chat| command_text::line(&chat.agent_name, 60));
        let logo = agent.map(|chat| crate::brand::agent_logo(chat.agent.as_str(), px(17.), p));
        let mut row = h_flex().gap_2().flex_wrap().justify_end();
        for option in buttons(ask) {
            let words = command_text::words_on_a_line(&option.name, BUTTON_CHARACTERS);
            let button = Button::new(SharedString::from(format!(
                "there-{}-{}",
                name.0, option.id
            )))
            .cursor_pointer()
            .label(words.clone())
            .disabled(is_answered);
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(move || format!("answer {words}"));
            let button = match option.kind.as_str() {
                "allow_once" => button.primary(),
                kind if kind.starts_with("reject") => button.secondary(),
                // Told apart at a glance: a slip mustn't give the wider yes.
                _ => button.outline(),
            };
            let (chat, request, name) = (chat.clone(), ask.id.clone(), name.clone());
            let option = option.id.clone();
            row = row.child(button.on_click(cx.listener(move |this, e, _, cx| {
                if crate::just_came::ignores(&this.store, &name, e, cx) {
                    return;
                }
                this.answer(&chat, &request, &option, name.clone(), cx);
            })));
        }
        let mut body: Vec<AnyElement> = (parts(tool).into_iter())
            .map(|part| {
                div()
                    .min_w_0()
                    .max_w_full()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(p.muted)
                    .font_family(p.mono.clone())
                    .text_size(p.mono_size)
                    .child(part)
                    .into_any_element()
            })
            .collect();
        if let Some(plan) = &tool.plan {
            let view =
                crate::text::markdown(SharedString::from(format!("plan-{}", name.0)), plan.clone());
            body = vec![crate::items::code_blocks(view).into_any_element()];
        }
        if tool.is_cut == Some(true) {
            let machine = self
                .machine(cx)
                .map_or("that machine", |machine| &machine.name);
            let words = match tool.plan {
                Some(_) => {
                    format!("This plan is too long to show here. Read and answer it on {machine}.")
                }
                None => format!("Not all of it can be shown here. Allow it on {machine}."),
            };
            body.push(div().text_sm().child(words).into_any_element());
        }
        h_flex()
            .relative()
            .child(crate::just_came::guard(&self.store, name, cx))
            .p(px(18.))
            .gap(px(14.))
            .flex_wrap()
            .items_end()
            .justify_end()
            .when(is_answered, |d| d.opacity(0.6))
            .child(ink::sheet(p.red, p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(240.))
                    .gap(px(7.))
                    .child(
                        h_flex()
                            .gap(px(9.))
                            .items_center()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .children(logo)
                            .children(who),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(headline(tool)),
                    )
                    .children(body),
            )
            .child(row)
            .into_any_element()
    }

    /// One answer for each card: it stands still until that machine says what came of it.
    fn answer(
        &mut self,
        chat: &Chat,
        request: &str,
        option: &str,
        name: RequestId,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = chat.id.clone() else { return };
        if !self.answered.insert(name.clone()) {
            return;
        }
        let act = MachineAct::Answer {
            chat: id,
            request: request.to_owned(),
            option: Some(option.to_owned()),
            words: None,
        };
        let page = cx.weak_entity();
        self.store.update(cx, |s, cx| {
            let now = cx.background_executor().now();
            s.requests_just_came.borrow_mut().start_over(now);
            s.act_there(&chat.machine, act, cx, move |s, result, cx| {
                if let Err(why) = result {
                    s.fail(why, cx);
                    // It still waits there.
                    cx.defer(move |cx| {
                        _ = page.update(cx, |page, cx| {
                            page.answered.remove(&name);
                            cx.notify();
                        });
                    });
                }
            });
        });
        cx.notify();
    }
}

/// Which of the questions asked together.
fn position(ask: &Ask) -> i64 {
    ask.question.as_ref().map_or(0, |q| q.position_index)
}

#[cfg(test)]
mod words {
    use super::*;
    use serde_json::json;

    fn ask(tool: serde_json::Value) -> Ask {
        let options = json!([
            { "id": "a", "name": "Allow", "kind": "allow_once" },
            { "id": "b", "name": "Always", "kind": "allow_always" },
            { "id": "c", "name": "Deny", "kind": "reject_once" },
        ]);
        let mut whole = json!({ "id": "r", "title": "", "kind": "other", "status": "pending" });
        for (key, value) in tool.as_object().unwrap() {
            whole[key] = value.clone();
        }
        serde_json::from_value(json!({ "id": "r", "tool": whole, "options": options })).unwrap()
    }

    #[test]
    fn what_isnt_shown_whole_can_only_be_denied() {
        let names = |ask: &Ask| {
            buttons(ask)
                .iter()
                .map(|o| o.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&ask(json!({}))), ["Deny", "Allow", "Always"]);
        assert_eq!(names(&ask(json!({ "isCut": true }))), ["Deny"]);
    }

    #[test]
    fn all_it_would_do_is_said() {
        let command = ask(
            json!({ "kind": "execute", "title": "ls \u{23CE} rm -r x", "detail": "ls\nrm -r x" }),
        );
        assert_eq!(parts(&command.tool), ["ls\nrm -r x"]);
        let named = ask(json!({ "kind": "execute", "title": "List", "detail": "rm -r x" }));
        assert_eq!(parts(&named.tool), ["List", "rm -r x"]);
        let edit = ask(json!({
            "kind": "edit", "title": "Edit a.txt", "paths": ["a.txt", "b.txt"], "input": "{\"mode\":1}",
            "changes": [{ "path": "a.txt", "old": "one", "new": "two" }],
        }));
        let said = ["Edit a.txt", "b.txt", "a.txt\n-one\n+two", "{\"mode\":1}"];
        assert_eq!(parts(&edit.tool), said);
    }
}
