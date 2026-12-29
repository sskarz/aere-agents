// Changed for Aere Agents: new here.
//! The marketplace of a project: the agents' own marketplaces as one. Search and five kinds in the column at the left; at the right a card for
//! each plugin, with its marketplace's picture and words and the marks of the agents that offer it. A card opens what is known of its plugin
//! (`plugin_card.rs`), where it is added. At the foot of the column, for what isn't in any: a tool or a skill of the person's own, and the
//! marketplaces, to look in only one or to add another.
//!
//! The engine has the lists, and finds in them: here are only as many cards as were asked for, and only those on the screen are drawn.

use super::given::pick_folder;
use super::tools::{self, called, on_a_line};
use super::{Asking, plugin_card, plugin_pictures, went_away};
use crate::ink;
use crate::press::ClaimsPress as _;
use crate::settings::project_card::{
    EDGE, KEY_CONTEXT, ROOMY, SIDE, SIDE_CLOSE, SLIM, WIDTH, height,
};
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::{Palette, dialog_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex, v_virtual_list,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Pixels, Render, Size,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px, rgb, size,
};
use loft_protocol::{
    ContextChange, ErrorBody, PluginAt, PluginCard, PluginKind, PluginSearch, PluginsFound,
    ProjectId, Request, Response,
};
use std::rc::Rc;
use std::time::Duration;

/// So many cards more, each time.
const STEP: u32 = 60;
const CARD_HEIGHT: f32 = 205.;
/// No card is narrower than this.
const CARD_WIDTH: f32 = 184.;
const GAP: f32 = 12.;
const INSET: f32 = 22.;
const MORE_HEIGHT: f32 = 44.;
/// What a card has room for, and more.
const ABOUT_CHARACTERS: usize = 300;
/// So long a marketplace that was removed can be had back.
const UNDO: Duration = Duration::from_secs(8);

const KINDS: [(Option<PluginKind>, &str, IconName); 6] = [
    (None, "Popular", IconName::Star),
    (Some(PluginKind::Work), "Work", IconName::Briefcase),
    (Some(PluginKind::Design), "Design", IconName::Brush),
    (Some(PluginKind::Data), "Data", IconName::ChartPie),
    (Some(PluginKind::Coding), "Coding", IconName::Code),
    (Some(PluginKind::Writing), "Writing", IconName::Pencil),
];

/// "Another Marketplace…"
struct Form {
    repo: Entity<InputState>,
    is_reading: bool,
    problem: Option<String>,
    _sub: Subscription,
}

pub(crate) struct Market {
    store: Entity<AppStore>,
    project: ProjectId,
    search: Entity<InputState>,
    kind: Option<PluginKind>,
    /// Only this marketplace: what the engine calls it, and what it is called here.
    picked: Option<(String, String)>,
    most: u32,
    /// With what was looked for. `None` until the engine said.
    found: Option<(PluginSearch, PluginsFound)>,
    problem: Option<String>,
    asking: Asking,
    /// Return was pressed: the first of what was typed is opened, once it is known.
    opens_first: bool,
    sought: String,
    form: Option<Form>,
    removed: Option<(String, Task<()>)>,
    tabs: [FocusHandle; KINDS.len()],
    scroll: gpui_kit::component::VirtualListScrollHandle,
    was_connected: bool,
    _subs: [Subscription; 4],
}

