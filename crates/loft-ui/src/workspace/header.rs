// Changed for Aere Agents: new here.
//! The strip over a chat: its agent and its name, underlined, and on the right how full it is, its place beside the panel, a new chat and
//! the way out. And the field a name is changed in, wherever it stands.

use super::*;
use crate::buttons::{self, Tip as _};
use crate::title_bar::HoldsWindow as _;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use loft_client::model::ThreadModel;
use loft_protocol::ItemBody;
use std::cell::Cell;
use std::rc::Rc;
use web_time::{Duration, Instant};

const NAME: f32 = 19.;
const LOGO: f32 = 22.;
/// A name is never cut shorter than this for the words beside the ring.
const NAME_LEAST: f32 = 170.;
/// How wide a chat is that stands beside its panel.
const ASIDE: f32 = 400.;
/// How many chats × can go back through.
const WENT: usize = 20;

/// How long a name takes to write itself, and its underline, which begins before the name is done.
const WRITING: Duration = Duration::from_millis(450);
const UNDERLINE: Duration = Duration::from_millis(220);

/// Where a name is being changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Renames {
    Header,
    Recent,
}

struct Renaming {
    id: ThreadId,
    /// The name as it was.
    was: String,
    at: Renames,
    field: Entity<InputState>,
    _sub: Subscription,
}

#[derive(PartialEq, Eq)]
struct Shown {
    id: ThreadId,
    name: String,
    /// It has no good name yet: a pen is at work on it.
    is_naming: bool,
}

/// The panel as it was before the chat moved aside.
#[derive(Clone, Copy)]
struct Aside {
    width: f32,
    was_out: bool,
    /// The person had closed it in this chat.
    was_shut: bool,
}

/// What the header keeps.
#[derive(Default)]
pub(crate) struct Header {
    renaming: Option<Renaming>,
    /// The keys were on the last chats when a name was to be changed there.
    came_by_keys: bool,
    shown: Option<Shown>,
    /// A new name writes itself in since.
    writes: Option<Instant>,
    /// The chats that were open, the last one last.
    went: Vec<ThreadId>,
    /// The chat stands narrow beside its panel.
    aside: Option<Aside>,
    /// Chats the person gave a name while a pen was at work on it.
    named: std::collections::HashSet<ThreadId>,
    /// It was just moved there: the panel gets the room.
    moves_aside: bool,
    /// How wide the name is drawn.
    name_width: Rc<Cell<f32>>,
    /// There is no room for words beside the ring.
    is_tight: Rc<Cell<bool>>,
}

impl Header {
    pub fn field_of(&self, id: &ThreadId, at: Renames) -> Option<Entity<InputState>> {
        let renaming = self.renaming.as_ref()?;
        (renaming.id == *id && renaming.at == at).then(|| renaming.field.clone())
    }

    /// How far the name is written, and its underline. 1: it is there.
    fn written(&mut self, shown: Shown, now: Instant, is_still: bool) -> (f32, f32) {
        let before = self.shown.as_ref();
        if before.is_some_and(|before| *before != shown) {
            let is_same = before.is_some_and(|before| before.id == shown.id);
            self.writes = (is_same && !shown.is_naming && !is_still).then_some(now);
        }
        self.shown = Some(shown);
        let Some(since) = self.writes else {
            return (1., 1.);
        };
        let ran = now.saturating_duration_since(since);
        let eased = |ran: Duration, whole: Duration| {
            let part = (ran.as_secs_f32() / whole.as_secs_f32()).min(1.);
            1. - (1. - part).powi(3)
        };
        let after = WRITING.mul_f32(0.6);
        let line = eased(ran.saturating_sub(after), UNDERLINE);
        if line >= 1. {
            self.writes = None;
        }
        (eased(ran, WRITING), line)
    }

    /// Where × goes: the chat that was open before this one.
    fn before(&self, id: &ThreadId, is_there: impl Fn(&ThreadId) -> bool) -> Option<ThreadId> {
        let mut went = self.went.iter().rev();
        went.find(|went| *went != id && is_there(went)).cloned()
    }

    fn comes_to(&mut self, id: &ThreadId) {
        if self.went.last() != Some(id) {
            self.went.retain(|went| went != id);
            self.went.push(id.clone());
            if self.went.len() > WENT {
                self.went.remove(0);
            }
        }
    }
}

/// What was measured in this frame is seen in the next one. (While it draws, a window can't be asked to draw.)
pub(super) fn draws_again(window: &mut Window) {
    window.on_next_frame(|window, _| window.refresh());
}

