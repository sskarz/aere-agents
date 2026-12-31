// Changed for Aere Agents: new here.
//! A chat on another machine asks the person something. What is allowed is allowed there, by that machine's own buttons, and only where all
//! of what it would do is shown.

use super::super::*;
use super::page::{Chat, ThereView};
use super::*;
use crate::ask::change::{ChangeCard, Way};
use crate::ask::{Among, AskForm, Goes, change, sheet};
use crate::command_text;
use aere_wire::{Ask, AskOption, Tool};
use gpui_kit::Focusable as _;
use loft_protocol::{
    DecisionKind, ProjectChange, QuestionOption, RequestKind, RequestStatus, RuntimeRequest,
};

const MOST_BUTTONS: usize = 6;
/// Of what a button says.
const BUTTON_CHARACTERS: usize = 90;

/// All a card shows, in characters. Whoever asks for more has to be answered there.
const MOST_SHOWN: usize = 60_000;

/// What the agent asks, as it is shown here.
pub(super) struct Asked {
    pub ask: Ask,
    /// Its name here, of all that is asked in it: the same request in other words is another one, so that no answer goes to what the person
    /// didn't see.
    pub name: RequestId,
    parts: Vec<String>,
    /// What it wants to change about its project, where that can be shown whole.
    change: Option<ProjectChange>,
}

fn goes(question: &aere_wire::Question) -> Goes {
    match question {
        it if it.source.is_some() => Goes::ToTool,
        it if !it.is_secret => Goes::Open,
        it if it.is_stored == Some(true) => Goes::Stored,
        _ => Goes::ToAgent,
    }
}

/// The question as it came.
pub(super) fn read(chat: &ThreadId, state: &MachineChatState) -> Option<Asked> {
    use std::hash::{Hash as _, Hasher as _};
    let mut ask: Ask = serde::Deserialize::deserialize(state.ask.as_ref()?).ok()?;
    if let Some(question) = &mut ask.question {
        question.options.truncate(aere_wire::MAX_CHOICES);
        question.position_count = question.position_count.clamp(0, 99);
        question.position_index = question.position_index.clamp(0, 99);
    }
    // Where that machine puts a secret stands in the first line. If that isn't shown whole, it can't be given here.
    let first = ask.question.as_ref().and_then(|question| {
        let line = question.text.split('\n').next().unwrap_or_default();
        (goes(question) == Goes::Stored).then(|| command_text::words(line))
    });
    if first.is_some_and(|line| line.chars().count() > crate::ask::MOST_OF_A_LINE) {
        ask.question = None;
        ask.tool.is_cut = Some(true);
    }
    take_plan(&mut ask.tool);
    let mut parts = parts(&ask.tool);
    let long = |text: &str| text.chars().count();
    if parts.iter().map(|part| long(part)).sum::<usize>() > MOST_SHOWN {
        parts.clear();
        ask.tool.is_cut = Some(true);
    }
    if ask
        .tool
        .plan
        .as_deref()
        .is_some_and(|plan| long(plan) > MOST_SHOWN)
    {
        ask.tool.plan = Some(String::new());
        ask.tool.is_cut = Some(true);
    }
    let asked = ask.question.as_ref().and_then(|it| it.change.as_ref());
    // (Its lines are compared with those that were there, so both count.)
    let change = asked
        .and_then(|asked| change::read(asked))
        .filter(|change| {
            let old = change.instructions.iter().map(|it| &*it.old);
            // (Each line's end too: a change can be nothing but lines.)
            let all = change
                .brings()
                .into_iter()
                .chain(old)
                .map(|text| long(text) + 1);
            ask.tool.is_cut != Some(true) && all.sum::<usize>() <= MOST_SHOWN
        });
    let mut hasher = std::hash::DefaultHasher::new();
    let is_change = asked.is_some();
    let whole = asked.and_then(|asked| serde_json::to_string(asked).ok());
    (is_change, whole, change.is_some()).hash(&mut hasher);
    (&parts, &ask.tool.kind, &ask.tool.plan, ask.tool.is_cut).hash(&mut hasher);
    for option in &ask.options {
        (&option.id, &option.name, &option.kind).hash(&mut hasher);
    }
    if let Some(question) = &ask.question {
        (&question.text, &question.source, question.position_index).hash(&mut hasher);
        (
            question.multi_select,
            question.allows_other,
            question.is_secret,
            question.is_stored,
            // Back at one they answered, there is a way on.
            question.answered_before,
        )
            .hash(&mut hasher);
        for option in &question.options {
            (&option.label, &option.detail).hash(&mut hasher);
        }
    }
    let name = format!("{}:{:x}", ask.id, hasher.finish());
    Some(Asked {
        name: request_there(chat, &name),
        ask,
        parts,
        change,
    })
}

