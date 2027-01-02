// Changed for Aere Agents: new here.
//! One plugin, before it is added and after: what its maker says, and what the engine found in its files (they are fetched when the card
//! opens, and nothing in them has run): what it brings, what each agent has of it, where its tools are, what runs by itself, and the keys it
//! needs. "Add to Project" puts it in this project only.
//!
//! All of it is a stranger's words: shown as text. A key goes to the engine, and never comes back.

use super::{plugin_pictures, plugins, when_done};
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AnyWindowHandle, App, AppContext as _, Context,
    Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::project_kit::{called, on_a_line};
use loft_protocol::{
    ContextChange, ErrorBody, ErrorCode, PluginAsk, PluginAt, PluginLook, ProjectContext,
    ProjectId, Request, Response, SecretString, ToolKey,
};
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

const WIDTH: f32 = 540.;
/// What stands before the words of a line.
const COLUMN: f32 = 128.;
const COMES_IN: Duration = Duration::from_millis(180);
/// So long "Add to Project" takes no yes: it can come where a press was meant for what was there before.
const NO_YES_YET: Duration = Duration::from_millis(700);

/// What is known of it before the engine said more.
#[derive(Clone, Default)]
pub(crate) struct First {
    pub name: String,
    pub description: String,
    pub logo: Option<String>,
    /// The project has it.
    pub is_added: bool,
    /// There is another version of it than that.
    pub has_update: bool,
}

/// Shows again what the card took the place of, when the plugin isn't added.
pub(crate) type Behind = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq)]
enum State {
    Loading,
    /// It can't be fetched, or has nothing agents can use.
    Failed(String),
    Ready,
    Saving,
}

/// What the button at the right does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    Add,
    Update,
    /// It is in the project as it is: only its keys can be changed.
    Added,
}

impl Purpose {
    fn of(look: &PluginLook) -> Self {
        match (&look.id, &look.plugin) {
            (Some(_), Some(_)) => Self::Update,
            (Some(_), None) => Self::Add,
            (None, _) => Self::Added,
        }
    }

    fn button(self) -> &'static str {
        match self {
            Self::Add => "Add to Project",
            Self::Update => "Update",
            Self::Added => "Save",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Add => "Added",
            Self::Update => "Updated",
            Self::Added => "Saved your changes to",
        }
    }
}

struct KeyLine {
    ask: PluginAsk,
    field: Entity<InputState>,
    _sub: Subscription,
}

pub(crate) struct PluginCard {
    store: Entity<AppStore>,
    project: ProjectId,
    at: PluginAt,
    first: First,
    /// The engine's number for what it fetched for this card.
    number: String,
    state: State,
    /// How often it was asked for: only the last answer counts.
    asked: u32,
    /// Its fields are made there.
    window: AnyWindowHandle,
    /// It can be read since then.
    since: Instant,
    look: Option<PluginLook>,
    keys: Vec<KeyLine>,
    /// What is wrong, while it can still be changed.
    problem: Option<String>,
    shows_runs: bool,
    /// It has a marketplace behind it to go back to.
    has_behind: bool,
    is_open: bool,
    is_added: bool,
    _pictures: Subscription,
}