/// How wide words are on one line.
pub(crate) fn text_width(
    words: &str,
    size: f32,
    weight: FontWeight,
    family: Option<&'static str>,
    window: &Window,
) -> f32 {
    let mut font = window.text_style().font();
    font.weight = weight;
    if let Some(family) = family {
        font.family = family.into();
        font.style = gpui_kit::FontStyle::Italic;
    }
    // (One line: what is shown on one has no others.)
    let words: SharedString = words.replace(['\n', '\r'], " ").into();
    let run = gpui_kit::TextRun {
        len: words.len(),
        font,
        color: gpui_kit::transparent_black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(words, px(size), &[run], None);
    f32::from(line.width).ceil()
}

/// The chat goes by the first words of its first message, and an agent is asked for a better name (`writes`: by the settings).
fn is_naming(model: &ThreadModel, writes: Option<&str>) -> bool {
    /// A short message is a good name.
    const SHORT: usize = 5;
    let writer = match writes.map(str::trim) {
        None => return false,
        Some("" | "thread") => model.thread.harness.as_str(),
        Some(other) => other,
    };
    // (As in the engine: `titles.rs`.)
    let can_name = matches!(
        writer,
        HarnessId::CLAUDE | HarnessId::CODEX | HarnessId::OPENCODE
    );
    if !can_name || model.running_turn().is_none() || model.turns.len() != 1 {
        return false;
    }
    let mut first = None;
    for item in &model.items {
        match &item.body {
            ItemBody::UserMessage { text, .. } if first.is_none() => first = Some(text),
            // It answers: whatever name there is has to do.
            ItemBody::AssistantMessage { .. } => return false,
            _ => {}
        }
    }
    let line = first.and_then(|text| text.lines().find(|line| !line.trim().is_empty()));
    let name = model.thread.title.trim_end_matches('…');
    line.is_some_and(|line| {
        let is_long = line.split_whitespace().nth(SHORT).is_some();
        is_long && !name.is_empty() && line.trim().starts_with(name)
    })
}

/// The field a name is changed in. ↩ and a click elsewhere keep it, Esc doesn't.
pub(super) fn rename_field(
    field: &Entity<InputState>,
    size: f32,
    p: &Palette,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let line = div().id("name-field");
    #[cfg(all(test, feature = "test-support"))]
    let line = line.debug_selector(|| "name-field".into());
    // (As wide as this wherever there is room: what holds it may be only as wide as what is in it.)
    line.w(px(420.))
        .flex_initial()
        .min_w_0()
        .h(px((size * 1.7).round()))
        .flex()
        .items_center()
        .rounded(px(7.))
        .border_1()
        .border_color(p.foreground)
        .bg(p.background)
        .text_size(px(size.min(16.)))
        .font_weight(FontWeight::MEDIUM)
        .capture_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, window, cx| {
            if e.keystroke.key == "escape" {
                cx.stop_propagation();
                this.ends_rename(false, cx);
                this.gives_the_keys_back(window, cx);
            }
        }))
        .claims_press()
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.ends_rename(true, cx)))
        .child(Input::new(field).appearance(false).small())
        .into_any_element()
}

/// All of the name is picked: what is typed takes its place.
fn takes_keys(field: &mut InputState, window: &mut Window, cx: &mut Context<InputState>) {
    field.focus(window, cx);
    field.set_selected_range(0..field.value().len(), cx);
}

/// One of the signs on the right.
fn tool(
    id: &'static str,
    icon: IconName,
    says: &'static str,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let tool = div().id(id);
    #[cfg(all(test, feature = "test-support"))]
    let tool = tool.debug_selector(move || says.into());
    tool.flex_none()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .text_color(p.foreground)
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .tooltip(move |window, cx| Tooltip::new(says).build(window, cx))
        .child(Icon::new(icon).size(px(16.)))
        .claims_press()
        .says(says)
}

impl WorkspaceView {
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn renames_in_recent(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rename_in(id, Renames::Recent, window, cx);
    }