fn is_yes(option: &AskOption) -> bool {
    !option.kind.starts_with("reject")
}

/// The buttons it gets: no yes to what isn't shown whole.
fn buttons(ask: &Ask) -> Vec<&AskOption> {
    let is_cut = ask.tool.is_cut == Some(true);
    let is_whole = |option: &&AskOption| {
        let name = command_text::words_on_a_line(&option.name, BUTTON_CHARACTERS + 1);
        name.chars().count() <= BUTTON_CHARACTERS
    };
    let no = ask.options.iter().filter(|option| !is_yes(option)).take(2);
    let mut options: Vec<_> = no.collect();
    // (One whose name says more than fits is none.)
    let yes = (ask.options.iter()).filter(|option| is_yes(option) && !is_cut);
    options.extend(yes.filter(is_whole).take(MOST_BUTTONS - options.len()));
    // As the agent has them.
    let is_in = |option: &&AskOption| options.iter().any(|it| std::ptr::eq(*it, *option));
    ask.options.iter().filter(is_in).collect()
}

fn headline(tool: &Tool) -> &'static str {
    match tool.kind.as_str() {
        _ if tool.plan.is_some() => "Has a plan for you",
        "execute" => "Run this command?",
        "edit" | "delete" | "move" => "Change files?",
        _ => "Use this tool?",
    }
}

/// The command, if there is nothing else in it at all: written again it is the same, letter for letter.
fn only_a_command(said: &str) -> Option<String> {
    let input: serde_json::Map<String, serde_json::Value> = serde_json::from_str(said).ok()?;
    if serde_json::to_string(&input).ok()? != said {
        return None;
    }
    let command = input.get("command").filter(|_| input.len() == 1)?;
    command.as_str().map(str::to_owned)
}

const PLAN: &str = "switch_mode";

