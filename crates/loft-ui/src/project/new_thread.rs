// Changed for Aere Agents: new here.
//! "New thread" on a project's page: a card under the panel's tabs asks what it should do and with which agent. The thread starts beside what the
//! person is doing; one that didn't start gives its words back.

use crate::buttons::{self, Fits as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use loft_protocol::{ErrorBody, HarnessId, ProjectId, Request, Response, Thread};

pub(crate) const HEIGHT: f32 = 136.;
const PADDING: f32 = 14.;
const LINES: usize = 4;
const PLACEHOLDER: &str = "What should this thread do?";

pub(crate) enum CardEvent {
    /// It is gone, and the keyboard was in it.
    Left,
    /// Its thread didn't start: it is there again.
    CameBack,
}

pub(crate) struct NewThreadCard {
    store: Entity<AppStore>,
    project: ProjectId,
    task: Entity<TextareaState>,
    /// The one the person picked here.
    picked: Option<HarnessId>,
    /// Made for what is typed, which it wasn't told: the next try is for the same one.
    made: Option<Thread>,
    is_open: bool,
    _watch: Subscription,
}

impl EventEmitter<CardEvent> for NewThreadCard {}

/// The agents there are: what each is called.
type Agents = Vec<(HarnessId, String)>;

/// Which agent starts in `project`: the one `picked`, the one its threads have, its coordinator's (these two as the engine has it), the one
/// used last; each only if it is there.
pub(super) fn agent(
    store: &AppStore,
    project: &ProjectId,
    picked: Option<&HarnessId>,
    agents: &Agents,
) -> Option<HarnessId> {
    let mut projects = store.workspace.projects.iter();
    let threads = projects.find(|there| there.id == *project);
    let threads = threads.and_then(|project| project.defaults.agent.as_ref());
    let coordinator = store.coordinator(project).map(|chat| &chat.harness);
    let last = store.usual_agent();
    first(agents, [picked, threads, coordinator, Some(&last)])
}

/// The first of `wanted` that is there, else whichever is.
fn first(agents: &Agents, wanted: [Option<&HarnessId>; 4]) -> Option<HarnessId> {
    let is_there = |id: &&HarnessId| agents.iter().any(|(there, _)| there == *id);
    let wanted = wanted.into_iter().flatten().find(is_there);
    wanted.or(agents.first().map(|(id, _)| id)).cloned()
}

/// A thread on its way.
struct New {
    typed: String,
    harness: HarnessId,
    window: gpui_kit::AnyWindowHandle,
}

impl NewThreadCard {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, LINES)
                .submit_on_enter(true)
                .placeholder(PLACEHOLDER)
        });
        let watch = cx.subscribe_in(&task, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.start(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        Self {
            store,
            project,
            task,
            picked: None,
            made: None,
            is_open: false,
            _watch: watch,
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_open = true;
        self.task.update(cx, |task, cx| task.focus(window, cx));
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.is_open) {
            return;
        }
        let had_keys = self.task.read(cx).focus_handle(cx).is_focused(window);
        (self.picked, self.made) = (None, None);
        self.task
            .update(cx, |task, cx| task.set_value("", window, cx));
        if had_keys {
            cx.emit(CardEvent::Left);
        }
        cx.notify();
    }

    fn agents(&self, cx: &gpui_kit::App) -> Agents {
        let all = self.store.read(cx).available_harnesses_all();
        all.into_iter()
            .map(|(id, name)| (HarnessId(id), name))
            .collect()
    }

    fn agent(&self, agents: &Agents, cx: &gpui_kit::App) -> Option<HarnessId> {
        let store = self.store.read(cx);
        agent(store, &self.project, self.picked.as_ref(), agents)
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.task.read(cx).value().trim().to_owned();
        let Some(harness) = self.agent(&self.agents(cx), cx) else {
            return;
        };
        if typed.is_empty() || !self.is_open {
            return;
        }
        let made = self.made.take().filter(|made| made.harness == harness);
        self.close(window, cx);
        let window = window.window_handle();
        let new = New {
            typed,
            harness,
            window,
        };
        if let Some(made) = made {
            return self.tell(made, new, cx);
        }
        let create = Request::CreateThread {
            project_id: self.project.clone(),
            harness: new.harness.clone(),
            title: None,
        };
        let store = self.store.clone();
        request_in(&store, create, cx, move |this, answer, cx| {
            let thread = match answer {
                Ok(Response::Thread { thread }) => thread,
                Ok(_) => return,
                Err(err) => return this.give_back(new, None, err, cx),
            };
            // The project's own agent came instead of the one the card said.
            if thread.harness == new.harness {
                return this.tell(thread, new, cx);
            }
            let other = Request::SetThreadHarness {
                thread_id: thread.id.clone(),
                harness: new.harness.clone(),
                model: None,
                effort: None,
            };
            let store = this.store.clone();
            request_in(&store, other, cx, move |this, answer, cx| match answer {
                Ok(_) => {
                    let harness = new.harness.clone();
                    this.tell(Thread { harness, ..thread }, new, cx);
                }
                Err(err) => this.give_back(new, Some(thread), err, cx),
            });
        });
    }

    /// The thread is there: it hears what to do.
    fn tell(&mut self, thread: Thread, new: New, cx: &mut Context<Self>) {
        let send = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: new.typed.clone(),
            attachments: Vec::new(),
        };
        let store = self.store.clone();
        request_in(&store, send, cx, move |this, answer, cx| match answer {
            Ok(_) => this.say(started(&thread), false, cx),
            Err(err) => this.give_back(new, Some(thread), err, cx),
        });
    }

    fn say(&self, message: String, error: bool, cx: &mut Context<Self>) {
        self.store.update(cx, |_, cx| {
            cx.emit(StoreEvent::Notify { message, error });
        });
    }

    /// It didn't start: the card has its words again, unless the person writes another in it by now. The keyboard stays where it is.
    fn give_back(
        &mut self,
        new: New,
        made: Option<Thread>,
        err: ErrorBody,
        cx: &mut Context<Self>,
    ) {
        let New {
            typed,
            harness,
            window,
        } = new;
        self.say(err.message, true, cx);
        if self.is_open && !self.task.read(cx).value().trim().is_empty() {
            return;
        }
        self.is_open = true;
        // (The agent it has: made anew, it would be another.)
        let harness = made.as_ref().map_or(harness, |made| made.harness.clone());
        (self.picked, self.made) = (Some(harness), made);
        cx.emit(CardEvent::CameBack);
        let task = self.task.clone();
        // (An answer comes without a window.)
        cx.defer(move |cx| {
            _ = window.update(cx, |_, window, cx| {
                task.update(cx, |task, cx| task.set_value(typed, window, cx));
            });
        });
        cx.notify();
    }
}