impl Market {
    fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let pictures = plugin_pictures::of(&store, cx);
        let subs = [
            cx.subscribe_in(&search, window, |this, _, event, _, cx| match event {
                // (Return says so too, with nothing changed.)
                InputEvent::Change if this.typed(cx) != this.sought => {
                    this.sought = this.typed(cx);
                    this.opens_first = false;
                    this.starts_over(cx);
                }
                InputEvent::PressEnter { .. } if !this.typed(cx).is_empty() => {
                    this.opens_first = true;
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe(&store, |this, _, event, cx| {
                let is_it = match event {
                    StoreEvent::MarketplacesChanged => true,
                    // (What the project has is marked.)
                    StoreEvent::ProjectContextChanged { project_id } => *project_id == this.project,
                    _ => false,
                };
                if is_it {
                    this.ask(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.ask(cx);
                }
                this.was_connected = is_connected;
            }),
            cx.observe(&pictures, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            search,
            kind: None,
            picked: None,
            most: STEP,
            found: None,
            problem: None,
            asking: Asking::default(),
            opens_first: false,
            sought: String::new(),
            form: None,
            removed: None,
            tabs: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            scroll: gpui_kit::component::VirtualListScrollHandle::new(),
            _subs: subs,
        };
        this.ask(cx);
        this
    }

    fn typed(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn wanted(&self, cx: &App) -> PluginSearch {
        PluginSearch {
            typed: self.typed(cx),
            kind: self.kind,
            market: self.picked.as_ref().map(|(id, _)| id.clone()),
            most: self.most,
        }
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if !self.asking.begins() {
            return;
        }
        let search = self.wanted(cx);
        let request = Request::FindPlugins {
            project_id: self.project.clone(),
            search: search.clone(),
        };
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            this.got(search, answer, cx);
            if this.asking.ends() {
                this.ask(cx);
            }
        });
    }

    fn got(
        &mut self,
        search: PluginSearch,
        answer: Result<Response, ErrorBody>,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(Response::PluginsFound { found }) => {
                // (The one that was picked is gone, in another window.)
                let is_there = |id: &str| found.markets.iter().any(|market| market.id == id);
                let is_gone = |(id, _): &(String, String)| !found.is_loading && !is_there(id);
                if self.picked.as_ref().is_some_and(is_gone) {
                    self.picked = None;
                    self.ask(cx);
                }
                self.problem = None;
                self.found = Some((search, found));
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) => self.problem = Some(on_a_line(&err.message)),
        }
        cx.notify();
    }

    /// Something else is looked for: from the top.
    fn starts_over(&mut self, cx: &mut Context<Self>) {
        self.most = STEP;
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        self.ask(cx);
        cx.notify();
    }

    fn pick_kind(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = KINDS[at].0;
        // (So picking a kind means that what was typed is done with.)
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.tabs[at].clone().focus(window, cx);
        self.starts_over(cx);
    }

    fn pick_market(&mut self, market: Option<(String, String)>, cx: &mut Context<Self>) {
        self.picked = market;
        self.starts_over(cx);
    }

    fn open(&mut self, card: &PluginCard, window: &mut Window, cx: &mut Context<Self>) {
        let first = plugin_card::First {
            name: card.name.clone(),
            description: card.description.clone(),
            logo: card.logo.clone(),
            is_added: card.is_added,
            has_update: false,
        };
        let at = PluginAt::Card {
            id: card.id.clone(),
            market: self.picked.as_ref().map(|(id, _)| id.clone()),
        };
        let (store, project) = (self.store.clone(), self.project.clone());
        // (Once it is added, the marketplace has done what it was opened for.)
        let behind: plugin_card::Behind = Rc::new(|window, cx| window.close_dialog(cx));
        plugin_card::open(&store, &project, at, first, Some(behind), window, cx);
    }

    // -- the marketplaces ---------------------------------------------------

    fn another(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hint = "A repository on GitHub, like owner/name";
        let repo = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        repo.update(cx, |repo, cx| repo.focus(window, cx));
        let sub = cx.subscribe_in(&repo, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.add(window, cx);
            }
        });
        self.form = Some(Form {
            repo,
            is_reading: false,
            problem: None,
            _sub: sub,
        });
        cx.notify();
    }

