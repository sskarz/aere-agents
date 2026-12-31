// Changed for Aere Agents: new here.
//! A chat on another machine: what was said in it, drawn as every chat here is, and the box under it. What is sent goes there.

use super::super::*;
use super::page::{Chat, ThereView};
use super::said;
use super::*;
use crate::buttons;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use loft_protocol::{HarnessId, Item, MachineAgent};

/// What that machine takes of one message.
const MOST_CHARACTERS: usize = 100_000;
/// Of a message that waits.
const WAITING_CHARACTERS: usize = 200;

/// The artifact stays where it was made.
pub(crate) fn artifact_there(
    store: &Entity<AppStore>,
    item: &Item,
    words: String,
    p: &Palette,
) -> AnyElement {
    let (store, chat) = (store.clone(), item.thread_id.clone());
    h_flex()
        .id(SharedString::from(format!("artifact-there-{}", item.id)))
        .gap_1p5()
        .items_center()
        .text_sm()
        .text_color(p.muted_foreground)
        .cursor_pointer()
        .hover(|d| d.text_color(p.foreground))
        .says(words.clone())
        .child(Icon::new(IconName::FileText).small().flex_none())
        .child(div().min_w_0().truncate().child(words))
        .claims_press()
        .on_click(move |_, _, cx| {
            store.update(cx, |s, cx| {
                let name = s.machine_of(&chat).unwrap_or("the other machine");
                let words = format!("That is on {name}. Open it there.");
                s.fail(words, cx);
            });
        })
        .into_any_element()
}

/// What is known of the machine and the chat in this frame.
struct Now {
    machine: String,
    is_on: bool,
    /// While it is away: in the box, and in the place of a chat that was never seen.
    away: (String, String),
    agents: Vec<MachineAgent>,
    agent_name: String,
    is_gone: bool,
    closed: Option<String>,
    status: String,
    waiting: Vec<String>,
    is_running: bool,
    thread: Option<Entity<ThreadState>>,
}

impl ThereView {
    fn now(&self, chat: &Chat, cx: &App) -> Option<Now> {
        let store = self.store.read(cx);
        let there = &store.other_machines;
        let machine = there.get(&chat.machine)?;
        let id = chat.there();
        let state = id.as_ref().and_then(|id| there.state(id));
        let thread = id.as_ref().and_then(|id| there.thread(id)).cloned();
        let row = id.as_ref().and_then(|id| store.known_there(id));
        let agents = machine.agents.clone().unwrap_or_default();
        let said = (state.map(|s| s.agent_name.clone())).filter(|name| !name.is_empty());
        let agent_name = said.unwrap_or_else(|| match chat.is_coordinator() {
            true => "the project\u{2019}s coordinator".into(),
            false => {
                let picked = self
                    .agent_of(chat, &agents, cx)
                    .map(|agent| agent.name.clone());
                (picked.filter(|_| chat.is_new))
                    .or_else(|| row.map(|row| row.agent_name.clone()))
                    .unwrap_or_else(|| "the agent".into())
            }
        });
        let is_gone = state.is_some_and(|state| state.is_gone);
        let model = thread.as_ref().and_then(|t| t.read(cx).model.as_ref());
        Some(Now {
            machine: machine.name.clone(),
            is_on: machine.is_on(),
            away: said::while_away(machine),
            agent_name,
            agents,
            is_gone,
            closed: match is_gone {
                true => Some(format!(
                    "This chat isn\u{2019}t on {} any more.",
                    machine.name
                )),
                false => state.and_then(|state| state.closed.clone()),
            },
            status: state.map(|state| state.status.clone()).unwrap_or_default(),
            waiting: state.map(|state| state.waiting.clone()).unwrap_or_default(),
            is_running: model.is_some_and(|model| model.running_turn().is_some()),
            thread,
        })
    }

