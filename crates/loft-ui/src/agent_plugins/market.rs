// Changed for Aere Agents: new here.
//! "Marketplace" in Settings ▸ Plugins & Skills: what the marketplaces of the agent that is picked have, as cards. OpenCode has none: there it
//! is the name of a package on npm, and what npm says of it before it is added.

use super::page::{Place, PluginsView, has_marketplace};
use super::plugin;
use crate::buttons::{self, Fits as _};
use crate::press::ClaimsPress as _;
use crate::project::market::{CARD_WIDTH, GAP, STEP, drawn};
use crate::project::{Asking, went_away};
use crate::settings::project_card::block;
use crate::store::request_in;
use crate::theme::Palette;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::project_kit::{called, on_a_line};
use loft_protocol::{
    AgentChange, AgentPackage, AgentPhase, AgentPluginAt, HarnessId, PluginCard, PluginsFound,
    Request, Response,
};

/// What an agent's marketplaces were asked.
#[derive(Clone, PartialEq, Eq)]
struct Sought {
    agent: HarnessId,
    typed: String,
}

/// OpenCode's: a package on npm.
struct Npm {
    name: Entity<InputState>,
    is_busy: bool,
    problem: Option<String>,
    found: Option<AgentPackage>,
    is_adding: bool,
}

/// What the page has of the marketplaces.
pub(super) struct Shelf {
    search: Entity<InputState>,
    typed: String,
    most: u32,
    found: Option<(Sought, PluginsFound)>,
    problem: Option<String>,
    asking: Asking,
    /// Return was pressed: the first of what was typed is opened, once it is known.
    opens_first: bool,
    /// Nothing was asked since the person came to it.
    is_new: bool,
    npm: Npm,
    _subs: [Subscription; 2],
}