    /// Whether there was one to leave.
    fn leaves_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let had = self.form.take().is_some();
        if had {
            self.search
                .update(cx, |search, cx| search.focus(window, cx));
            cx.notify();
        }
        had
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut().filter(|form| !form.is_reading) else {
            return;
        };
        (form.is_reading, form.problem) = (true, None);
        let (repo, field) = (
            form.repo.read(cx).value().trim().to_owned(),
            form.repo.entity_id(),
        );
        cx.notify();
        let window = window.window_handle();
        let request = Request::AddMarketplace { repo };
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            // (It was left meanwhile. The marketplace is there all the same.)
            let form = this.form.as_mut();
            let Some(form) = form.filter(|form| form.repo.entity_id() == field) else {
                return;
            };
            match answer {
                Ok(Response::MarketplaceAdded { repo }) => {
                    this.form = None;
                    this.kind = None;
                    // Its plugins, straight away.
                    this.picked = Some((format!("github:{repo}"), repo));
                    let search = this.search.clone();
                    cx.defer(move |cx| {
                        _ = window.update(cx, |_, window, cx| {
                            search.update(cx, |search, cx| {
                                search.set_value("", window, cx);
                                search.focus(window, cx);
                            });
                        });
                    });
                    this.starts_over(cx);
                }
                Ok(_) => form.is_reading = false,
                Err(err) => {
                    form.is_reading = false;
                    form.problem = Some(on_a_line(&err.message));
                }
            }
            cx.notify();
        });
    }

    /// At once: its name is all there is to type again. What projects have from it stays theirs.
    fn remove(&mut self, repo: String, cx: &mut Context<Self>) {
        let request = Request::RemoveMarketplace { repo: repo.clone() };
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            if let Err(err) = answer {
                this.fails(err, cx);
                return;
            }
            if (this.picked.as_ref()).is_some_and(|(_, name)| *name == repo) {
                this.picked = None;
            }
            let over = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNDO).await;
                _ = this.update(cx, |this, cx| {
                    this.removed = None;
                    cx.notify();
                });
            });
            this.removed = Some((repo, over));
            this.ask(cx);
            cx.notify();
        });
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some((repo, _)) = self.removed.take() else {
            return;
        };
        cx.notify();
        let request = Request::RestoreMarketplace { repo };
        request_in(&self.store.clone(), request, cx, |this, answer, cx| {
            if let Err(err) = answer {
                this.fails(err, cx);
            }
            this.ask(cx);
        });
    }

    fn fails(&self, err: ErrorBody, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.fail(err.message, cx));
    }

    /// Where to look, and which there are.
    fn menu(&self, cx: &mut Context<Self>) -> impl Fn(PopupMenu) -> PopupMenu + use<> {
        let found = self.found.as_ref().map(|(_, found)| found);
        let markets = found.map(|found| found.markets.clone()).unwrap_or_default();
        let added = found.map(|found| found.added.clone()).unwrap_or_default();
        let picked = self.picked.as_ref().map(|(id, _)| id.clone());
        let view = cx.weak_entity();
        move |menu| {
            let pick = |market: Option<(String, String)>| {
                let view = view.clone();
                let words = market
                    .as_ref()
                    .map_or("All Marketplaces".into(), |of| called(&of.1));
                let is_picked = market.as_ref().map(|(id, _)| id) == picked.as_ref();
                let item = PopupMenuItem::new(words).checked(is_picked);
                item.on_click(move |_, _, cx| {
                    _ = view.update(cx, |this, cx| this.pick_market(market.clone(), cx));
                })
            };
            let mut menu = menu.item(pick(None));
            for market in &markets {
                menu = menu.item(pick(Some((market.id.clone(), market.name.clone()))));
            }
            if !added.is_empty() {
                menu = menu.separator();
            }
            for repo in &added {
                let (view, repo) = (view.clone(), repo.clone());
                let item = PopupMenuItem::new(format!("Remove {}", called(&repo)));
                menu = menu.item(item.on_click(move |_, _, cx| {
                    _ = view.update(cx, |this, cx| this.remove(repo.clone(), cx));
                }));
            }
            let view = view.clone();
            let another = PopupMenuItem::new("Another Marketplace…");
            menu.separator()
                .item(another.on_click(move |_, window, cx| {
                    _ = view.update(cx, |this, cx| this.another(window, cx));
                }))
        }
    }

    fn own_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        tools::open_card(&self.store, &self.project, None, window, cx);
    }

    fn own_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        add_skill(&self.store, &self.project, window, cx);
    }

    // -- how it looks -------------------------------------------------------

    fn status(&self) -> Option<String> {
        if let Some(problem) = &self.problem {
            return Some(problem.clone());
        }
        let Some((_, found)) = &self.found else {
            return Some("Reading your agents’ marketplaces…".into());
        };
        let words = match (found.is_loading, found.is_empty) {
            (true, true) => "Reading your agents’ marketplaces…",
            (true, false) => "Still reading some of the marketplaces…",
            (false, true) => {
                "Aere couldn’t read the marketplaces. Check your connection, then open this again."
            }
            _ if !found.failed.is_empty() => {
                let failed: Vec<_> = found.failed.iter().map(|name| called(name)).collect();
                return Some(format!("Couldn’t read {} this time.", listed(&failed)));
            }
            _ if found.cards.is_empty() => "Nothing here by that name.",
            _ => return None,
        };
        Some(words.into())
    }

    fn kind_button(&self, at: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (kind, name, icon) = &KINDS[at];
        // (Typing looks through every kind: none is chosen then.)
        let is_on = *kind == self.kind && self.typed(cx).is_empty();
        let ground: Hsla = rgb(if p.dark { 0x57544D } else { 0x35332E }).into();
        let words = div()
            .relative()
            .text_size(px(13.))
            .font_weight(match is_on {
                true => FontWeight::BOLD,
                false => FontWeight::SEMIBOLD,
            })
            .child(*name)
            .when(is_on, |d| d.child(ink::underline(p)));
        side_row(name, is_on, p)
            .track_focus(&self.tabs[at])
            .focus_visible(|d| d.border_1().border_color(p.foreground))
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(ground)
                    .text_color(gpui_kit::white())
                    .child(Icon::new(icon.clone()).size(px(14.))),
            )
            .child(words)
            .on_click(cx.listener(move |this, _, window, cx| this.pick_kind(at, window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let to = match event.keystroke.key.as_str() {
                    "up" => at.checked_sub(1),
                    "down" => Some(at + 1).filter(|to| *to < KINDS.len()),
                    "enter" | "space" => Some(at),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(to) = to {
                    this.pick_kind(to, window, cx);
                }
            }))
            .into_any_element()
    }

    /// Something else to add, or where to look.
    fn foot(&self, p: &Palette, cx: &mut Context<Self>) -> [AnyElement; 3] {
        let quiet = |id: &'static str, words: String, icon: IconName, is_on: bool| {
            Button::new(id)
                .debug_selector(move || id.into())
                .cursor_pointer()
                .ghost()
                .w_full()
                .h(px(32.))
                .px(px(8.))
                .justify_start()
                .when(is_on, |d| d.bg(p.selected))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(12.))
                        .pl(px(2.))
                        .items_center()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.muted_foreground)
                        .child(Icon::new(icon).size(px(17.)).flex_none())
                        .child(div().min_w_0().truncate().child(words)),
                )
        };
        let menu = self.menu(cx);
        let picked = self.picked.as_ref().map(|(_, name)| called(name));
        let is_picked = picked.is_some();
        let words = picked.unwrap_or_else(|| "Marketplaces…".into());
        [
            quiet("own tool", "Your Own Tool…".into(), IconName::Plug, false)
                .on_click(cx.listener(|this, _, window, cx| this.own_tool(window, cx)))
                .into_any_element(),
            quiet(
                "own skill",
                "Skill Folder…".into(),
                IconName::BookOpen,
                false,
            )
            .on_click(cx.listener(|this, _, window, cx| this.own_skill(window, cx)))
            .into_any_element(),
            quiet("marketplaces", words, IconName::Store, is_picked)
                .dropdown_menu_with_anchor(gpui_kit::Anchor::BottomLeft, move |it, _, _| menu(it))
                .into_any_element(),
        ]
    }

    fn side(&self, width: f32, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let kinds = (0..KINDS.len()).map(|at| self.kind_button(at, p, cx));
        let kinds: Vec<_> = kinds.collect();
        v_flex()
            .w(px(width))
            .h_full()
            .flex_none()
            .px(px(12.))
            .pt(px(14.))
            .pb(px(12.))
            .gap(px(1.))
            .rounded_l(px(aere_ink::Corners::Card.radius() - EDGE))
            .bg(p.sidebar)
            .border_r(px(EDGE))
            .border_color(p.border)
            .child(div().pb(px(12.)).child(self.search_field()))
            .children(kinds)
            .child(div().flex_1())
            .children(self.foot(p, cx))
            .into_any_element()
    }

    fn search_field(&self) -> impl IntoElement + use<> {
        let field = Input::new(&self.search);
        div()
            .debug_selector(|| "search plugins".into())
            .child(field)
    }

    /// On a phone: over the cards, beside each other.
    fn on_top(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let kinds = (0..KINDS.len()).map(|at| self.kind_button(at, p, cx));
        let kinds: Vec<_> = kinds.collect();
        v_flex()
            .flex_none()
            .w_full()
            .p(px(8.))
            .gap(px(6.))
            .border_b(px(EDGE))
            .border_color(p.border)
            .child(self.search_field())
            .child(
                h_flex()
                    .id("market-kinds")
                    .w_full()
                    .gap(px(4.))
                    .overflow_x_scroll()
                    .children(kinds),
            )
            .child(h_flex().w_full().gap(px(4.)).children(self.foot(p, cx)))
            .into_any_element()
    }

    fn title(&self, p: &Palette) -> AnyElement {
        h_flex()
            .h(px(58.))
            .flex_none()
            .pl(px(25.))
            .pr(px(12.))
            .items_center()
            .child(
                div().flex_1().min_w_0().child(
                    h_flex().child(
                        ink::title(21.)
                            .relative()
                            .child("Marketplace")
                            .child(ink::underline(p)),
                    ),
                ),
            )
            .child(
                Button::new("close-market")
                    .debug_selector(|| "close market".into())
                    .cursor_pointer()
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip("Close")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .into_any_element()
    }

    fn form(&self, form: &Form, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let button = |id: &'static str| {
            let button = Button::new(id).debug_selector(move || id.into());
            button.cursor_pointer()
        };
        let said = match (&form.problem, form.is_reading) {
            (Some(why), _) => Some((why.clone(), p.danger)),
            (None, true) => Some(("Reading it…".into(), p.muted_foreground)),
            (None, false) => None,
        };
        let field = Input::new(&form.repo).disabled(form.is_reading);
        v_flex()
            .px(px(INSET))
            .pb(px(8.))
            .gap(px(6.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(div().flex_1().min_w_0().child(field))
                    .child(
                        button("leave marketplace")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.leaves_form(window, cx);
                            })),
                    )
                    .child(
                        button("add marketplace")
                            .primary()
                            .label("Add")
                            .disabled(form.is_reading)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
            .children(said.map(|(words, color)| {
                let said = div().debug_selector(|| "about the marketplace".into());
                said.text_size(px(12.)).text_color(color).child(words)
            }))
            .into_any_element()
    }

    fn cards(&self) -> &[PluginCard] {
        self.found.as_ref().map_or(&[], |(_, found)| &found.cards)
    }

    fn has_more(&self) -> bool {
        let found = self.found.as_ref();
        found.is_some_and(|(_, found)| found.count as usize > found.cards.len())
    }

    fn card(
        &self,
        card: &PluginCard,
        width: f32,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let of = (&self.store.clone(), &self.project.clone());
        let name = called(&card.name);
        let picture = plugin_pictures::picture(of, &name, card.logo.as_deref(), 46., p, cx);
        let about = crate::command_text::words_on_a_line(&card.description, ABOUT_CHARACTERS);
        let chip = match card.is_added {
            true => h_flex()
                .gap(px(4.))
                .text_color(p.muted_foreground)
                .child(Icon::new(IconName::Check).size(px(14.)))
                .child("Added"),
            false => h_flex()
                .h(px(29.))
                .px(px(12.))
                .rounded(px(9.))
                .bg(p.muted)
                .child("Add"),
        };
        let logos = card.agents.iter();
        let logos = logos.map(|agent| crate::brand::agent_logo(&agent.0, px(15.), p));
        let from = card.from.as_deref().map(called).unwrap_or_default();
        let opens = card.clone();
        let place = div().id(gpui_kit::SharedString::from(format!("plugin-{}", card.id)));
        #[cfg(all(test, feature = "test-support"))]
        let place = {
            let name = name.clone();
            place.debug_selector(move || format!("plugin {name}"))
        };
        place
            .w(px(width))
            .h(px(CARD_HEIGHT))
            .flex_none()
            .p(px(15.))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated)
            .cursor_pointer()
            .claims_press()
            .tab_index(0)
            .hover(|d| d.border_color(p.foreground))
            .focus_visible(|d| d.border_color(p.foreground))
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(picture)
                    .child(
                        chip.items_center()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(
                div()
                    .pt(px(11.))
                    .w_full()
                    .truncate()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(2.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(p.muted_foreground)
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(about),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .h(px(16.))
                    .gap(px(7.))
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(p.muted_foreground)
                    .children(logos)
                    .when(!from.is_empty(), |d| {
                        d.child(div().min_w_0().truncate().child(from))
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.open(&opens, window, cx)))
            .into_any_element()
    }

    fn grid(&self, page: f32, cx: &mut Context<Self>) -> AnyElement {
        let width = page - 2. * INSET;
        let across = (((width + GAP) / (CARD_WIDTH + GAP)) as usize).max(1);
        let side = ((width - (across - 1) as f32 * GAP) / across as f32).floor();
        let lines = self.cards().len().div_ceil(across);
        let mut sizes: Vec<Size<Pixels>> = vec![size(px(0.), px(CARD_HEIGHT + GAP)); lines];
        if self.has_more() {
            sizes.push(size(px(0.), px(MORE_HEIGHT)));
        }
        let rows = move |this: &mut Self,
                         range: std::ops::Range<usize>,
                         _: &mut Window,
                         cx: &mut Context<Self>| {
            let p = Palette::of(cx);
            range
                .map(|row| {
                    if row == lines {
                        return this.more(cx);
                    }
                    let cards = this.cards().iter().skip(row * across).take(across);
                    let cards: Vec<_> = cards.cloned().collect();
                    let cards: Vec<_> = (cards.iter())
                        .map(|card| this.card(card, side, &p, cx))
                        .collect();
                    h_flex()
                        .h(px(CARD_HEIGHT + GAP))
                        .px(px(INSET))
                        .gap(px(GAP))
                        .items_start()
                        .children(cards)
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        v_virtual_list(cx.entity(), "plugins", Rc::new(sizes), rows)
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
    }

    fn more(&self, cx: &mut Context<Self>) -> AnyElement {
        let more = Button::new("more-plugins")
            .debug_selector(|| "more plugins".into())
            .cursor_pointer()
            .link()
            .label("Show more")
            .on_click(cx.listener(|this, _, _, cx| {
                this.most += STEP;
                this.ask(cx);
            }));
        h_flex()
            .h(px(MORE_HEIGHT))
            .justify_center()
            .items_center()
            .child(more)
            .into_any_element()
    }
}

/// "Codex and Antigravity"
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn side_row(name: &'static str, is_on: bool, p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    h_flex()
        .id(name)
        .debug_selector(move || format!("kind {name}"))
        .h(px(32.))
        .flex_none()
        .px(px(8.))
        .gap(px(9.))
        .items_center()
        .rounded(px(9.))
        .cursor_pointer()
        .claims_press()
        .when(is_on, |d| d.bg(p.selected))
        .when(!is_on, |d| d.hover(|d| d.bg(p.hover)))
}

/// The person picks a folder with a skill.
pub(crate) fn add_skill(
    store: &Entity<AppStore>,
    project: &ProjectId,
    window: &mut Window,
    cx: &mut App,
) {
    let (to, project_id) = (store.clone(), project.clone());
    pick_folder(store, window, cx, move |path, cx| {
        let change = ContextChange::AddSkill { path };
        let request = Request::ChangeProjectContext { project_id, change };
        to.update(cx, |store, cx| {
            store.request_result(request, cx, |store, answer, cx| {
                if let Err(err) = answer {
                    store.fail(err.message, cx);
                }
            });
        });
    });
}

/// For trying it without a hand on the mouse.
pub(crate) fn show_named(store: &Entity<AppStore>, name: &str, window: &mut Window, cx: &mut App) {
    let mut projects = store.read(cx).workspace.projects.iter();
    let project = projects.find(|one| one.name == name);
    if let Some(project) = project.map(|one| one.id.clone()) {
        open(store, &project, window, cx);
    }
}

/// "Marketplace", wherever it stands.
pub(crate) fn open(
    store: &Entity<AppStore>,
    project: &ProjectId,
    window: &mut Window,
    cx: &mut App,
) {
    let market = cx.new(|cx| Market::new(store.clone(), project.clone(), window, cx));
    let search = market.read(cx).search.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let asked = market.clone();
        dialog
            .centered()
            .w(dialog_width(window, WIDTH))
            .h(height(window))
            .p_0()
            .border_0()
            .shadow_none()
            .bg(gpui_kit::transparent_black())
            .close_button(false)
            .on_ok(|_, _, _| false)
            // (Escape leaves what was begun first.)
            .on_cancel(move |_, window, cx| {
                !asked.update(cx, |market, cx| {
                    window.last_input_was_keyboard() && market.leaves_form(window, cx)
                })
            })
            .child(market.clone())
    });
    search.update(cx, |search, cx| search.focus(window, cx));
}

impl Render for Market {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The first of what was typed, not of what was there before it.
        if self.opens_first
            && let Some((search, found)) = &self.found
            && search.typed == self.typed(cx)
        {
            self.opens_first = false;
            if let Some(first) = found.cards.first().cloned() {
                let view = cx.weak_entity();
                window.defer(cx, move |window, cx| {
                    _ = view.update(cx, |this, cx| this.open(&first, window, cx));
                });
            }
        }
        let p = Palette::of(cx);
        let width = f32::from(dialog_width(window, WIDTH));
        let is_slim = width < SLIM;
        let side = if width < ROOMY { SIDE_CLOSE } else { SIDE };
        let page = width - 2. * EDGE - if is_slim { 0. } else { side };
        let said = |words: String| {
            div()
                .debug_selector(|| "market status".into())
                .flex_none()
                .px(px(INSET))
                .pb(px(8.))
                .text_size(px(12.5))
                .text_color(p.muted_foreground)
                .child(words)
        };
        let removed = self.removed.as_ref().map(|(repo, _)| {
            h_flex()
                .flex_none()
                .px(px(INSET))
                .pb(px(8.))
                .gap(px(8.))
                .items_center()
                .text_size(px(12.5))
                .text_color(p.muted_foreground)
                .child(format!("Removed the marketplace {}", called(repo)))
                .child(
                    Button::new("undo-marketplace")
                        .debug_selector(|| "undo marketplace".into())
                        .cursor_pointer()
                        .ghost()
                        .small()
                        .label("Undo")
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
        });
        let form = self.form.as_ref().map(|form| self.form(form, &p, cx));
        let cards = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.title(&p))
            .children(form)
            .children(removed)
            .children(self.status().map(said))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pt(px(4.))
                    .pb(px(4.))
                    .child(self.grid(page, cx)),
            );
        let side = match is_slim {
            true => self.on_top(&p, cx),
            false => self.side(side, &p, cx),
        };
        div()
            .debug_selector(|| "market".into())
            .relative()
            .w_full()
            // (What the dialog puts it into grows with it.)
            .h(height(window))
            .text_color(p.foreground)
            .key_context(KEY_CONTEXT)
            .child(ink::sheet(p.foreground, &p))
            .child(
                div()
                    .relative()
                    .size_full()
                    .p(px(EDGE))
                    .flex()
                    .when(is_slim, |d| d.flex_col())
                    .child(side)
                    .child(cards),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::listed;

    #[test]
    fn names_are_told_as_one_says_them() {
        let of =
            |names: &[&str]| listed(&names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
        assert_eq!(of(&["Codex"]), "Codex");
        assert_eq!(of(&["Codex", "Antigravity"]), "Codex and Antigravity");
        assert_eq!(of(&["A", "B", "C"]), "A, B and C");
    }
}