    /// The strip over the conversation: where it belongs, its title, where
    /// it works. `beside`: the side panel stands next to it, up to the
    /// window's corner.
    pub(super) fn render_header(
        &mut self,
        title: Option<(loft_protocol::Project, loft_protocol::Thread)>,
        beside: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let narrow = theme::is_narrow(window);
        let actions = title
            .as_ref()
            .and_then(|(_, thread)| self.actions_control(thread, p, cx));
        // Room for the traffic lights, growing as the sidebar slides shut.
        let lights = if narrow {
            0.
        } else {
            (TRAFFIC_LIGHTS_INSET - 16.) * (1. - self.sidebar_amount)
        };
        let left = match (narrow, self.sidebar_open) {
            (true, _) => 10.,
            (false, true) => 24.,
            (false, false) => 14.,
        };
        if let Some((_, thread)) = &title {
            self.header.comes_to(&thread.id);
        }
        // An open list goes with its chat, and doesn't come back with it.
        let store = self.store.read(cx);
        let is_shown = |of: &ThreadId| {
            store.selected.as_ref() == Some(of) || store.thread_beside() == Some(of)
        };
        if (self.picker_open.as_ref()).is_some_and(|(of, _)| !is_shown(of)) {
            self.picker_open = None;
        }
        // One that hasn't begun has no name yet.
        let has_name =
            |t: &loft_protocol::Thread| t.is_started() || t.parent.is_some() || t.is_coordinator();
        let is_named = title.as_ref().is_some_and(|(_, thread)| has_name(thread));
        let is_coordinator = title.as_ref().is_some_and(|(_, t)| t.is_coordinator());
        let needs_you = (is_coordinator).then(|| self.needs_you_pill(p, window, cx));
        let needs_you = needs_you.flatten();
        let tools = title
            .as_ref()
            .map(|(_, thread)| self.header_tools(thread, narrow, p, window, cx));
        let name = title
            .filter(|(_, thread)| has_name(thread))
            .map(|(project, thread)| self.header_name(project, thread, narrow, p, window, cx));
        h_flex()
            .id("titlebar")
            .on_click(titlebar_double_click)
            .moves_window()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .pl(px(left + lights))
            .pr(px(if beside { 12. } else { self.corner_width(cx) }))
            .gap(if narrow { px(4.) } else { px(10.) })
            .items_center()
            .when(is_named, |d| d.border_b_1().border_color(p.border))
            .when(!self.sidebar_open, |d| {
                d.child(icon_button(
                    "show-sidebar",
                    "Show the sidebar",
                    IconName::PanelLeft,
                    p,
                    cx.listener(|this, _, _, cx| {
                        this.sidebar_open = true;
                        cx.notify();
                    }),
                ))
            })
            .children(name.into_iter().flatten())
            .child(self.room_beside_the_name(window))
            .children(needs_you)
            .when(!self.sidebar_open && !is_coordinator, |d| {
                d.children(self.others_waiting(p, cx))
            })
            .children(actions)
            .children(tools)
            .into_any_element()
    }