impl PluginCard {
    fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        at: PluginAt,
        first: First,
        has_behind: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pictures = plugin_pictures::of(&store, cx);
        cx.on_release(|this, cx| this.gone(cx)).detach();
        Self {
            _pictures: cx.observe(&pictures, |_, _, cx| cx.notify()),
            store,
            project,
            at,
            first,
            number: uuid::Uuid::new_v4().to_string(),
            state: State::Loading,
            asked: 0,
            window: window.window_handle(),
            since: cx.background_executor().now(),
            look: None,
            keys: Vec::new(),
            problem: None,
            shows_runs: false,
            has_behind,
            is_open: true,
            is_added: false,
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.state = State::Loading;
        self.asked += 1;
        self.problem = None;
        cx.notify();
        let request = Request::LookAtPlugin {
            project_id: self.project.clone(),
            look: self.number.clone(),
            at: self.at.clone(),
        };
        let (window, asked) = (self.window, self.asked);
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            if this.asked != asked {
                return;
            }
            let this = cx.entity().downgrade();
            // (Its fields are made in the window.)
            cx.defer(move |cx| {
                _ = window.update(cx, |_, window, cx| {
                    _ = this.update(cx, |this, cx| this.came(answer, window, cx));
                });
            });
        });
    }

    fn came(
        &mut self,
        answer: Result<Response, ErrorBody>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let look = match answer {
            Ok(Response::PluginLook { look }) => *look,
            Ok(_) => return,
            // (The person looks at more of them than the engine keeps, in other windows.)
            Err(err) if err.code == ErrorCode::Stopped => {
                self.state = State::Failed("It was stopped.".into());
                return;
            }
            Err(err) => {
                self.state = State::Failed(on_a_line(&err.message));
                return;
            }
        };
        self.state = State::Ready;
        self.since = cx.background_executor().now();
        let no_update = look.no_update.as_deref().map(on_a_line);
        self.problem = no_update.map(|why| format!("The new version: {why}"));
        self.asks(&look.asks, window, cx);
        self.look = Some(look);
        let mut missing = self.keys.iter().filter(|key| !key.ask.has_one);
        if let Some(first) = missing.next() {
            (first.field.clone()).update(cx, |field, cx| field.focus(window, cx));
        }
    }

    /// A field for each key. What was typed into one that is still asked for stays.
    fn asks(&mut self, asks: &[PluginAsk], window: &mut Window, cx: &mut Context<Self>) {
        let mut had = std::mem::take(&mut self.keys);
        for ask in asks {
            let is_it =
                |key: &KeyLine| key.ask.name == ask.name && key.ask.is_address == ask.is_address;
            if let Some(at) = had.iter().position(is_it) {
                let line = had.swap_remove(at);
                self.keys.push(KeyLine {
                    ask: ask.clone(),
                    ..line
                });
                continue;
            }
            let hint = match ask {
                _ if ask.has_one => "Saved. Paste a new one to change it",
                _ if ask.is_address => "Paste the address",
                _ if ask.is_told => "Paste it here",
                _ => "Paste the key",
            };
            let field = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .masked(!ask.is_address)
            });
            let sub = cx.subscribe(&field, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change if this.state == State::Ready => {
                    this.problem = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.save(cx),
                _ => {}
            });
            self.keys.push(KeyLine {
                ask: ask.clone(),
                field,
                _sub: sub,
            });
        }
    }

    fn typed(&self, cx: &App) -> Vec<ToolKey> {
        let keys = self.keys.iter().filter_map(|line| {
            let value = line.field.read(cx).value().trim().to_owned();
            (!value.is_empty()).then(|| ToolKey {
                name: line.ask.name.clone(),
                value: Some(SecretString::new(value)),
            })
        });
        keys.collect()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let stood = (cx.background_executor().now()).duration_since(self.since);
        let Some(look) = &self.look else { return };
        if self.state != State::Ready || stood < NO_YES_YET {
            return;
        }
        let (purpose, keys) = (Purpose::of(look), self.typed(cx));
        let project_id = self.project.clone();
        let request = match (&look.id, &look.plugin) {
            (Some(look), _) => Request::AddPlugin {
                project_id,
                look: look.clone(),
                keys,
            },
            (None, Some(_)) if keys.is_empty() => {
                self.closes(cx);
                return;
            }
            (None, Some(id)) => Request::ChangeProjectContext {
                project_id,
                change: ContextChange::SavePluginKeys {
                    id: id.clone(),
                    keys,
                },
            },
            (None, None) => return,
        };
        self.state = State::Saving;
        self.problem = None;
        cx.notify();
        let (card, project) = (cx.weak_entity(), self.project.clone());
        let (name, had) = (called(&look.name), look.plugin.clone());
        let number = self.number.clone();
        // (The person may close the card meanwhile: then it is said in the window how it went.)
        self.store.clone().update(cx, |store, cx| {
            store.request_result(request, cx, move |store, answer, cx| {
                let (id, context) = match answer {
                    Ok(Response::PluginAdded { plugin_id, context }) => (Some(plugin_id), context),
                    Ok(Response::ProjectContext { context }) => (had, context),
                    Ok(_) => return,
                    Err(err) => {
                        let is_there = card.update(cx, |card, cx| {
                            card.wasnt_saved(&err, cx);
                            card.is_open
                        });
                        if !is_there.unwrap_or(false) {
                            let why = on_a_line(&err.message);
                            store.fail(format!("{name} wasn’t saved. {why}"), cx);
                            // (The card left it to this.)
                            let request = Request::StopLookingAtPlugin { look: number };
                            store.request_result(request, cx, |_, _, _| {});
                        }
                        return;
                    }
                };
                _ = card.update(cx, |card, cx| card.is_saved(cx));
                let engine = cx.entity();
                cx.defer(move |cx| tries(&engine, &project, id, &context, purpose, cx));
            });
        });
    }

    fn wasnt_saved(&mut self, err: &ErrorBody, cx: &mut Context<Self>) {
        self.state = State::Ready;
        self.problem = Some(on_a_line(&err.message));
        cx.notify();
        if err.code == ErrorCode::NotFound {
            // The engine waited an hour, or was started again: it is fetched once more. What was typed stays, and the person presses again,
            // for it may be another version. (Not in here: the store is being changed.)
            let this = cx.weak_entity();
            cx.defer(move |cx| _ = this.update(cx, |this, cx| this.load(cx)));
        }
    }

    fn closes(&mut self, cx: &mut Context<Self>) {
        // (Not one that was added and goes already.)
        if self.is_open {
            self.is_open = false;
            cx.notify();
        }
    }

    fn is_saved(&mut self, cx: &mut Context<Self>) {
        (self.is_open, self.is_added) = (false, true);
        cx.notify();
    }

    /// What was fetched for it goes, too.
    fn gone(&mut self, cx: &mut App) {
        // (While it is being added its files are on their way into the project.)
        if self.state != State::Saving && !self.is_added {
            let look = self.number.clone();
            let request = Request::StopLookingAtPlugin { look };
            (self.store).update(cx, |store, cx| {
                store.request_result(request, cx, |_, _, _| {});
            });
        }
    }
}