    /// The agent a new chat begins with: the picked one, the one used last, or the first.
    fn agent_of<'a>(
        &self,
        chat: &Chat,
        agents: &'a [MachineAgent],
        cx: &App,
    ) -> Option<&'a MachineAgent> {
        let picked = self.new.get(&chat.key()).and_then(|new| new.agent.as_ref());
        let found = |id: &HarnessId| agents.iter().find(|agent| agent.kind == *id);
        picked
            .and_then(found)
            .or_else(|| found(&self.store.read(cx).default_harness))
            .or(agents.first())
    }

    pub(super) fn chat(
        &mut self,
        chat: &Chat,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(now) = self.now(chat, cx) else {
            return div().flex_1().into_any_element();
        };
        let field = self.box_of(chat, window, cx);
        let placeholder = match (now.is_on, &now.closed) {
            (false, _) => now.away.0.clone(),
            (true, Some(closed)) => closed.clone(),
            (true, None) => format!("Write to {} on {}", now.agent_name, now.machine),
        };
        if let Some(writing) = self.boxes.get_mut(&chat.key())
            && writing.placeholder != placeholder
        {
            writing.placeholder.clone_from(&placeholder);
            field.update(cx, |field, cx| {
                field.set_placeholder(placeholder, window, cx)
            });
        }
        let sending: Vec<_> = (self.boxes.get(&chat.key()).into_iter())
            .flat_map(|writing| writing.sending.iter().map(|(_, text)| text.clone()))
            .collect();

        let side_pad = if chat.is_thread || self.width <= 560. {
            20.
        } else {
            24.
        };
        let is_empty = (now.thread.as_ref())
            .and_then(|t| t.read(cx).model.as_ref())
            .is_none_or(|model| model.items.is_empty());
        let following = now.thread.as_ref().is_none_or(|t| {
            let scroller = t.read(cx).scroller.clone();
            scroller.read(cx).is_following_tail()
        });
        let is_roomy = !chat.is_thread && self.width >= 620.;
        if let Some(thread) = &now.thread {
            let zoom = crate::chat_zoom::of(cx);
            thread.update(cx, |t, cx| t.drawn_at(zoom, cx));
        }
        let said = match (&now.thread, is_empty) {
            (Some(thread), false) => self.timeline(thread, following, is_roomy, p, cx),
            _ => {
                let words = sending.is_empty().then(|| Self::nothing_yet(chat, &now));
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .px(px(40.))
                    .items_center()
                    .justify_center()
                    .text_center()
                    .text_size(side_rows::words(13.))
                    .text_color(p.muted_foreground)
                    .children(words)
                    .into_any_element()
            }
        };
        let ask = match now.is_on {
            true => self.ask_card(chat, p, window, cx),
            false => {
                self.hide_card(chat, window, cx);
                None
            }
        };
        let has_ask = ask.is_some();
        let waiting = now.waiting.iter().map(|text| ("Waits", text));
        let waiting = waiting.chain(sending.iter().map(|text| ("Sending", text)));
        let lines: Vec<_> = waiting
            .map(|(what, text)| {
                let text = crate::command_text::words_on_a_line(text, WAITING_CHARACTERS);
                div()
                    .truncate()
                    .child(format!("{what}: {text}"))
                    .into_any_element()
            })
            .collect();
        let is_queued = now.is_on && now.status == "waiting" && !has_ask;
        let cue = (!chat.is_thread).then(|| self.look_over(chat, &now, has_ask, cx));
        let text_box = self.text_box(chat, &now, &field, p, cx);
        v_flex()
            .relative()
            .size_full()
            .min_h_0()
            .child(said)
            .child(
                div()
                    .flex_none()
                    .px(px(side_pad))
                    .pb(px(if chat.is_thread { 16. } else { 20. }))
                    .pt_1()
                    .flex()
                    .justify_center()
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .max_w(
                                crate::chat_zoom::palette(p, cx).content_width - px(2. * side_pad),
                            )
                            .gap_1()
                            .children(cue.as_ref().map(|_| self.cue.read(cx).edge()))
                            .children(ask)
                            .when(is_queued, |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .text_sm()
                                        .text_color(p.muted_foreground)
                                        .child("waiting for a free slot"),
                                )
                            })
                            .when(!lines.is_empty(), |d| {
                                d.child(
                                    v_flex()
                                        .id("there-waiting")
                                        .px_2()
                                        .max_h(px(120.))
                                        .overflow_y_scroll()
                                        .text_size(side_rows::words(12.))
                                        .text_color(p.muted_foreground)
                                        .children(lines),
                                )
                            })
                            .child(text_box),
                    ),
            )
            .children(cue.map(|news| {
                // Further up in a chat its words are where he would be.
                let is_aside = !is_empty && !following;
                self.cue
                    .update(cx, |cue, cx| cue.tell(&news, is_roomy, is_aside, p, cx));
                self.cue.clone()
            }))
            .into_any_element()
    }

    /// In the place of a chat that has nothing to show.
    fn nothing_yet(chat: &Chat, now: &Now) -> String {
        let name = &now.machine;
        if let Some(closed) = now.closed.as_ref().filter(|_| now.is_gone) {
            return closed.clone();
        }
        if !now.is_on {
            return now.away.1.clone();
        }
        if chat.is_new {
            return format!("Write the first message. The chat starts on {name} and works there.");
        }
        let is_there = (now.thread.is_some()) && !now.status.is_empty();
        if chat.id.is_none() || is_there && chat.is_coordinator() {
            return format!(
                "Write the first message. This project\u{2019}s coordinator starts on {name} and works there."
            );
        }
        if is_there {
            return String::new();
        }
        "Loading\u{2026}".into()
    }

    fn timeline(
        &self,
        thread: &Entity<ThreadState>,
        following: bool,
        is_roomy: bool,
        p: &Palette,
        cx: &App,
    ) -> AnyElement {
        let scroller = thread.read(cx).scroller.clone();
        let paper = p.page;
        let palette = crate::chat_zoom::palette(p, cx);
        let (thread, store) = (thread.clone(), self.store.clone());
        let id = SharedString::from(format!("timeline-{}", thread.entity_id()));
        let rows = MessageScroller::new(id, scroller, move |ix, window, cx| {
            render_row(&thread, &store, &palette, ix, window, cx)
        })
        .scrollbar(!following)
        .with_bottom_fade(paper)
        .with_row_style(
            gpui_kit::StyleRefinement::default()
                .pb(px(0.))
                .pl(px(0.))
                .pr(px(0.)),
        )
        // Under the last line: Cue's place.
        .with_list_style(gpui_kit::StyleRefinement::default().pb(px(match is_roomy {
            true => crate::cue::ROOM,
            false => 8.,
        })))
        .flex_1();
        crate::chat_zoom::drawn(rows, cx).into_any_element()
    }

    /// What Cue hears of the chat he looks over.
    fn look_over(&self, chat: &Chat, now: &Now, has_ask: bool, cx: &App) -> aere_cue::News {
        let typed = (self.boxes.get(&chat.key()))
            .map_or(0, |writing| writing.field.read(cx).value().chars().count());
        let model = now.thread.as_ref().and_then(|t| t.read(cx).model.as_ref());
        let news = match model {
            Some(model) => {
                let is_new = model.items.is_empty();
                crate::cue::news(model, is_new, now.is_on, typed, now_ms())
            }
            None => aere_cue::News {
                chat: chat.key(),
                is_new: chat.is_new,
                job: match now.is_on {
                    true => aere_cue::Job::Rest,
                    false => aere_cue::Job::Away,
                },
                ended: None,
                below: false,
                answer: None,
                typed,
            },
        };
        aere_cue::News {
            job: match has_ask {
                true => aere_cue::Job::Ask,
                false => news.job,
            },
            below: has_ask,
            ..news
        }
    }

    fn text_box(
        &self,
        chat: &Chat,
        now: &Now,
        field: &Entity<TextareaState>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let may_send = now.is_on && now.closed.is_none();
        let is_empty = field.read(cx).value().trim().is_empty();
        let stop = (now.is_running && now.is_on).then(|| {
            let chat = chat.clone();
            let stops = cx.listener(move |this, _, _, cx| this.stop(&chat, cx));
            let stop = buttons::stop("stop", 34., "Stop", p, stops);
            #[cfg(all(test, feature = "test-support"))]
            let stop = stop.debug_selector(|| "stop there".into());
            stop
        });
        // While it works, what is written goes to it too.
        let send = (stop.is_none() || !is_empty).then(|| {
            let chat = chat.clone();
            let send = round_button(
                "send",
                Icon::new(IconName::ArrowUp).size(px(17.)),
                p,
                cx.listener(move |this, _, window, cx| this.send(&chat, window, cx)),
            );
            #[cfg(all(test, feature = "test-support"))]
            let send = send.debug_selector(|| "send there".into());
            send.when(!may_send, |d| d.opacity(0.35).cursor_default())
        });
        let agent = chat
            .is_new
            .then(|| self.agent_of(chat, &now.agents, cx))
            .flatten()
            .map(|agent| self.agent_button(chat, agent, &now.agents, p, cx));
        v_flex()
            .id("composer-card")
            .relative()
            .p(px(10.))
            .gap_2()
            .child(ink::sheet(p.foreground, p))
            .child(
                div()
                    .pt_1()
                    .capture_action({
                        let field = field.clone();
                        cx.listener(
                            move |_, enter: &gpui_kit::component::input::Enter, window, cx| {
                                if enter.shift {
                                    cx.stop_propagation();
                                    field.update(cx, |c, cx| {
                                        crate::workspace::message_box::new_line_in(c, window, cx)
                                    });
                                }
                            },
                        )
                    })
                    .child(
                        Textarea::new(field)
                            .appearance(false)
                            .disabled(now.closed.is_some())
                            .text_size(rems(crate::chat_zoom::of(cx)))
                            .line_height(rems(1.25 * crate::chat_zoom::of(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .children(agent)
                    .child(div().flex_1())
                    .children(stop)
                    .children(send),
            )
            .into_any_element()
    }

    fn agent_button(
        &self,
        chat: &Chat,
        picked: &MachineAgent,
        agents: &[MachineAgent],
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (page, key, agents) = (cx.weak_entity(), chat.key(), agents.to_vec());
        let is_it = picked.kind.clone();
        let name = crate::command_text::line(&picked.name, 60);
        buttons::bare("there-agent")
            .low()
            .accessibility_label(format!("Agent: {name}"))
            .child(crate::brand::agent_logo(picked.kind.as_str(), px(16.), p))
            .child(name)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for agent in &agents {
                    let (page, key, id) = (page.clone(), key.clone(), agent.kind.clone());
                    let name = crate::command_text::line(&agent.name, 60);
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .checked(agent.kind == is_it)
                            .on_click(move |_, _, cx| {
                                let (key, id) = (key.clone(), id.clone());
                                _ = page.update(cx, |page, cx| {
                                    page.new.entry(key).or_default().agent = Some(id);
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn stop(&mut self, chat: &Chat, cx: &mut Context<Self>) {
        let Some(id) = chat.id.clone() else { return };
        let id = ThreadId::there(&chat.machine, &id);
        self.store.update(cx, |s, cx| s.interrupt(id, cx));
    }

    pub(super) fn send(&mut self, chat: &Chat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(now) = self.now(chat, cx) else {
            return;
        };
        let agent = self
            .agent_of(chat, &now.agents, cx)
            .map(|agent| agent.kind.clone());
        let folder =
            (self.new.get(&chat.key())).and_then(|new| Some(new.folder.as_ref()?.path.clone()));
        let Some(writing) = self.boxes.get_mut(&chat.key()) else {
            return;
        };
        let text = writing.field.read(cx).value().trim().to_owned();
        if text.is_empty() || !now.is_on || now.closed.is_some() {
            return;
        }
        // The chat has to be there before its second message.
        let is_too_soon = chat.is_new && !writing.sending.is_empty();
        let problem = match text.chars().count() {
            _ if is_too_soon => Some("The chat is just starting. Send this in a moment."),
            n if n > MOST_CHARACTERS => {
                Some("That message is too long to send to another machine.")
            }
            _ => None,
        };
        if let Some(problem) = problem {
            return (self.store).update(cx, |s, cx| s.fail(problem.to_owned(), cx));
        }
        self.sent += 1;
        let number = self.sent;
        writing.sending.push((number, text.clone()));
        (writing.field).update(cx, |field, cx| field.set_value("", window, cx));
        if !chat.is_thread {
            self.cue.update(cx, |cue, cx| cue.sent(cx));
        }
        if let Some(thread) = &now.thread {
            let scroller = thread.read(cx).scroller.clone();
            scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
        }
        let act = match (&chat.id, chat.is_new) {
            (Some(id), true) => MachineAct::NewChat {
                chat: id.clone(),
                folder,
                agent,
                text: text.clone(),
            },
            _ => MachineAct::Send {
                project: chat.project.clone(),
                chat: chat.id.clone(),
                text: text.clone(),
            },
        };
        let (page, handle, chat) = (cx.weak_entity(), window.window_handle(), chat.clone());
        self.store.update(cx, |s, cx| {
            let machine = chat.machine.clone();
            s.act_there(&machine, act, cx, move |s, result, cx| {
                match &result {
                    Err(why) => s.fail(why.clone(), cx),
                    Ok(_) if chat.is_new => {
                        if let Some(id) = chat.there() {
                            s.began_there(&id, cx);
                        }
                    }
                    Ok(_) => {}
                }
                let is_there = result.is_ok();
                cx.defer(move |cx| {
                    _ = handle.update(cx, |_, window, cx| {
                        _ = page.update(cx, |page, cx| {
                            page.was_sent(&chat, number, &text, is_there, window, cx);
                        });
                    });
                });
            });
        });
        cx.notify();
    }

    /// What wasn't taken goes back into the box it came from, before what was typed since.
    fn was_sent(
        &mut self,
        chat: &Chat,
        number: u64,
        text: &str,
        is_there: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (Its box may be known by another key by now.)
        let sent = |writing: &super::page::Writing| {
            writing.sending.iter().any(|(sent, _)| *sent == number)
        };
        let writing = match self.boxes.values_mut().find(|writing| sent(writing)) {
            Some(writing) => writing,
            None if is_there => return,
            None => {
                self.box_of(chat, window, cx);
                match self.boxes.get_mut(&chat.key()) {
                    Some(writing) => writing,
                    None => return,
                }
            }
        };
        writing.sending.retain(|(sent, _)| *sent != number);
        if !is_there {
            let now = writing.field.read(cx).value();
            let both = match now.is_empty() {
                true => text.to_owned(),
                false => format!("{text}\n{now}"),
            };
            (writing.field).update(cx, |field, cx| field.set_value(both, window, cx));
        }
        cx.notify();
    }
}