    /// What is free between the name and the signs. From it follows whether the ring has room for its words.
    fn room_beside_the_name(&self, window: &Window) -> AnyElement {
        let wanted = self
            .header
            .shown
            .as_ref()
            .map_or(0., |shown| name_width(&shown.name, window).min(NAME_LEAST));
        let words = text_width("100%", RING_WORDS, FontWeight::SEMIBOLD, None, window) + RING_GAP;
        let (name, is_tight) = (self.header.name_width.clone(), self.header.is_tight.clone());
        div()
            .flex_1()
            .h_full()
            .child(
                gpui_kit::canvas(
                    move |bounds, window, _| {
                        let was = is_tight.get();
                        let room = name.get() + f32::from(bounds.size.width);
                        let room = if was { room - words } else { room };
                        if was != (room < wanted) {
                            is_tight.set(!was);
                            draws_again(window);
                        }
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .into_any_element()
    }

    /// Whose chat it is and what it is called, and for a project's where it works.
    fn header_name(
        &mut self,
        project: loft_protocol::Project,
        thread: loft_protocol::Thread,
        narrow: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (its, on) = (&thread.id, &thread.on_machines);
        let works_on = super::works_on::chip(its, on, narrow, &self.store, p, cx);
        if thread.is_coordinator() {
            self.header.shown = None;
            self.header.name_width.set(0.);
            let name = self.project_name(&project, p, cx);
            return [Some(name), works_on].into_iter().flatten().collect();
        }
        let is_chat = self.store.read(cx).is_chats(&project);
        // A chat outside every project has no folder to speak of.
        let extras = theme::extras(cx);
        let has_place = extras && (!is_chat || !matches!(thread.workspace, ThreadWorkspace::Local));
        let pr_badge = (thread.pull_request.as_ref())
            .filter(|_| extras)
            .map(|pr| crate::pull_request::badge(pr, thread.id.clone(), self.store.clone(), p));
        let project = (!narrow && !is_chat).then_some(project);
        let name = match self.header.field_of(&thread.id, Renames::Header) {
            Some(field) => rename_field(&field, 16., p, cx),
            None => self.name(&thread, p, window, cx),
        };
        // The names shrink together, each ending in "…": one that kept
        // its full width would be drawn over its neighbours.
        let whole = h_flex()
            .flex_initial()
            .min_w_0()
            .h_full()
            .px(px(4.))
            .ml(px(-4.))
            .overflow_hidden()
            .items_center()
            .gap(px(10.))
            .children(project.map(|project| self.to_the_project(&project, p)))
            .child(crate::brand::agent_logo(
                thread.harness.as_str(),
                px(LOGO),
                p,
            ))
            .child(name)
            .into_any_element();
        let place = has_place.then(|| self.place_chip(&thread, narrow, p, cx));
        let pr_badge = pr_badge.map(|pr| pr.into_any_element());
        [Some(whole), place, works_on, pr_badge]
            .into_iter()
            .flatten()
            .collect()
    }

    fn to_the_project(&self, project: &loft_protocol::Project, p: &Palette) -> AnyElement {
        let (store, id) = (self.store.clone(), project.id.clone());
        let back = h_flex()
            .id("hdr-project")
            .min_w_0()
            .gap(px(7.))
            .items_center()
            .cursor_pointer()
            .hover(|d| d.text_color(p.muted_foreground))
            .child(crate::project_icon::badge(project, 21., p))
            .child(div().min_w_0().truncate().child(project.name.clone()))
            .claims_press()
            .says(project.name.clone())
            .holds_window()
            // To the project's page.
            .on_click(move |_, _, cx| {
                let id = id.clone();
                store.update(cx, |s, cx| s.open_project(id, cx));
            });
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "to the project".into());
        h_flex()
            .min_w_0()
            .gap(px(7.))
            .items_center()
            .child(back)
            .child(Icon::new(IconName::ChevronRight).small())
            .into_any_element()
    }

    /// The name in Aere's hand with its red line. A double-click changes it.
    fn name(
        &mut self,
        thread: &loft_protocol::Thread,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = thread.id.clone();
        // (No window shows more of it.)
        let name: String = thread.title.chars().take(400).collect();
        let name = name.replace(['\n', '\r'], " ");
        let is_naming = {
            let store = self.store.read(cx);
            let state = store.threads.get(&id);
            let model = state.and_then(|state| state.read(cx).model.as_ref());
            !self.header.named.contains(&id)
                && model.is_some_and(|model| is_naming(model, store.names_come_from.as_deref()))
        };
        let shown = Shown {
            id: id.clone(),
            name: name.clone(),
            is_naming,
        };
        let now = cx.background_executor().now();
        let (written, line) = self.header.written(shown, now, cx.reduce_motion());
        if self.header.writes.is_some() {
            window.request_animation_frame();
        }
        let whole = SharedString::from(name.clone());
        let words = match written {
            _ if is_naming => div().child(ink::wave(true, p)),
            1. => div().truncate().child(name),
            // From left to right, over the room it will take.
            written => div()
                .relative()
                .child(div().truncate().invisible().child(name.clone()))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(gpui_kit::relative(written))
                        .overflow_hidden()
                        .child(div().whitespace_nowrap().child(name)),
                ),
        };
        let measured = self.header.name_width.clone();
        let (renames, details) = (cx.weak_entity(), cx.weak_entity());
        let of = id.clone();
        let anchor = self.details_anchor.clone();
        let extras = theme::extras(cx);
        let title = ink::title(NAME).id("hdr-name");
        #[cfg(all(test, feature = "test-support"))]
        let title = title.debug_selector({
            let said = format!("named {whole}{}", if is_naming { " (soon)" } else { "" });
            move || said
        });
        title
            .min_w_0()
            .relative()
            .child(words)
            .when(line > 0. && !is_naming, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(gpui_kit::relative(line))
                        .child(ink::underline(p)),
                )
            })
            .child(
                gpui_kit::canvas(
                    move |bounds, _, _| {
                        measured.set(f32::from(bounds.size.width));
                        anchor.set(Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .claims_press()
            .heads(whole.clone(), 1)
            .holds_window()
            .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
            .on_click(
                cx.listener(move |this, e: &gpui_kit::ClickEvent, window, cx| {
                    if e.click_count() == 2 {
                        this.rename_in(id.clone(), Renames::Header, window, cx);
                    }
                }),
            )
            .context_menu(move |menu, _, _| {
                let (renames, details, of) = (renames.clone(), details.clone(), of.clone());
                menu.item(
                    PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
                        _ = renames.update(cx, |this, cx| {
                            this.rename_in(of.clone(), Renames::Header, window, cx)
                        });
                    }),
                )
                .when(extras, |menu| {
                    menu.item(
                        PopupMenuItem::new("Details").on_click(move |_, window, cx| {
                            _ = details.update(cx, |this, cx| this.toggle_details(window, cx));
                        }),
                    )
                })
            })
            .into_any_element()
    }

    /// The card with what there is to say of the chat: beside it where there is room, and it stays; else over it.
    pub(crate) fn toggle_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_dock() {
            self.details_open = !self.details_open;
            cx.notify();
            return;
        }
        let Some(id) = self.store.read(cx).selected.clone() else {
            return;
        };
        if let Some(at) = self.details_anchor.get() {
            let (workspace, store) = (cx.weak_entity(), self.store.clone());
            crate::details::open(window, at, workspace, store, id, cx);
        }
    }