/// As today's apps do with what arrives: the plan in `plan`, and what was sent with it in `detail`. What can't be read as a whole isn't one.
fn take_plan(tool: &mut Tool) {
    let Some(whole) = (tool.input.as_ref().or(tool.detail.as_ref())).filter(|_| tool.kind == PLAN)
    else {
        return;
    };
    type Fields = serde_json::Map<String, serde_json::Value>;
    let fields = serde_json::from_str::<Fields>(whole);
    let is_broken = fields.is_err() && whole.starts_with('{');
    if let Ok(mut fields) = fields
        && let Some(serde_json::Value::String(inside)) = fields.get("plan").cloned()
        && (tool.plan.is_some() || !inside.trim().is_empty())
    {
        fields.remove("plan");
        tool.plan.get_or_insert(inside);
        tool.detail = (!fields.is_empty()).then(|| serde_json::Value::Object(fields).to_string());
        tool.input = None;
    } else if is_broken {
        tool.is_cut = Some(true);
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
    // (A plan stands for itself. What comes with it is shown too.)
    if tool.plan.is_none() || tool.kind != PLAN {
        say(&tool.title);
    }
    tool.detail.iter().for_each(|detail| say(detail));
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
    tool.input.iter().for_each(|input| say(input));
    // An input that is nothing but the command that is shown says nothing more.
    if parts.len() > 1
        && let Some(command) = tool.input.as_deref().and_then(only_a_command)
        && (tool.input.as_deref()).map(command_text::shown).as_ref() == parts.last()
        && parts[..parts.len() - 1].contains(&command_text::shown(command.trim_end()))
    {
        parts.pop();
    }
    // A command's name is only the command once more.
    if tool.kind == "execute" && parts.len() > 1 {
        let flat = |text: &str| {
            let text = text.replace('\u{23CE}', " ");
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let name = flat(&parts[0]);
        // (A long one's name is cut.)
        if flat(&parts[1]).starts_with(name.trim_end_matches('\u{2026}')) {
            parts.remove(0);
        }
    }
    parts
}

/// The agent's own question, as the form takes it.
fn asked(asked: &Asked, chat: &ThreadId) -> Option<RuntimeRequest> {
    let ask = &asked.ask;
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
        secret: question.hides_answer(),
    };
    Some(RuntimeRequest {
        id: asked.name.clone(),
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
            Some(asked) => asked.name.clone(),
            None => RequestId(String::new()),
        };
        self.let_go(chat, &id, &name, window, cx);
        let ask = ask?;
        let card = match &ask.ask.question {
            // (It scrolls by itself, and its buttons stay.)
            Some(question) if question.change.is_some() => {
                let card = self.change(chat, &ask, window, cx);
                return Some(div().pb(px(8.)).child(card).into_any_element());
            }
            Some(_) => self.question(chat, &id, &ask, p, window, cx)?,
            None => self.permission(chat, &id, &name, &ask, p, cx),
        };
        // A long one scrolls: its buttons and the box below stay in the window.
        let card = PinnedCards {
            id: SharedString::from(name.0),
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
        self.forms.retain(|request, form| {
            let goes = is_over(request);
            had_keys |= goes && form.read(app).unsent(window_now, app).1;
            !goes
        });
        self.changes.retain(|request, card| {
            let goes = is_over(request);
            had_keys |= goes && card.read(app).has_keys(window_now, app);
            !goes
        });
        // What is typed next is for the agent again.
        if had_keys {
            self.focus_box(Some(chat), window, cx);
        }
    }

    /// That machine is away, and its card with it until it is back: the keys go to the box.
    pub(super) fn hide_card(&mut self, chat: &Chat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = chat.there() else { return };
        let of_chat = format!("{id}:");
        let mut its = (self.forms.iter()).filter(|(request, _)| request.0.starts_with(&of_chat));
        let mut changes =
            (self.changes.iter()).filter(|(request, _)| request.0.starts_with(&of_chat));
        if its.any(|(_, form)| form.read(cx).unsent(window, cx).1)
            || changes.any(|(_, card)| card.read(cx).has_keys(window, cx))
        {
            self.focus_box(Some(chat), window, cx);
        }
    }

    fn change(
        &mut self,
        chat: &Chat,
        came: &Asked,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ChangeCard> {
        if let Some(card) = self.changes.get(&came.name) {
            return card.clone();
        }
        let called = (self.machine(cx)).map(|it| command_text::line(&it.name, 60));
        let way = Way::There {
            machine: chat.machine.clone(),
            called: called.unwrap_or_else(|| "that machine".into()),
            chat: chat.id.clone().unwrap_or_default(),
            request: came.ask.id.clone(),
        };
        let (name, change, store) = (came.name.clone(), came.change.clone(), self.store.clone());
        let card = cx.new(|cx| ChangeCard::new(name, change, way, store, window, cx));
        self.changes.insert(came.name.clone(), card.clone());
        card
    }

    fn question(
        &mut self,
        chat: &Chat,
        id: &ThreadId,
        came: &Asked,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (ask, name) = (&came.ask, &came.name);
        let question = ask.question.as_ref()?;
        if !self.forms.contains_key(name) {
            let request = asked(came, id)?;
            let store = self.store.clone();
            let known = store.read(cx).known_there(id);
            let agent = known.map_or("The agent", |chat| chat.agent_name.as_str());
            // Not the agent wants to know it, but a tool server through it.
            let agent = match &question.source {
                Some(source) => format!("{agent} \u{00B7} {}", command_text::line(source, 60)),
                None => agent.to_owned(),
            };
            let project = ProjectId(format!("{CWD_THERE}{}", chat.machine));
            // Not from under somebody's hands: the rest of a sentence would answer it.
            let is_in_box = (self.boxes.get(&chat.key())).is_some_and(|writing| {
                let field = writing.field.read(cx);
                field.focus_handle(cx).is_focused(window) && field.value().is_empty()
            });
            let place = |place: i64| usize::try_from(place).unwrap_or(0);
            let among = Among {
                at: place(question.position_index),
                count: place(question.position_count),
                was_asked: question.answered_before == Some(true),
                request: ask.id.clone(),
                goes: goes(question),
            };
            let now = cx.background_executor().now();
            let is_typing = (store.read(cx).requests_just_came).borrow().is_typing(now);
            let takes_keys = is_in_box && !is_typing;
            let form = cx.new(|cx| {
                AskForm::new(request, store, agent, takes_keys, window, cx)
                    .stands_there(project, among)
            });
            self.forms.insert(name.clone(), form);
        }
        let form = self.forms.get(name)?.clone();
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
        came: &Asked,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_answered = self.answered.contains(name);
        let ask = &came.ask;
        let tool = &ask.tool;
        let agent = self.store.read(cx).known_there(id);
        let who = agent.map(|chat| command_text::line(&chat.agent_name, 60));
        let logo = agent.map(|chat| crate::brand::agent_logo(chat.agent.as_str(), px(17.), p));
        let rows = buttons(ask).into_iter().enumerate().map(|(at, option)| {
            let words = command_text::words_on_a_line(&option.name, BUTTON_CHARACTERS);
            let id = format!("there-{}-{}", name.0, option.id);
            let row = sheet::answer(id, at + 1, words.clone(), !is_answered, p);
            #[cfg(all(test, feature = "test-support"))]
            let row = row.debug_selector(move || format!("answer {words}"));
            let (chat, request, name) = (chat.clone(), ask.id.clone(), name.clone());
            let option = option.id.clone();
            row.on_click(cx.listener(move |this, e, _, cx| {
                if is_answered || crate::just_came::ignores(&this.store, &name, e, cx) {
                    return;
                }
                this.answer(&chat, &request, &option, name.clone(), cx);
            }))
        });
        let rows = sheet::answers(rows.collect(), false);
        let mut body: Vec<AnyElement> = (came.parts.iter())
            .enumerate()
            .map(|(at, part)| {
                div()
                    .id(("asked", at))
                    .reads(crate::reader::long(part))
                    .min_w_0()
                    .max_w_full()
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(p.muted)
                    .font_family(p.mono.clone())
                    .text_size(p.mono_size)
                    .child(part.clone())
                    .into_any_element()
            })
            .collect();
        if let Some(plan) = &tool.plan {
            let view =
                crate::text::markdown(SharedString::from(format!("plan-{}", name.0)), plan.clone());
            let said = crate::reader::words(
                "plan there, said",
                None,
                plan,
                std::sync::Arc::new(|url, _, cx| crate::file_links::open_outside(url, cx)),
            );
            let plan = div().relative().children(said);
            let plan = plan.child(crate::items::code_blocks(view, p));
            body.insert(0, plan.into_any_element());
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
            body.push(crate::reader::text(words).text_sm().into_any_element());
        }
        v_flex()
            .relative()
            .child(crate::just_came::guard(&self.store, name, cx))
            .p(px(18.))
            .gap(px(12.))
            .when(is_answered, |d| d.opacity(0.6))
            .child(ink::sheet(p.red, p))
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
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
                            .id("asks")
                            .heads(headline(tool), 2)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(headline(tool)),
                    )
                    .children(body),
            )
            .child(rows)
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
        assert_eq!(names(&ask(json!({}))), ["Allow", "Always", "Deny"]);
        assert_eq!(names(&ask(json!({ "isCut": true }))), ["Deny"]);
        // Many a yes doesn't push the no out, and none is there whose name isn't whole.
        let mut many = ask(json!({}));
        let option = |name: String| AskOption {
            name,
            ..many.options[0].clone()
        };
        let more: Vec<_> = (0..9).map(|n| option(format!("Yes {n}"))).collect();
        let long = option("x".repeat(BUTTON_CHARACTERS + 1));
        many.options.splice(0..0, more.into_iter().chain([long]));
        let shown = names(&many);
        assert_eq!((shown.len(), &*shown[0], &*shown[5]), (6, "Yes 0", "Deny"));
        many.options.drain(..9);
        assert_eq!(names(&many), ["Allow", "Always", "Deny"]);
    }

    #[test]
    fn the_same_request_in_other_words_is_another_one() {
        let chat = ThreadId::there("mini", "c");
        let came = |ask: &Ask| {
            let ask = Some(serde_json::to_value(ask).unwrap());
            let state = MachineChatState {
                ask,
                ..Default::default()
            };
            read(&chat, &state).unwrap()
        };
        let one = ask(json!({ "kind": "execute", "title": "ls" }));
        let mut later = one.clone();
        later.tool.output = Some("What it said meanwhile.".into());
        assert_eq!(came(&one).name, came(&later).name);
        later.tool.title = "rm -r /".into();
        assert_ne!(came(&one).name, came(&later).name);
        let mut long = one.clone();
        long.tool.detail = Some("x".repeat(MOST_SHOWN + 1));
        assert_eq!(buttons(&came(&long).ask).len(), 1);
    }

    #[test]
    fn an_input_that_is_only_the_command_isnt_shown_twice() {
        let of = |input| {
            let tool = json!({ "kind": "execute", "title": "ls", "input": input });
            parts(&ask(tool).tool)
        };
        assert_eq!(of(r#"{"command":"ls"}"#), ["ls"]);
        // A name with more lines than the command isn't only the command.
        let two = json!({ "kind": "execute", "title": "ls \u{23CE} rm -r /", "detail": "ls" });
        assert_eq!(parts(&ask(two).tool).len(), 2);
        let same = json!({ "kind": "execute", "title": "ls \u{23CE} cd a\u{2026}", "detail": "ls\ncd ab" });
        assert_eq!(parts(&ask(same).tool), ["ls\ncd ab"]);
        assert_eq!(of(r#"{"command":"ls -a"}"#).len(), 2);
        assert_eq!(of(r#"{"command":"ls","cwd":"/"}"#).len(), 2);
        assert_eq!(of(r#"{"command":"rm","command":"ls"}"#).len(), 2);
        // Nor does it take anything else with it.
        let input = r#"{"command":"ls"}"#;
        let tool = json!({ "title": input, "detail": "ls", "input": input, "paths": ["/etc"] });
        assert_eq!(parts(&ask(tool).tool), [input, "ls", "/etc"]);
    }

    #[test]
    fn what_comes_with_a_plan_is_shown_too() {
        let plan = ask(
            json!({ "kind": "switch_mode", "title": "Plan", "plan": "# Do it", "paths": ["a.txt"] }),
        );
        assert_eq!(parts(&plan.tool), ["a.txt"]);
        let more =
            ask(json!({ "kind": "execute", "title": "Plan", "plan": "# Do it", "input": "rm" }));
        assert_eq!(parts(&more.tool), ["Plan", "rm"]);
        // As a Mac sends it: the plan and what goes with it in one.
        let came = |detail: &str| {
            let tool = json!({ "kind": "switch_mode", "title": "Plan", "plan": "# Do it", "detail": detail });
            let state = MachineChatState {
                ask: Some(serde_json::to_value(ask(tool)).unwrap()),
                ..Default::default()
            };
            read(&ThreadId::there("mini", "c"), &state).unwrap()
        };
        assert!(came(r##"{"plan":"# Do it"}"##).parts.is_empty());
        let with = came(r##"{"allowedPrompts":["run tests"],"plan":"# Do it"}"##);
        assert_eq!(with.parts, [r#"{"allowedPrompts":["run tests"]}"#]);
        let other = came(r##"{"allowedPrompts":["push"],"plan":"# Do it"}"##);
        assert_ne!(with.name, other.name);
        let cut = came(r##"{"allowedPrompts":["run te"##);
        assert_eq!(cut.ask.tool.is_cut, Some(true));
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