/// The plugin is in the project: its tools are tried, and it is said.
fn tries(
    store: &Entity<AppStore>,
    project: &ProjectId,
    id: Option<String>,
    context: &ProjectContext,
    purpose: Purpose,
    cx: &mut App,
) {
    let kit = plugins::all(context);
    let its = kit.iter().find(|kit| Some(kit.id()) == id.as_deref());
    if let Some(plugins::Kit::Plugin(plugin, tools)) = its.map(|kit| &**kit) {
        let done = Some(purpose.done());
        plugins::check(store, project, plugin, tools, done, cx, |_| {});
    }
}

/// `behind`: it was opened from the marketplace, which it leads back to. (Once the plugin is added that has done what it was opened for.)
pub(crate) fn open(
    store: &Entity<AppStore>,
    project: &ProjectId,
    at: PluginAt,
    first: First,
    behind: Option<Behind>,
    window: &mut Window,
    cx: &mut App,
) {
    let has_behind = behind.is_some();
    let card = cx.new(|cx| {
        PluginCard::new(
            store.clone(),
            project.clone(),
            at,
            first,
            has_behind,
            window,
            cx,
        )
    });
    card.update(cx, |card, cx| card.load(cx));
    let then = move |card: &Entity<PluginCard>, window: &mut Window, cx: &mut App| {
        if !card.read(cx).is_added
            && let Some(behind) = &behind
        {
            behind(window, cx);
        }
    };
    let sub = when_done(&card, |card| card.is_open, then, window, cx);
    // It is heard as long as the dialog is there.
    let shown = Rc::new((card, sub));
    window.open_dialog(cx, move |dialog, window, _| {
        let left = shown.0.clone();
        dialog
            .centered()
            .w(crate::theme::dialog_width(window, WIDTH))
            .close_button(false)
            // (A press beside it would throw away the keys that were typed.)
            .overlay_closable(false)
            .child(shown.0.clone())
            // (↩ is the card's own.)
            .on_ok(|_, _, _| false)
            // (Escape does what Back does.)
            .on_cancel(move |_, _, cx| {
                left.update(cx, |card, cx| card.closes(cx));
                false
            })
            .p_0()
            .border_0()
            .shadow_none()
            .bg(gpui_kit::transparent_black())
    });
}

/// A name, and what is said about it, beside each other.
fn line(name: &str, said: String, color: Hsla) -> AnyElement {
    let whole = format!("{}: {said}", called(name));
    h_flex()
        .id(SharedString::from(whole.clone()))
        .reads(whole)
        .w_full()
        .items_start()
        .text_size(px(13.))
        .child(
            div()
                .w(px(COLUMN))
                .pr(px(8.))
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .child(called(name)),
        )
        .child(div().flex_1().min_w_0().text_color(color).child(said))
        .into_any_element()
}

fn link(id: &'static str, words: &'static str) -> Button {
    buttons::bare(id)
        .low()
        .debug_selector(move || id.into())
        .label(words)
}