    // -- the signs on the right ----------------------------------------------

    fn header_tools(
        &mut self,
        thread: &loft_protocol::Thread,
        narrow: bool,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = thread.id.clone();
        let (is_front, has_words) = (self.rendering_focused, !self.header.is_tight.get());
        let usage = self.usage_pill(thread, is_front, has_words, p, window, cx);
        let earlier = self.earlier_chats_button(thread, p, cx);
        let has_side = self.can_go_aside(cx) && !narrow;
        let is_aside = self.is_aside();
        let is_project = thread.is_coordinator();
        h_flex()
            .flex_none()
            .gap(px(4.))
            .items_center()
            .children(usage)
            .children(earlier)
            // (On a phone there is no key for it.)
            .when(narrow && crate::host::IS_WEB, |d| {
                d.child(
                    tool("hdr-commands", IconName::Ellipsis, "Commands", p).on_click(
                        |_, window, cx| {
                            window.dispatch_action(Box::new(crate::workspace::OpenPalette), cx)
                        },
                    ),
                )
            })
            .when(has_side, |d| {
                let (icon, says) = match is_aside {
                    true => (IconName::Maximize2, "Open as a tab"),
                    false => (IconName::Columns2, "Move to the side"),
                };
                d.child(
                    tool("hdr-side", icon, says, p)
                        .on_click(cx.listener(|this, _, window, cx| this.moves_aside(window, cx))),
                )
            })
            .when(!is_project, |d| {
                d.child(
                    tool("hdr-new", IconName::Plus, "New Chat", p).on_click(cx.listener(
                        |this, _, _, cx| this.store.update(cx, |s, cx| s.new_chat(None, cx)),
                    )),
                )
            })
            .when(!is_project && self.can_leave(thread, cx), |d| {
                d.child(tool("hdr-close", IconName::X, "Close", p).on_click(
                    cx.listener(move |this, _, window, cx| this.leave_chat(&id, window, cx)),
                ))
            })
            .into_any_element()
    }

    /// How full the chat is, once its agent said something of it. It opens the card with what the chat used and what is left of the plan.
    /// `is_front`: the card may be open over it.
    fn usage_pill(
        &self,
        thread: &loft_protocol::Thread,
        is_front: bool,
        has_words: bool,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (indicator, context) =
            crate::usage_card::indicator_of(self.store.read(cx), &thread.id, cx);
        if !indicator.has_value()
            && crate::usage_card::glance(self.store.read(cx), &thread.id, cx).is_none()
        {
            return None;
        }
        let words = indicator.label_text();
        let spoken = indicator.accessibility_value();
        let tip = indicator.tooltip(context);
        let color = crate::usage_card::tone_color(indicator.primary_tone(), p);
        // As wide as its words: one digit more moves nothing but the ring.
        let wide = text_width(&words, RING_WORDS, FontWeight::SEMIBOLD, None, window);
        let trigger = buttons::bare("usage")
            .low()
            .h(px(24.))
            .px(px(5.))
            .rounded(px(8.))
            .tip(tip)
            .accessibility_label(spoken);
        #[cfg(all(test, feature = "test-support"))]
        let trigger = trigger.debug_selector(|| "usage".into());
        let trigger = trigger.child(
            h_flex()
                .gap(px(RING_GAP))
                .items_center()
                .child(crate::usage_card::twin_ring(&indicator, p))
                .when(has_words, |d| {
                    d.child(
                        div()
                            .w(px(wide))
                            .whitespace_nowrap()
                            .text_size(px(RING_WORDS))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(words),
                    )
                }),
        );
        let (id, harness) = (thread.id.clone(), thread.harness.clone());
        let view_open = cx.entity().downgrade();
        let view_content = cx.entity().downgrade();
        Some(
            // (Its own for each chat: open, it goes with the chat it speaks of.)
            Popover::new(SharedString::from(format!("usage-{}", thread.id.as_str())))
                .anchor(gpui_kit::Anchor::TopRight)
                .offset(px(8.))
                .p_0()
                .trigger(trigger)
                .open(is_front && self.usage_open.as_ref() == Some(&thread.id))
                .on_open_change(move |is_open, _, cx| {
                    let _ = view_open.update(cx, |this, cx| {
                        if *is_open {
                            let card = this.usage_card(cx);
                            card.update(cx, |card, cx| card.opens(&id, &harness, cx));
                        }
                        this.usage_open = is_open.then(|| id.clone());
                        cx.notify();
                    });
                })
                .content(move |_, _, cx| {
                    let popover = cx.entity().downgrade();
                    let card = view_content.update(cx, |this, cx| this.usage_card(cx)).ok();
                    if let Some(card) = &card {
                        card.update(cx, |card, _| card.is_in(popover));
                    }
                    div().children(card)
                })
                .into_any_element(),
        )
    }