impl Shelf {
    pub fn new(window: &mut Window, cx: &mut Context<PluginsView>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name on npm"));
        let subs = [
            cx.subscribe(&search, |this, search, event, cx| match event {
                // (Return says so too, with nothing changed.)
                InputEvent::Change => {
                    let typed = search.read(cx).value().trim().to_owned();
                    if typed != this.shelf.typed {
                        this.shelf.typed = typed;
                        this.shelf.starts_over();
                        this.asks_market(cx);
                    }
                }
                InputEvent::PressEnter { .. } if !this.shelf.typed.is_empty() => {
                    this.shelf.opens_first = true;
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe(&name, |this, _, event, cx| match event {
                InputEvent::PressEnter { .. } => this.finds_package(cx),
                InputEvent::Change => {
                    this.shelf.npm.problem = None;
                    cx.notify();
                }
                _ => {}
            }),
        ];
        Self {
            search,
            typed: String::new(),
            most: STEP,
            found: None,
            problem: None,
            asking: Asking::default(),
            opens_first: false,
            is_new: false,
            npm: Npm {
                name,
                is_busy: false,
                problem: None,
                found: None,
                is_adding: false,
            },
            _subs: subs,
        }
    }

    /// Something else is looked for: from the top.
    pub fn starts_over(&mut self) {
        (self.most, self.opens_first, self.problem) = (STEP, false, None);
    }

    /// The person left before the first one was there.
    pub fn forgets_return(&mut self) {
        self.opens_first = false;
    }

    /// The person comes to it: what they added in a terminal meanwhile is there, too.
    pub fn opens(&mut self) {
        self.is_new = true;
    }

    fn cards(&self, agent: &HarnessId) -> Option<&PluginsFound> {
        let found = self.found.as_ref();
        let found = found.filter(|(sought, _)| sought.agent == *agent);
        found.map(|(_, found)| found)
    }
}

impl PluginsView {
    /// The marketplaces said something new, or something else is looked for.
    pub(super) fn asks_market(&mut self, cx: &mut Context<Self>) {
        let agent = self.agent(cx);
        if self.place != Place::Market || !has_marketplace(&agent) || !self.shelf.asking.begins() {
            return;
        }
        let sought = Sought {
            agent,
            typed: self.shelf.typed.clone(),
        };
        let request = Request::FindAgentPlugins {
            agent: sought.agent.clone(),
            typed: sought.typed.clone(),
            most: self.shelf.most,
            opens: std::mem::take(&mut self.shelf.is_new),
        };
        request_in(&self.store.clone(), request, cx, move |this, answer, cx| {
            match answer {
                Ok(Response::PluginsFound { found }) => {
                    (this.shelf.found, this.shelf.problem) = (Some((sought, found)), None);
                }
                Ok(_) => {}
                // It asks again by itself when the engine is back.
                Err(err) if went_away(&this.store, &err, cx) => {}
                Err(err) if sought.agent == this.agent(cx) => {
                    this.shelf.problem = Some(on_a_line(&err.message));
                }
                Err(_) => {}
            }
            if this.shelf.asking.ends() {
                this.asks_market(cx);
            }
            cx.notify();
        });
    }

    fn opens_card(&mut self, card: &PluginCard, cx: &mut Context<Self>) {
        let first = plugin::First {
            name: card.name.clone(),
            logo: card.logo.clone(),
            about: card.description.clone(),
        };
        let id = card.id.clone();
        let agent = Some(self.agent(cx));
        self.opens_plugin(AgentPluginAt::Card { id, agent }, first, cx);
    }

    // -- npm ----------------------------------------------------------------

    fn finds_package(&mut self, cx: &mut Context<Self>) {
        let npm = &mut self.shelf.npm;
        let name = npm.name.read(cx).value().trim().to_owned();
        if npm.is_busy || npm.is_adding {
            return;
        }
        (npm.is_busy, npm.problem) = (true, None);
        cx.notify();
        let request = Request::FindAgentPackage { name };
        request_in(&self.store.clone(), request, cx, |this, answer, cx| {
            let npm = &mut this.shelf.npm;
            npm.is_busy = false;
            match answer {
                Ok(Response::AgentPackage { package }) => npm.found = Some(package),
                Ok(_) => {}
                Err(err) if went_away(&this.store, &err, cx) => {}
                Err(err) => npm.problem = Some(on_a_line(&err.message)),
            }
            cx.notify();
        });
    }

    fn adds_package(&mut self, id: String, cx: &mut Context<Self>) {
        let npm = &mut self.shelf.npm;
        if std::mem::replace(&mut npm.is_adding, true) {
            return;
        }
        npm.problem = None;
        cx.notify();
        let (view, agent) = (cx.weak_entity(), HarnessId(HarnessId::OPENCODE.into()));
        self.board.update(cx, |board, cx| {
            let change = AgentChange::AddPackage { id };
            board.change(&agent, change, cx, move |done, cx| {
                _ = view.update(cx, |this, cx| {
                    this.shelf.npm.is_adding = false;
                    this.shelf.npm.problem = done.err().filter(|why| !why.is_empty());
                    cx.notify();
                });
            });
        });
    }

    // -- how it looks -------------------------------------------------------

    pub(super) fn search_field(&self) -> AnyElement {
        div()
            .debug_selector(|| "search agent plugins".into())
            .w(px(220.))
            // (In the title bar: a press in it doesn't move the window.)
            .claims_press()
            .child(Input::new(&self.shelf.search).small())
            .into_any_element()
    }

    fn market_status(&self, agent: &HarnessId, cx: &App) -> Option<String> {
        let name = self.name_of(agent, cx);
        if let Some(problem) = &self.shelf.problem {
            return Some(problem.clone());
        }
        match self.board.read(cx).phase(agent) {
            AgentPhase::Off => return Some(format!("{name} is off.")),
            AgentPhase::Missing => {
                return Some(format!(
                    "{name} isn’t on {}.",
                    crate::settings::agent_row::HERE
                ));
            }
            _ => {}
        }
        let reading = || format!("Reading {name}’s marketplace…");
        let Some(found) = self.shelf.cards(agent) else {
            return Some(reading());
        };
        if !found.cards.is_empty() {
            return None;
        }
        Some(match (found.is_loading, found.is_empty) {
            (true, _) => reading(),
            (_, true) => {
                "Aere couldn’t read the marketplaces. Check your connection, then open this again."
                    .into()
            }
            _ if self.shelf.typed.is_empty() => "Nothing here right now.".into(),
            _ => "Nothing here by that name.".into(),
        })
    }

    fn grid(
        &self,
        found: &PluginsFound,
        width: f32,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let across = (((width + GAP) / (CARD_WIDTH + GAP)) as usize).max(1);
        let side = ((width - (across - 1) as f32 * GAP) / across as f32).floor();
        let store = self.store.clone();
        let cards = found.cards.iter().map(|card| {
            let opens = card.clone();
            drawn(card, (&store, None), side, p, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.opens_card(&opens, cx)))
        });
        let cards: Vec<_> = cards.collect();
        let has_more = found.count as usize > found.cards.len();
        let more = has_more.then(|| {
            let more = buttons::bare("more-agent-plugins")
                .debug_selector(|| "more agent plugins".into())
                .label("Show more")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.shelf.most += STEP;
                    this.asks_market(cx);
                }));
            h_flex().w_full().justify_center().child(more)
        });
        v_flex()
            .w_full()
            .gap(px(12.))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_start()
                    .gap(px(GAP))
                    .children(cards),
            )
            .children(more)
            .into_any_element()
    }

    fn package(&self, package: &AgentPackage, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let opencode = HarnessId(HarnessId::OPENCODE.into());
        let has = self.board.read(cx).has(&opencode);
        let mut plugins = has.into_iter().flat_map(|has| &has.plugins);
        let is_there = plugins.any(|plugin| plugin.slug == package.name);
        let is_adding = self.shelf.npm.is_adding;
        let maker = package.maker.as_deref().map(called);
        let by = maker
            .map(|maker| format!("By {maker} · "))
            .unwrap_or_default();
        let by = format!("{by}Version {}", called(&package.version));
        let summary = on_a_line(&package.summary);
        let id = package.id.clone();
        let add = buttons::main("add-package")
            .on_row()
            .debug_selector(|| "add package".into())
            .label(match (is_there, is_adding) {
                (true, _) => "Added",
                (_, true) => "Adding…",
                _ => "Add to OpenCode",
            })
            .disabled(is_there || is_adding)
            .on_click(cx.listener(move |this, _, _, cx| this.adds_package(id.clone(), cx)));
        let quiet = |words: String| div().text_color(p.muted_foreground).child(words);
        h_flex()
            .debug_selector(|| "package".into())
            .p(px(13.))
            .gap(px(14.))
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(called(&package.name)),
                    )
                    .when(!summary.is_empty(), |d| d.child(quiet(summary)))
                    .child(quiet(by))
                    .child(
                        div()
                            .text_color(p.warning)
                            .child("Runs its own code in every OpenCode chat."),
                    ),
            )
            .child(div().flex_none().child(add))
            .into_any_element()
    }

    fn npm(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let npm = &self.shelf.npm;
        let problem = npm.problem.as_ref().map(|why| {
            div()
                .debug_selector(|| "npm problem".into())
                .text_size(px(12.))
                .text_color(p.warning)
                .child(why.clone())
        });
        let find = buttons::main("find-package")
            .on_row()
            .debug_selector(|| "find package".into())
            .label("Find")
            .disabled(npm.is_busy)
            .on_click(cx.listener(|this, _, _, cx| this.finds_package(cx)));
        let form = v_flex()
            .p(px(13.))
            .gap(px(8.))
            .child(
                div()
                    .debug_selector(|| "name on npm".into())
                    .child(Input::new(&npm.name).disabled(npm.is_busy)),
            )
            .children(problem)
            .child(h_flex().justify_end().child(find));
        let found = npm.found.as_ref();
        let found = found.map(|package| self.package(package, p, cx));
        let rows = [form.into_any_element()].into_iter().chain(found);
        block("", rows.collect(), p)
    }

    pub(super) fn market(
        &mut self,
        (width, narrow): (f32, bool),
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let agent = self.agent(cx);
        // The first of what was typed, not of what was there before it.
        if self.shelf.opens_first
            && let Some((sought, found)) = &self.shelf.found
            && sought.typed == self.shelf.typed
            && sought.agent == agent
        {
            self.shelf.opens_first = false;
            if let Some(first) = found.cards.first().cloned() {
                let view = cx.weak_entity();
                window.defer(cx, move |_, cx| {
                    _ = view.update(cx, |this, cx| this.opens_card(&first, cx));
                });
            }
        }
        let page = v_flex()
            .w_full()
            .gap(px(14.))
            .child(self.agents(narrow, p, cx));
        if !has_marketplace(&agent) {
            return page.child(self.npm(p, cx)).into_any_element();
        }
        let status = self.market_status(&agent, cx).map(|words| {
            div()
                .debug_selector(|| "agent market status".into())
                .text_size(px(12.5))
                .text_color(p.muted_foreground)
                .child(words)
        });
        let grid = self.shelf.cards(&agent);
        let grid = grid.map(|found| self.grid(found, width, p, cx));
        page.children(status).children(grid).into_any_element()
    }
}