impl PluginCard {
    fn status(&self) -> Option<(SharedString, bool)> {
        let words = match &self.state {
            State::Loading if self.first.has_update => "Fetching the new version…",
            State::Loading if self.first.is_added => "Opening it…",
            State::Loading => "Fetching it to see what is inside…",
            State::Saving => "Saving…",
            State::Failed(why) => return Some((why.clone().into(), true)),
            State::Ready => return self.problem.clone().map(|why| (why.into(), true)),
        };
        Some((words.into(), false))
    }

    fn head(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let look = self.look.as_ref();
        let name = look.map_or(&self.first.name, |look| &look.name);
        let logo = look.map_or(&self.first.logo, |look| &look.logo).clone();
        let name = called(name);
        let of = (&self.store.clone(), Some(&self.project.clone()));
        let picture = plugin_pictures::picture(of, &name, logo.as_deref(), 46., p, cx);
        let from = look.map(|look| on_a_line(&look.from)).unwrap_or_default();
        let page = look.and_then(|look| look.page.clone());
        let page = page.filter(|page| crate::file_links::opens_outside(page));
        h_flex()
            .gap(px(13.))
            .items_center()
            .child(picture)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        h_flex().max_w_full().child(
                            crate::ink::title(20.)
                                .relative()
                                .min_w_0()
                                .child(crate::reader::title(name).truncate())
                                .child(crate::ink::underline(p)),
                        ),
                    )
                    .child(
                        h_flex()
                            .h(px(20.))
                            .gap(px(6.))
                            .text_size(px(12.5))
                            .text_color(p.muted_foreground)
                            .child(div().flex_1().min_w_0().truncate().child(from))
                            .children(page.map(|page| {
                                link("open its page", "Open its page").on_click(move |_, _, cx| {
                                    crate::file_links::open_outside(&page, cx);
                                })
                            })),
                    ),
            )
            .when(!self.has_behind, |d| {
                let close = buttons::close("close-plugin");
                let close = close.debug_selector(|| "close plugin".into());
                d.child(close.on_click(cx.listener(|this, _, _, cx| this.closes(cx))))
            })
            .into_any_element()
    }

    fn inside(&self, look: &PluginLook, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut lines = vec![line("Brings", on_a_line(&look.brings), p.foreground)];
        let agents = look.agents.iter();
        lines.extend(agents.map(|(agent, has)| line(agent, on_a_line(has), p.muted_foreground)));
        if !look.places.is_empty() {
            lines.push(line("Its tools", on_a_line(&look.places), p.foreground));
        }
        lines.extend(look.left_out.iter().map(|(name, why)| {
            let said = format!("{}: {}", called(name), on_a_line(why));
            line("Left out", said, p.foreground)
        }));
        if !look.runs.is_empty() {
            let has_scripts = look.scripts.is_some();
            let words = match self.shows_runs {
                true => "Hide what it runs",
                false => "See what it runs",
            };
            let turns = link("what it runs", words).on_click(cx.listener(|this, _, _, cx| {
                this.shows_runs = !this.shows_runs;
                cx.notify();
            }));
            let runs = self.shows_runs.then(|| {
                // (As it is run: what can't be seen is spelled out.)
                let runs = look.runs.iter();
                let runs = runs.enumerate();
                let runs = runs.map(|(at, run)| {
                    crate::reader::line(("runs", at), crate::command_text::shown(run))
                });
                v_flex()
                    .debug_selector(|| "all it runs".into())
                    .pt(px(4.))
                    .gap(px(3.))
                    .text_color(p.muted_foreground)
                    .children(runs)
            });
            lines.push(
                v_flex()
                    .debug_selector(|| match has_scripts {
                        true => "runs by itself".into(),
                        false => "what it starts".into(),
                    })
                    .py(px(4.))
                    .gap(px(2.))
                    .text_size(px(13.))
                    .when_some(look.scripts.as_ref(), |d, scripts| {
                        d.child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::reader::text("Runs things by itself")),
                        )
                        .child(
                            crate::reader::line("scripts", on_a_line(scripts)).text_color(p.danger),
                        )
                    })
                    .child(h_flex().child(turns))
                    .children(runs)
                    .into_any_element(),
            );
        }
        lines
    }

    fn key(&self, line: &KeyLine, p: &Palette) -> AnyElement {
        let title = called(&line.ask.title);
        let help = on_a_line(&line.ask.help);
        #[cfg(all(test, feature = "test-support"))]
        let name = line.ask.name.clone();
        let field = div().child(Input::new(&line.field).disabled(self.state == State::Saving));
        #[cfg(all(test, feature = "test-support"))]
        let field = field.debug_selector(move || format!("key {name}"));
        v_flex()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(field)
            .when(!help.is_empty(), |d| {
                let help = div().text_size(px(11.5)).child(help);
                d.child(help.text_color(p.muted_foreground))
            })
            .into_any_element()
    }

    fn foot(&self, cx: &mut Context<Self>) -> AnyElement {
        let named = |name: &'static str, button: Button| {
            button.debug_selector(move || name.into()).cursor_pointer()
        };
        let purpose = self.look.as_ref().map_or(
            if self.first.is_added {
                Purpose::Added
            } else {
                Purpose::Add
            },
            Purpose::of,
        );
        let has_failed = matches!(self.state, State::Failed(_));
        let lacks_update = self
            .look
            .as_ref()
            .is_some_and(|look| look.no_update.is_some());
        let retries = has_failed || (lacks_update && self.state == State::Ready);
        let saves = purpose != Purpose::Added || !self.keys.is_empty();
        let has_behind = self.has_behind;
        h_flex()
            .pt(px(4.))
            .gap(px(8.))
            .justify_end()
            // (Without a page behind it, the card is closed at its top right.)
            .when(has_behind, |d| {
                d.child(
                    named("close plugin", buttons::soft("close-plugin"))
                        .label("Back")
                        .on_click(cx.listener(|this, _, _, cx| this.closes(cx))),
                )
            })
            .when(retries, |d| {
                d.child(
                    named("try again", buttons::soft("try-again"))
                        .label("Try Again")
                        .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                )
            })
            .when(saves, |d| {
                d.child(
                    named("save plugin", buttons::main("save-plugin"))
                        .label(purpose.button())
                        .disabled(self.state != State::Ready)
                        .on_click(cx.listener(|this, e: &gpui_kit::ClickEvent, _, cx| {
                            // (The second press of a double-click was meant for the first.)
                            if e.click_count() < 2 {
                                this.save(cx);
                            }
                        })),
                )
            })
            .into_any_element()
    }
}