    /// The ring alone, in the narrow bar of a thread beside its project's chat.
    pub(crate) fn usage_ring(
        &self,
        thread: &loft_protocol::Thread,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.usage_pill(thread, true, false, p, window, cx)
    }

    /// One chat, with room for the panel beside it.
    fn can_go_aside(&self, cx: &App) -> bool {
        let is_one = self.store.read(cx).panes().len() <= 1;
        is_one && !self.sides.on_project && !self.sides.cramped
    }

    /// Not while the panel is on its way out.
    fn is_aside(&self) -> bool {
        self.header.aside.is_some() && self.sides.is_out()
    }

    /// The chat makes room for what stands beside it, or takes the window again as it was before.
    fn moves_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.store.read(cx).selected.clone();
        if self.is_aside() {
            match self.header.aside {
                Some(Aside {
                    width,
                    was_out: true,
                    ..
                }) => {
                    self.sides.width.set(width);
                    self.header.aside = None;
                }
                before => {
                    self.toggle_panel(window, cx);
                    // Only what was asked for is undone: the panel wasn't closed to be rid of it.
                    if let Some(here) = &here
                        && before.is_some_and(|before| !before.was_shut)
                    {
                        self.sides.closed_in.remove(here);
                    }
                }
            }
        } else {
            let was_out = self.sides.is_out();
            let was_shut = here.is_some_and(|here| self.sides.closed_in.contains(&here));
            self.header.aside.get_or_insert(Aside {
                width: self.sides.width.get(),
                was_out,
                was_shut,
            });
            self.header.moves_aside = true;
            if !was_out {
                // (A page of the web, as a chat stands beside one in today's app.)
                self.toggle_panel_on(Tab::Browser, window, cx);
            }
            self.panel.update(cx, |panel, cx| {
                if panel.maximized {
                    panel.set_maximized(false, cx);
                }
            });
        }
        cx.notify();
    }

    /// Before the panel is laid out in `room`: beside a chat that moved aside it takes what the chat leaves.
    pub(super) fn sets_aside(&mut self, room: f32) {
        if !self.sides.on_project && std::mem::take(&mut self.header.moves_aside) {
            self.sides.width.set(room - ASIDE);
        }
    }

    /// Once the panel is gone, however that came (`amount` of it is still there), it is as wide as before when it comes again.
    pub(super) fn is_back(&mut self, amount: f32) {
        let is_gone = amount <= 0. && !self.sides.is_out() && !self.sides.on_project;
        if is_gone && let Some(before) = self.header.aside.take() {
            self.sides.width.set(before.width);
        }
    }

    /// The name the panel's width is kept by.
    pub(super) fn side_name(&self) -> &'static str {
        match self.header.aside {
            Some(_) => "workbench-aside",
            None => "workbench",
        }
    }

    // -- the way out ----------------------------------------------------------

    /// A chat that hasn't begun, and is all there is, has nowhere to go.
    fn can_leave(&self, thread: &loft_protocol::Thread, cx: &App) -> bool {
        let store = self.store.read(cx);
        thread.is_started()
            || thread.parent.is_some()
            || store.panes().len() > 1
            || self.goes_back_to(&thread.id, cx).is_some()
    }

    /// The chat that was open before `id`, else the one used last.
    fn goes_back_to(&self, id: &ThreadId, cx: &App) -> Option<ThreadId> {
        let threads = &self.store.read(cx).workspace;
        let can = |t: &loft_protocol::Thread| {
            (t.is_started() || t.is_coordinator()) && t.status != ThreadStatus::Archived
        };
        let before = (self.header).before(id, |went| threads.thread(went).is_some_and(can));
        before.or_else(|| {
            let all = threads.threads.iter();
            let others = all.filter(|t| t.id != *id && can(t) && !t.is_coordinator());
            let last = others.max_by_key(|t| t.updated_at_ms);
            last.map(|t| t.id.clone())
        })
    }

    /// ×: the chat leaves the window. It goes on, and stays in the list.
    pub(crate) fn leave_chat(
        &mut self,
        id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = self.goes_back_to(id, cx);
        self.header.went.retain(|went| went != id);
        let id = id.clone();
        self.store.update(cx, |store, cx| {
            if store.panes().len() > 1 {
                store.close_pane(&id, cx);
            } else if let Some(to) = to {
                store.select_thread(to, cx);
            } else {
                store.new_chat(None, cx);
            }
        });
        // The keys go to the chat that shows now.
        let shown = self.store.read(cx).selected.clone();
        if let Some(composer) = shown.and_then(|shown| self.composers.get(&shown)) {
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
        cx.notify();
    }

    // -- changing a name ------------------------------------------------------

    /// The name becomes a field where it stands.
    pub(super) fn rename_in(
        &mut self,
        id: ThreadId,
        at: Renames,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.header.field_of(&id, at).is_some() {
            return;
        }
        self.ends_rename(true, cx);
        // A coordinator is called what its project is.
        let thread = self.store.read(cx).workspace.thread(&id);
        let Some(name) = thread
            .filter(|t| !t.is_coordinator())
            .map(|t| t.title.clone())
        else {
            return;
        };
        let field = cx.new(|cx| {
            let mut field = InputState::new(window, cx);
            field.set_value(name.clone(), window, cx);
            field
        });
        let sub = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.ends_rename(true, cx);
                this.gives_the_keys_back(window, cx);
            }
            InputEvent::Blur => this.ends_rename(true, cx),
            _ => {}
        });
        let keys = self.new_chat.keys.as_ref();
        self.header.came_by_keys =
            at == Renames::Recent && keys.is_some_and(|keys| keys.is_focused(window));
        self.header.renaming = Some(Renaming {
            id,
            was: name,
            at,
            field: field.clone(),
            _sub: sub,
        });
        field.update(cx, |field, cx| takes_keys(field, window, cx));
        // A menu that closes gives the keys back to what had them, after this.
        let is_ours = field.downgrade();
        window.on_next_frame(move |window, cx| {
            _ = is_ours.update(cx, |field, cx| {
                if !gpui_kit::Focusable::focus_handle(field, cx).is_focused(window) {
                    takes_keys(field, window, cx);
                }
            });
        });
        cx.notify();
    }

    fn ends_rename(&mut self, keeps: bool, cx: &mut Context<Self>) {
        let Some(renaming) = self.header.renaming.take() else {
            return;
        };
        let name = renaming.field.read(cx).value().trim().to_owned();
        // (Another name may have come meanwhile: a field that nobody typed in doesn't take it back.)
        if keeps && !name.is_empty() && name != renaming.was.trim() {
            self.header.named.insert(renaming.id.clone());
            self.store
                .update(cx, |s, cx| s.rename_thread(renaming.id, name, cx));
        }
        cx.notify();
    }

    /// ↩ and Esc in a name: on with the last chats, if the keys came from there, else with the message.
    fn gives_the_keys_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.store.read(cx).selected.clone();
        if self.header.came_by_keys && self.takes_recent_keys(window, cx) {
            return;
        }
        if let Some(composer) = shown.and_then(|shown| self.composers.get(&shown)) {
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }
}