fn started(thread: &Thread) -> String {
    let name = crate::workspace::harness_name(&thread.harness);
    match thread.number() {
        Some(number) => format!("Started t{number} with {name}."),
        None => format!("Started a thread with {name}."),
    }
}

impl Render for NewThreadCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let agents = self.agents(cx);
        let agent = self.agent(&agents, cx);
        let is_blank = self.task.read(cx).value().trim().is_empty();
        let name = agents.iter().find(|(id, _)| Some(id) == agent.as_ref());
        let name = name.map_or("No agent set up".to_owned(), |(_, name)| name.clone());
        let view = cx.weak_entity();
        let chosen = agent.clone();
        let chip = buttons::bare("new-thread-agent").low();
        let chip = chip.accessibility_label(format!("Agent: {name}"));
        #[cfg(all(test, feature = "test-support"))]
        let chip = chip.debug_selector(|| "new thread agent".into());
        let chip = chip
            .h(px(28.))
            .px(px(8.))
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.foreground)
                    .children(
                        agent
                            .as_ref()
                            .map(|id| crate::brand::agent_logo(id.as_str(), px(14.), &p)),
                    )
                    .child(div().min_w_0().truncate().child(name))
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(12.))
                            .text_color(p.muted_foreground),
                    ),
            )
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &agents {
                    let (view, id) = (view.clone(), id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(chosen.as_ref() == Some(&id))
                            .on_click(move |_, window, cx| {
                                _ = view.update(cx, |view, cx| {
                                    view.picked = Some(id.clone());
                                    view.task.update(cx, |task, cx| task.focus(window, cx));
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });
        let start = buttons::main("start-thread").on_row();
        #[cfg(all(test, feature = "test-support"))]
        let start = start.debug_selector(|| "start thread".into());
        let start = start
            .label("Start")
            .h(px(28.))
            .disabled(is_blank || agent.is_none())
            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)));
        let card = div().id("new-thread-card");
        #[cfg(all(test, feature = "test-support"))]
        let card = card.debug_selector(|| "new thread card".into());
        card.key_context(super::KEY_CONTEXT)
            .holds("New thread")
            // A press on it ends here: the list lies under it.
            .occlude()
            .claims_press()
            .on_click(|_, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close(window, cx);
            }))
            .relative()
            .w_full()
            .h(px(HEIGHT))
            .child(crate::ink::sheet(p.foreground, &p))
            .child(
                div()
                    .relative()
                    .size_full()
                    .px(px(PADDING))
                    .pt(px(12.))
                    .pb(px(12.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .h(px(20.))
                            .text_size(px(12.))
                            .line_height(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.muted_foreground)
                            .child("New thread"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            // (The field has its own margins.)
                            .mx(px(-4.))
                            .overflow_hidden()
                            .capture_action(cx.listener(
                                |this, enter: &gpui_kit::component::input::Enter, window, cx| {
                                    if enter.shift {
                                        cx.stop_propagation();
                                        this.task.update(cx, |c, cx| {
                                            crate::workspace::message_box::new_line_in(
                                                c, window, cx,
                                            )
                                        });
                                    }
                                },
                            ))
                            .child(
                                Textarea::new(&self.task)
                                    .appearance(false)
                                    .text_size(px(13.)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(28.))
                            .ml(px(-2.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(chip)
                            .child(start),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::first;
    use loft_protocol::HarnessId;

    #[test]
    fn a_new_thread_has_an_agent_that_is_there() {
        let id = |id: &str| HarnessId(id.into());
        let (claude, codex, gone) = (id("claude"), id("codex"), id("gone"));
        let there = vec![(claude.clone(), "A".into()), (codex.clone(), "B".into())];
        let agent = |wanted| first(&there, wanted);
        assert_eq!(
            agent([Some(&codex), Some(&claude), None, None]),
            Some(codex.clone())
        );
        // The project's threads have it, and it isn't set up any more: the one used last.
        assert_eq!(
            agent([None, Some(&gone), Some(&codex), Some(&claude)]),
            Some(codex.clone())
        );
        assert_eq!(agent([None, None, None, Some(&gone)]), Some(claude));
        assert_eq!(first(&vec![], [None, None, None, Some(&gone)]), None);
    }
}