impl Render for PluginCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let look = self.look.clone();
        let about = look.as_ref().map(|look| &look.description);
        let about = about.unwrap_or(&self.first.description);
        let about = crate::command_text::words(about);
        let inside = look.map(|look| {
            let lines = self.inside(&look, &p, cx);
            let keys: Vec<_> = self.keys.iter().map(|line| self.key(line, &p)).collect();
            let kept = (!keys.is_empty()).then(|| {
                let kept = match self.store.read(cx).is_elsewhere() {
                    true => "Kept on the computer it runs on, for this project only.",
                    false => "Kept on this computer, for this project only.",
                };
                let kept = div().text_size(px(11.5)).child(kept);
                kept.text_color(p.muted_foreground)
            });
            v_flex()
                .gap(px(7.))
                .children(lines)
                .when(!keys.is_empty(), |d| {
                    d.child(v_flex().pt(px(8.)).gap(px(10.)).children(keys))
                })
                .children(kept)
                .with_animation("inside", Animation::new(COMES_IN), |d, along| {
                    d.opacity(along)
                })
        });
        let most = (window.viewport_size().height - px(260.)).max(px(120.));
        let status = self.status().map(|(words, is_bad)| {
            div()
                .debug_selector(|| "plugin status".into())
                .text_size(px(12.5))
                .text_color(if is_bad { p.danger } else { p.muted_foreground })
                .child(words)
        });
        let card = v_flex()
            .relative()
            .px(px(20.))
            .pt(px(17.))
            .pb(px(18.))
            .gap(px(14.))
            .child(self.head(&p, cx))
            .child(
                v_flex()
                    .id("plugin-card-inside")
                    .max_h(most)
                    .overflow_y_scroll()
                    .gap(px(12.))
                    .when(!about.is_empty(), |d| {
                        let said = crate::reader::words(
                            "plugin-card-about-said",
                            None,
                            &about,
                            std::sync::Arc::new(|url, _, cx| {
                                crate::file_links::open_outside(url, cx)
                            }),
                        );
                        d.child(
                            div()
                                .relative()
                                .flex_none()
                                .min_w_0()
                                .text_size(px(13.))
                                .children(said)
                                .child(
                                    crate::text::rendered("plugin-card-about-md", about, &p)
                                        .selectable(true),
                                ),
                        )
                    })
                    .children(inside),
            )
            .children(status)
            .child(self.foot(cx));
        div()
            .debug_selector(|| "plugin card".into())
            .key_context(super::KEY_CONTEXT)
            .relative()
            .w_full()
            .text_color(p.foreground)
            .child(crate::ink::sheet(p.foreground, &p))
            .child(card)
    }
}