const RING_WORDS: f32 = 11.5;
const RING_GAP: f32 = 5.;

fn name_width(name: &str, window: &Window) -> f32 {
    let family = Some(aere_ink::TITLE_FONT);
    text_width(name, NAME, FontWeight::BOLD, family, window)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(id: &str, name: &str, is_naming: bool) -> Shown {
        Shown {
            id: ThreadId(id.into()),
            name: name.into(),
            is_naming,
        }
    }

    #[test]
    fn only_a_new_name_of_the_same_chat_writes_itself_in() {
        let mut header = Header::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let there = (1., 1.);
        assert_eq!(
            header.written(shown("a", "One", false), at(0), false),
            there
        );
        assert_eq!(
            header.written(shown("b", "Two", false), at(1), false),
            there
        );
        // A pen comes at once; what it wrote doesn't.
        assert_eq!(header.written(shown("b", "Two", true), at(2), false), there);
        assert_eq!(
            header.written(shown("b", "Three", false), at(10), false),
            (0., 0.)
        );
        let (name, line) = header.written(shown("b", "Three", false), at(210), false);
        assert!(name > 0.5 && name < 1. && line == 0., "{name} {line}");
        let (_, line) = header.written(shown("b", "Three", false), at(400), false);
        assert!(line > 0. && line < 1.);
        assert_eq!(
            header.written(shown("b", "Three", false), at(600), false),
            there
        );
        assert!(
            header.writes.is_none(),
            "and nothing is drawn for it any more"
        );
        // Another chat in the middle of it, and less motion.
        header.written(shown("b", "Four", false), at(700), false);
        assert_eq!(
            header.written(shown("a", "One", false), at(710), false),
            there
        );
        assert_eq!(
            header.written(shown("a", "Five", false), at(720), true),
            there
        );
    }

    #[test]
    fn a_pen_is_at_work_until_the_name_comes() {
        use serde_json::json;
        let chat = |agent: &str, title: &str, first: &str, more: &[&str], is_running: bool| {
            let mut thread = crate::board::tests::thread(loft_protocol::ThreadStatus::Running);
            (thread.harness, thread.title) = (HarnessId(agent.into()), title.into());
            let turn = json!({
                "id": "t", "thread_id": "a", "ordinal": 0, "started_at_ms": 1,
                "status": if is_running { "running" } else { "completed" },
            });
            let first = json!({"kind": "user_message", "text": first, "attachments": []});
            let more = more.iter().map(|kind| json!({"kind": kind, "text": "…"}));
            let items = std::iter::once(first)
                .chain(more)
                .enumerate()
                .map(|(n, body)| {
                    json!({
                        "id": format!("i{n}"), "thread_id": "a", "turn_id": "t", "ordinal": n,
                        "status": "completed", "body": body, "updated_at_ms": 0,
                    })
                });
            ThreadModel::from_snapshot(loft_protocol::Snapshot::Thread {
                seq: 1,
                thread,
                turns: vec![serde_json::from_value(turn).unwrap()],
                items: items
                    .map(|item| serde_json::from_value(item).unwrap())
                    .collect(),
                requests: vec![],
                queue: vec![],
                older: false,
                outline: vec![],
            })
            .unwrap()
        };
        let long = "Plan a garden with tulips and roses by the wall";
        let cut = "Plan a garden with tulips…";
        let claude = chat("claude", cut, long, &["reasoning"], true);
        assert!(is_naming(&claude, Some("")) && is_naming(&claude, Some("thread")));
        assert!(is_naming(&claude, Some("codex")));
        // Nobody is asked, or one that is never asked.
        assert!(!is_naming(&claude, None) && !is_naming(&claude, Some("kiro")));
        let kiro = chat("kiro", cut, long, &[], true);
        assert!(!is_naming(&kiro, Some("")) && is_naming(&kiro, Some("claude")));
        for over in [
            chat("claude", "Garden plan", long, &[], true),
            chat("claude", "Plan a garden", "Plan a garden", &[], true),
            chat("claude", cut, long, &["assistant_message"], true),
            chat("claude", cut, long, &[], false),
        ] {
            assert!(!is_naming(&over, Some("")), "{}", over.thread.title);
        }
    }

    #[test]
    fn x_goes_back_through_the_chats_that_were_open() {
        let id = |id: &str| ThreadId(id.into());
        let mut header = Header::default();
        for went in ["a", "b", "c", "b"] {
            header.comes_to(&id(went));
        }
        let all = |_: &ThreadId| true;
        assert_eq!(header.before(&id("b"), all), Some(id("c")));
        // One that is gone is passed over.
        assert_eq!(header.before(&id("b"), |t| *t != id("c")), Some(id("a")));
        assert_eq!(header.before(&id("b"), |_| false), None);
        for n in 0..50 {
            header.comes_to(&id(&n.to_string()));
        }
        assert_eq!(header.went.len(), WENT);
    }
}
