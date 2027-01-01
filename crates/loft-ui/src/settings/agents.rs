// Changed for Aere Agents.
//! Settings → Agents: how it stands with every agent (`agent_row.rs`), the
//! person's own keys (`agent_keys.rs`), and what agents may do. An agent has
//! a page of its own for the rest: its model and effort for new threads, how
//! it runs (binary, arguments, environment) and which of its models the
//! pickers offer.

use super::agent_keys::KeysView;
use super::agent_row::RowEvent;
use super::look::{self, stacked};
use super::project_memory::MemoryPage;
use super::{Section, SettingsView};
use crate::agent_setup::AgentCard;
use crate::buttons::{self, Fits as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, prelude::FluentBuilder as _, px,
};
use loft_config::{HarnessConfig, SettingValue};
use loft_protocol::project_models::{Seat, automatic, has_automatic, offered, without_notes};
use loft_protocol::{HarnessId, ModelInfo};

pub(super) const AGENTS: [(&str, &str); 6] = [
    (HarnessId::CLAUDE, "Claude Code"),
    (HarnessId::CODEX, "Codex"),
    (HarnessId::ANTIGRAVITY, "Antigravity"),
    (HarnessId::COPILOT, "GitHub Copilot"),
    (HarnessId::OPENCODE, "OpenCode"),
    (HarnessId::KIRO, "Kiro"),
];

/// The page, and the fields of the agent whose own page is open.
pub(super) struct AgentsPage {
    /// Whose page is open instead of all of them.
    pub(super) open: Option<&'static str>,
    selected: &'static str,
    rows: Vec<(Entity<AgentCard>, Subscription)>,
    keys: Option<Entity<KeysView>>,
    /// The window comes to the front.
    comes_back: Option<Subscription>,
    /// "More" is open.
    shows_more: bool,
    /// What the chats outside projects remember, and whether it is unfolded. It outlives the page: something may be begun in it.
    notes: Option<Entity<MemoryPage>>,
    shows_notes: bool,
    built_for: Option<&'static str>,
    path: Option<Entity<InputState>>,
    args: Option<Entity<InputState>>,
    env: Vec<(Entity<InputState>, Entity<InputState>)>,
}

impl AgentsPage {
    pub(super) fn new() -> Self {
        Self {
            open: None,
            selected: HarnessId::CLAUDE,
            rows: Vec::new(),
            keys: None,
            comes_back: None,
            shows_more: false,
            notes: None,
            shows_notes: false,
            built_for: None,
            path: None,
            args: None,
            env: Vec::new(),
        }
    }
}

/// `codex-cli 0.167.0` → `0.167.0`; `2.1.319 (Claude Code)` → `2.1.319`.
pub(crate) fn short_version(v: &str) -> Option<String> {
    v.split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_owned)
}

/// What a program said of itself, to go on after.
pub(crate) fn sentence(said: &str) -> String {
    let said = said.trim();
    match said.ends_with(['.', '!', '?']) {
        true => said.to_owned(),
        false => format!("{said}."),
    }
}

/// What the person is told once `name` was updated, and whether that is an
/// error. Open chats move to the new version by themselves.
pub(crate) fn said_after_update(
    name: &str,
    status: &loft_protocol::HarnessStatus,
    is_at_work: bool,
) -> (String, bool) {
    if let Some(why) = status.error.as_deref() {
        let why = sentence(why);
        let said = format!(
            "The new version of {name} doesn't start: {why} Open chats stay on the one before."
        );
        return (said, true);
    }
    let version = status.version.as_deref();
    let version = version.map(|v| short_version(v).unwrap_or(v.to_owned()));
    let version = version.map_or(String::new(), |v| format!(" to v{v}"));
    let rest = match is_at_work {
        true => ". Chats at work move to it when they're done.",
        false => "",
    };
    (format!("{name} updated{version}{rest}"), false)
}

fn agent_config(config: &loft_config::Config, id: &str) -> HarnessConfig {
    match id {
        HarnessId::CODEX => config.harness.codex.clone(),
        HarnessId::OPENCODE => config.harness.opencode.clone(),
        HarnessId::ANTIGRAVITY => config.harness.antigravity.clone(),
        HarnessId::KIRO => config.harness.kiro.clone(),
        HarnessId::COPILOT => config.harness.copilot.clone(),
        _ => config.harness.claude.clone(),
    }
}

fn role_model_key(seat: Seat) -> &'static str {
    match seat {
        Seat::Coordinator => "coordinator_model",
        Seat::Threads => "threads_model",
    }
}

fn role_effort_key(seat: Seat) -> &'static str {
    match seat {
        Seat::Coordinator => "coordinator_effort",
        Seat::Threads => "threads_effort",
    }
}

fn role_model_value(cfg: &HarnessConfig, seat: Seat) -> Option<&str> {
    match seat {
        Seat::Coordinator => cfg.coordinator_model.as_deref(),
        Seat::Threads => cfg.threads_model.as_deref(),
    }
}

fn role_effort_value(cfg: &HarnessConfig, seat: Seat) -> Option<&str> {
    match seat {
        Seat::Coordinator => cfg.coordinator_effort.as_deref(),
        Seat::Threads => cfg.threads_effort.as_deref(),
    }
}

/// Keeps `effort` only when `model` advertises that exact live effort value.
fn reconciled_effort(effort: Option<&str>, model: Option<&ModelInfo>) -> Option<String> {
    let effort = effort.filter(|e| !e.is_empty() && *e != "auto")?;
    let model = model?;
    model
        .efforts
        .iter()
        .any(|e| e == effort)
        .then(|| effort.to_owned())
}

/// Groups live models by their advertised `group` label, sorting `OpenCode Go` above `Free`
/// above remaining groups while preserving the harness's order within each group.
fn grouped_models(models: &[ModelInfo]) -> Vec<(Option<String>, Vec<&ModelInfo>)> {
    let mut groups: Vec<(Option<String>, Vec<&ModelInfo>)> = Vec::new();
    for model in models {
        let key = model
            .group
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(str::to_owned);
        if let Some((_, list)) = groups.iter_mut().find(|(g, _)| *g == key) {
            list.push(model);
        } else {
            groups.push((key, vec![model]));
        }
    }
    let rank = |group: &Option<String>| match group.as_deref() {
        Some(g) if g.eq_ignore_ascii_case("OpenCode Go") => 0u8,
        Some(g) if g.eq_ignore_ascii_case("Free") => 1u8,
        Some(_) => 2u8,
        None => 3u8,
    };
    groups.sort_by_key(|(group, _)| rank(group));
    groups
}

/// Concise label for a model pop-up button (adds `Go ·` prefix for OpenCode Go models).
fn role_model_button_label(
    seat: Seat,
    id: &str,
    name: &str,
    models: &[ModelInfo],
    picked: Option<&str>,
) -> String {
    let harness = HarnessId(id.into());
    if models.is_empty() {
        return match picked {
            Some(value) => value.to_owned(),
            None if has_automatic(&harness) => "Automatic".to_owned(),
            None => format!("{name}\u{2019}s own"),
        };
    }
    let chosen = picked
        .and_then(|value| offered(models, value))
        .or_else(|| automatic(seat, &harness, models));
    let Some(model) = chosen else {
        return format!("{name}\u{2019}s own");
    };
    let short = without_notes(&model.display_name);
    let is_go = super::project_models::is_go_model(model);
    if is_go {
        format!("Go \u{b7} {short}")
    } else {
        short
    }
}

/// Resolves the effective live `ModelInfo` for a role (explicit pick if still offered, else
/// `automatic`, else the harness's default model).
fn effective_role_model<'a>(
    seat: Seat,
    id: &str,
    models: &'a [ModelInfo],
    picked: Option<&str>,
) -> Option<&'a ModelInfo> {
    let harness = HarnessId(id.into());
    picked
        .and_then(|value| offered(models, value))
        .or_else(|| automatic(seat, &harness, models))
        .or_else(|| models.iter().find(|m| m.is_default))
}

/// Split launch arguments like a shell would (quotes group words).
fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => quote = Some(c),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.contains(char::is_whitespace) {
                format!("\"{a}\"")
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A mode in a menu: what it is called, and under that what it comes to.
fn mode_item(name: SharedString, what: SharedString, p: &Palette) -> AnyElement {
    v_flex()
        .id("mode")
        .reads(name.clone())
        .py(px(3.))
        .max_w(px(300.))
        .child(name)
        .when(!what.is_empty(), |d| {
            d.aria_description(what.clone()).child(
                div()
                    .text_size(px(11.))
                    .text_color(p.muted_foreground)
                    .child(what),
            )
        })
        .into_any_element()
}

impl SettingsView {
    fn agent_key(&self, field: &'static str) -> [&'static str; 3] {
        ["harness", self.agents.selected, field]
    }

    /// Text fields for the selected agent (built once per selection).
    fn ensure_agent_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.agents.selected;
        if self.agents.built_for == Some(id) {
            return;
        }
        let h = agent_config(&self.config, id);
        let text_field = |this: &mut Self,
                          value: String,
                          placeholder: &'static str,
                          window: &mut Window,
                          cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(placeholder);
                s.set_value(value, window, cx);
                let _ = this;
                s
            })
        };
        let path_value = if h.path == "auto" {
            String::new()
        } else {
            h.path.clone()
        };
        let path = text_field(self, path_value, "auto (login-shell PATH)", window, cx);
        // (The field may hear that it was left when another agent's page is there already.)
        let is_shown = move |this: &Self| this.agents.selected == id;
        self._subs.push(
            cx.subscribe_in(&path, window, move |this, state, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    && is_shown(this)
                {
                    this.save_path(&state.read(cx).value(), cx);
                }
            }),
        );
        let args = text_field(self, join_args(&h.extra_args), "none", window, cx);
        self._subs.push(
            cx.subscribe_in(&args, window, move |this, state, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                    && is_shown(this)
                {
                    this.save_args(&state.read(cx).value(), cx);
                }
            }),
        );
        let mut env = Vec::new();
        for (k, v) in &h.env {
            env.push(self.env_row(k.clone(), v.clone(), window, cx));
        }
        self.agents.path = Some(path);
        self.agents.args = Some(args);
        self.agents.env = env;
        self.agents.built_for = Some(id);
    }

    fn env_row(
        &mut self,
        key: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        let k = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("NAME");
            s.set_value(key, window, cx);
            s
        });
        let v = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("value");
            s.set_value(value, window, cx);
            s
        });
        for input in [&k, &v] {
            self._subs
                .push(cx.subscribe_in(input, window, |this, state, event, _, cx| {
                    // (One that lost the keys because its page went is none of the page there now.)
                    let mut rows = this.agents.env.iter();
                    let is_here = rows.any(|(k, v)| k == state || v == state);
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) && is_here
                    {
                        this.save_env(cx);
                    }
                }));
        }
        (k, v)
    }

    /// Whether it is kept now, as with those below.
    fn save_path(&mut self, typed: &str, cx: &mut Context<Self>) -> bool {
        let value = match typed.trim() {
            "" => "auto".to_owned(),
            path => path.to_owned(),
        };
        let key = self.agent_key("path");
        value == agent_config(&self.config, self.agents.selected).path
            || self.write(&key, SettingValue::Str(value), true, cx)
    }

    fn save_args(&mut self, typed: &str, cx: &mut Context<Self>) -> bool {
        let list = split_args(typed);
        let key = self.agent_key("extra_args");
        list == agent_config(&self.config, self.agents.selected).extra_args
            || self.write(&key, SettingValue::List(list), true, cx)
    }

    /// Where its program is and what it is started with, on an agent's own page.
    #[cfg(test)]
    pub(crate) fn agent_fields(&self) -> [Entity<InputState>; 2] {
        [&self.agents.path, &self.agents.args].map(|it| it.clone().unwrap())
    }

    #[cfg(test)]
    pub(crate) fn agent_variable(&self) -> Entity<InputState> {
        self.agents.env[0].1.clone()
    }

    /// The window goes while something is typed in one of an agent's fields. (Never what is typed for a key.) `Err`: what couldn't be kept.
    pub(super) fn saves_agent_typed(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        use gpui_kit::Focusable as _;
        let has_keys = |input: &Entity<InputState>, cx: &gpui_kit::App| {
            input
                .focus_handle(cx)
                .is_focused(window)
                .then(|| input.read(cx).value())
        };
        let path = self.agents.path.as_ref().and_then(|it| has_keys(it, cx));
        let args = self.agents.args.as_ref().and_then(|it| has_keys(it, cx));
        let is_env = (self.agents.env.iter())
            .flat_map(|(name, value)| [name, value])
            .any(|it| has_keys(it, cx).is_some());
        let (is_kept, typed) = if let Some(path) = path {
            (self.save_path(&path, cx), path.to_string())
        } else if let Some(args) = args {
            (self.save_args(&args, cx), args.to_string())
        } else {
            (!is_env || self.save_env(cx), String::new())
        };
        if is_kept { Ok(()) } else { Err(typed) }
    }

    /// Few have Kiro: it is under "More" until it is there.
    fn is_usual(id: &str, store: &crate::AppStore) -> bool {
        let status = store.harness_status.get(&HarnessId(id.into()));
        id != HarnessId::KIRO || status.is_some_and(|it| it.installed)
    }

    /// The list shows this one, wherever it is in it.
    pub(super) fn shows_agent(&mut self, name: &str, cx: &gpui_kit::App) {
        let agent = AGENTS.iter().find(|(_, it)| *it == name);
        self.agents.shows_more |=
            agent.is_some_and(|(id, _)| !Self::is_usual(id, self.store.read(cx)));
    }

    fn save_env(&mut self, cx: &mut Context<Self>) -> bool {
        let pairs: Vec<(String, String)> = self
            .agents
            .env
            .iter()
            .map(|(k, v)| {
                (
                    k.read(cx).value().trim().to_owned(),
                    v.read(cx).value().to_string(),
                )
            })
            .filter(|(k, _)| !k.is_empty())
            .collect();
        let current: Vec<(String, String)> = agent_config(&self.config, self.agents.selected)
            .env
            .into_iter()
            .collect();
        let mut sorted = pairs.clone();
        sorted.sort();
        if sorted == current {
            return true;
        }
        let key = self.agent_key("env");
        let value = if pairs.is_empty() {
            SettingValue::Unset
        } else {
            SettingValue::Map(pairs)
        };
        self.write(&key, value, true, cx)
    }

    /// Another section is shown: what was begun here is given up.
    pub(super) fn leaves_agents(&mut self) {
        if !self.agents.rows.is_empty() {
            self.agents = AgentsPage {
                shows_more: self.agents.shows_more,
                notes: self.agents.notes.take(),
                shows_notes: self.agents.shows_notes,
                ..AgentsPage::new()
            };
        }
    }

    /// The rows and the keys, as the page opens. They look how things stand.
    fn ensure_agent_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.agents.rows.is_empty() {
            return;
        }
        for (id, _) in AGENTS {
            let row = cx.new(|cx| AgentCard::new(&self.store, HarnessId(id.into()), true, cx));
            let follows =
                cx.subscribe_in(
                    &row,
                    window,
                    move |this, _, event, window, cx| match event {
                        RowEvent::More => {
                            this.opens_agent(id, window, cx);
                        }
                        RowEvent::Plugins => {
                            let store = this.store.clone();
                            let agent = HarnessId(id.into());
                            let board = crate::agent_plugins::of(&store, cx);
                            board.update(cx, |board, _| board.agent = agent);
                            this.plugins = None;
                            this.goes(Section::Plugins, window, cx);
                        }
                        RowEvent::Turn(on) => {
                            let value = match on {
                                true => SettingValue::Unset,
                                false => SettingValue::Bool(false),
                            };
                            this.write(&["harness", id, "enabled"], value, false, cx);
                        }
                    },
                );
            self.agents.rows.push((row, follows));
        }
        // (A browser neither sees nor changes them.)
        if !crate::host::IS_WEB {
            self.agents.keys = Some(cx.new(|cx| KeysView::new(&self.store, cx)));
        }
        self.agents.comes_back = Some(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.looks_at_agents(cx);
            }
        }));
        let here = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = here.update(cx, |this, cx| this.looks_at_agents(cx));
        });
    }

    /// Somebody looks at the page. An agent may have been signed in to elsewhere meanwhile, or got a key from a phone.
    fn looks_at_agents(&mut self, cx: &mut Context<Self>) {
        if let Some(keys) = &self.agents.keys {
            keys.update(cx, |keys, cx| keys.looks(cx));
        }
        self.store.update(cx, |store, cx| {
            for (id, _) in AGENTS {
                let agent = HarnessId(id.into());
                store.ask_accounts(&agent, false, cx);
                let status = store.harness_status.get(&agent);
                let is_out = |status: &loft_protocol::HarnessStatus| {
                    status.installed && !crate::agent_setup::is_ready(status, &agent)
                };
                let is_out = status.is_some_and(is_out);
                let has_models = status.is_some_and(|it| it.installed && it.error.is_none());
                if is_out {
                    store.probe_harness(agent.clone(), cx);
                }
                // (What its new chats can start in comes with its models.)
                if has_models {
                    store.ensure_models(agent, cx);
                }
            }
        });
    }

    fn opens_agent(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.goes_to((Section::Agents, Some(id)), window, cx);
    }

    pub(super) fn agents_page(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_agent_rows(window, cx);
        if let Some(id) = self.agents.open {
            self.agents.selected = id;
            return self.agent_page(p, window, cx);
        }
        let store = self.store.read(cx);
        let said = store.agent_setups.said.clone();
        let is_usual = |card: &AgentCard| Self::is_usual(card.agent().as_str(), store);
        let (usual, others): (Vec<_>, Vec<_>) = (self.agents.rows.iter())
            .map(|(card, _)| card.clone())
            .partition(|card| is_usual(card.read(cx)));
        let lit = |card: Entity<AgentCard>| {
            let id = card.read(cx).agent().clone();
            let name = AGENTS.iter().find(|(agent, _)| *agent == id.as_str());
            self.lit(
                name.map_or("", |(_, name)| name),
                card.into_any_element(),
                p,
            )
        };
        let usual: Vec<_> = usual.into_iter().map(lit).collect();
        let others: Vec<_> = others.into_iter().map(lit).collect();
        let check = buttons::flat("agents-check", cx)
            .label("Check again")
            .debug_selector(|| "agents-check".into())
            .on_click(cx.listener(|this, _, _, cx| {
                for (row, _) in &this.agents.rows {
                    row.update(cx, |row, cx| row.looks_again(cx));
                }
                if let Some(keys) = &this.agents.keys {
                    keys.update(cx, |keys, cx| keys.looks(cx));
                }
            }));
        let agents = v_flex()
            .children(usual)
            .children(self.custom_agents(p, cx))
            .children(said.map(|said| {
                let said = div().pt(px(6.)).pb_1().text_size(px(12.)).child(said);
                crate::agent_setup::opens("agents-said", said.into_any_element())
            }));
        let shows_more = self.agents.shows_more;
        let more = buttons::flat("agents-more", cx)
            .label(if shows_more { "Hide" } else { "Show" })
            .debug_selector(|| "agents-more".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.agents.shows_more ^= true;
                cx.notify();
            }));
        let under_more = v_flex()
            .children(others)
            .children(self.add_custom_agent(p, cx));
        let mut page = (self.boxes(p).part("Your agents"))
            .beside(check)
            .child(agents.py(px(6.)));
        if let Some(keys) = self.agents.keys.clone() {
            page = page
                .part("Your own keys")
                .child(div().py(px(14.)).child(keys));
        }
        let starts = self.starting_agents(cx);
        if !starts.is_empty() {
            let rows = starts.into_iter().map(|it| self.starts_in_row(it, p, cx));
            page = page
                .part("New chats start in")
                .children(rows.collect::<Vec<_>>());
        }
        let defaults_agents = self.default_model_agents(cx);
        if !defaults_agents.is_empty() {
            let rows = defaults_agents
                .into_iter()
                .map(|it| self.project_defaults_row(it, p, cx));
            page = page
                .part("Project defaults")
                .children(rows.collect::<Vec<_>>());
        }
        self.ensure_notes(window, cx);
        let notes = self.agents.notes.clone();
        let notes = notes.filter(|_| self.agents.shows_notes);
        page = page
            .part("What agents can do")
            .child(self.remembers_row(p, cx))
            .child(self.answers_row(p, cx));
        if let Some(notes) = notes {
            let notes = crate::agent_setup::opens("chats-notes", notes.into_any_element());
            page = page.part("Notes").under(notes);
        }
        page.part("")
            .child(look::row("More", "", more.into_any_element(), p))
            .children(shows_more.then(|| {
                crate::agent_setup::opens("agents-under-more", under_more.into_any_element())
            }))
            .into_any_element()
    }

    /// The agents that new chats can be told to start in one way or the other with: those that have said which ways they have. Without
    /// any, all that are here stand there.
    fn starting_agents(&self, cx: &gpui_kit::App) -> Vec<(&'static str, &'static str)> {
        let store = self.store.read(cx);
        let status = |id: &str| store.harness_status.get(&HarnessId(id.into()));
        let is_here = |id: &str| status(id).is_some_and(|it| it.installed);
        let has_said = |id: &str| {
            let modes = store.modes.get(&HarnessId(id.into()));
            is_here(id) && modes.is_some_and(|modes| !modes.is_empty())
        };
        let agents = |is_one: &dyn Fn(&str) -> bool| -> Vec<_> {
            AGENTS.into_iter().filter(|(id, _)| is_one(id)).collect()
        };
        match agents(&has_said) {
            none if none.is_empty() => agents(&is_here),
            some => some,
        }
    }

    /// Installed, enabled agents eligible for global Coordinator / Threads defaults.
    fn default_model_agents(&self, cx: &gpui_kit::App) -> Vec<(&'static str, &'static str)> {
        let store = self.store.read(cx);
        AGENTS
            .into_iter()
            .filter(|(id, _)| {
                let status = store.harness_status.get(&HarnessId((*id).into()));
                status.is_some_and(|it| it.installed && it.error.is_none())
                    && agent_config(&self.config, id).enabled
            })
            .collect()
    }

    /// Global Coordinator & Threads visual role cards with live per-model effort pills
    /// (`a16` Option A, matching `aere-browser` PR 555 / `global-rust.html`).
    fn project_defaults_row(
        &self,
        (id, name): (&'static str, &'static str),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cfg = agent_config(&self.config, id);
        let models = self
            .store
            .read(cx)
            .models
            .get(&HarnessId(id.into()))
            .cloned()
            .unwrap_or_default();
        let view = cx.entity();
        let any_go = [Seat::Coordinator, Seat::Threads].into_iter().any(|seat| {
            effective_role_model(seat, id, &models, role_model_value(&cfg, seat))
                .is_some_and(super::project_models::is_go_model)
        });
        let has_override = cfg.coordinator_model.is_some()
            || cfg.coordinator_effort.is_some()
            || cfg.threads_model.is_some()
            || cfg.threads_effort.is_some();
        let reset = has_override.then(|| {
            let v = view.clone();
            buttons::flat(SharedString::from(format!("agents-default-{id}-reset")), cx)
                .low()
                .label("Reset")
                .accessibility_label(format!("Reset {name} defaults"))
                .on_click(move |_, _, cx| {
                    v.update(cx, |this, cx| {
                        for key in [
                            "coordinator_model",
                            "coordinator_effort",
                            "threads_model",
                            "threads_effort",
                        ] {
                            this.write(&["harness", id, key], SettingValue::Unset, true, cx);
                        }
                    });
                })
        });

        let role_card = |seat: Seat, role_title: &'static str, kicker: &'static str| {
            let role_slug = match seat {
                Seat::Coordinator => "coordinator",
                Seat::Threads => "threads",
            };
            let picked = role_model_value(&cfg, seat);
            let effective = effective_role_model(seat, id, &models, picked);
            let is_go = effective.is_some_and(super::project_models::is_go_model);
            let is_auto = picked.is_none() && has_automatic(&HarnessId(id.into()));
            let model_label = role_model_button_label(seat, id, name, &models, picked);
            let model_btn_id = SharedString::from(format!("agents-default-{id}-{role_slug}"));
            let models_for_menu = models.clone();
            let picked_owned = picked.map(str::to_owned);
            let effort_saved = role_effort_value(&cfg, seat).map(str::to_owned);
            let view_for_model = view.clone();
            let harness = HarnessId(id.into());
            let model_menu = buttons::pop_up(model_btn_id)
                .label(model_label)
                .accessibility_label(format!("{name} {role_title} model"))
                .disabled(models.is_empty() && picked.is_none())
                .dropdown_menu(move |mut menu, _, _| {
                    let auto_now = automatic(seat, &harness, &models_for_menu)
                        .map(|m| without_notes(&m.display_name));
                    let auto_label = if has_automatic(&harness) {
                        match auto_now {
                            Some(now) => format!("Automatic ({now})"),
                            None => "Automatic".to_owned(),
                        }
                    } else {
                        format!("Same as Other {name} Chats")
                    };
                    let valid_pick = picked_owned
                        .as_deref()
                        .filter(|v| offered(&models_for_menu, v).is_some());
                    let v = view_for_model.clone();
                    let eff_saved = effort_saved.clone();
                    let auto_efforts = automatic(seat, &harness, &models_for_menu)
                        .or_else(|| models_for_menu.iter().find(|m| m.is_default))
                        .cloned();
                    menu = menu
                        .item(
                            PopupMenuItem::new(auto_label)
                                .checked(valid_pick.is_none())
                                .on_click(move |_, _, cx| {
                                    let keep_effort = reconciled_effort(
                                        eff_saved.as_deref(),
                                        auto_efforts.as_ref(),
                                    );
                                    v.update(cx, |this, cx| {
                                        this.write(
                                            &["harness", id, role_model_key(seat)],
                                            SettingValue::Unset,
                                            true,
                                            cx,
                                        );
                                        if eff_saved.is_some() && keep_effort.is_none() {
                                            this.write(
                                                &["harness", id, role_effort_key(seat)],
                                                SettingValue::Unset,
                                                true,
                                                cx,
                                            );
                                        }
                                    });
                                }),
                        )
                        .separator();
                    let groups = grouped_models(&models_for_menu);
                    let mut first_group = true;
                    for (group_title, items) in groups {
                        if !first_group {
                            menu = menu.separator();
                        }
                        first_group = false;
                        if let Some(title) = group_title {
                            menu = menu.label(title);
                        }
                        for model in items {
                            let model_id = model.id.clone();
                            let model_clone = model.clone();
                            let checked = valid_pick == Some(model.id.as_str());
                            let v = view_for_model.clone();
                            let eff_saved = effort_saved.clone();
                            menu = menu.item(
                                PopupMenuItem::new(model.display_name.clone())
                                    .checked(checked)
                                    .on_click(move |_, _, cx| {
                                        let keep_effort = reconciled_effort(
                                            eff_saved.as_deref(),
                                            Some(&model_clone),
                                        );
                                        let mid = model_id.clone();
                                        v.update(cx, |this, cx| {
                                            this.write(
                                                &["harness", id, role_model_key(seat)],
                                                SettingValue::Str(mid),
                                                true,
                                                cx,
                                            );
                                            if eff_saved.is_some() && keep_effort.is_none() {
                                                this.write(
                                                    &["harness", id, role_effort_key(seat)],
                                                    SettingValue::Unset,
                                                    true,
                                                    cx,
                                                );
                                            }
                                        });
                                    }),
                            );
                        }
                    }
                    menu
                });

            // Hide the inline effort bar completely when the selected model advertises no live efforts.
            let effort_bar = effective
                .filter(|model| !model.efforts.is_empty())
                .map(|model| {
                    let valid_effort =
                        reconciled_effort(role_effort_value(&cfg, seat), Some(model));
                    let mut options: Vec<(Option<String>, String)> =
                        vec![(None, "Default".to_owned())];
                    options.extend(model.efforts.iter().map(|e| {
                        (
                            Some(e.clone()),
                            crate::model_picker::effort_label(e).to_owned(),
                        )
                    }));
                    h_flex()
                        .w_full()
                        .p(px(2.))
                        .gap(px(2.))
                        .rounded(px(8.))
                        .bg(p.muted)
                        .border_1()
                        .border_color(p.border)
                        .children(options.into_iter().map(|(value, label)| {
                            let is_on = valid_effort == value;
                            let slug = value.as_deref().unwrap_or("default");
                            let btn_id = SharedString::from(format!(
                                "agents-default-{id}-{role_slug}-effort-{slug}"
                            ));
                            let accessible = format!("{name} {role_title} effort {label}");
                            let v = view.clone();
                            div()
                                .id(btn_id)
                                .flex_1()
                                .min_w_0()
                                .h(px(24.))
                                .px(px(6.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_weight(if is_on {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .cursor_pointer()
                                .when(is_on, |d| {
                                    d.bg(p.background).text_color(p.foreground).shadow_sm()
                                })
                                .when(!is_on, |d| {
                                    d.text_color(p.muted_foreground)
                                        .hover(|d| d.text_color(p.foreground))
                                })
                                .says(accessible)
                                .picked(is_on)
                                .child(div().truncate().child(label))
                                .on_click(move |_, _, cx| {
                                    let setting = match &value {
                                        Some(e) => SettingValue::Str(e.clone()),
                                        None => SettingValue::Unset,
                                    };
                                    v.update(cx, |this, cx| {
                                        this.write(
                                            &["harness", id, role_effort_key(seat)],
                                            setting,
                                            true,
                                            cx,
                                        );
                                    });
                                })
                        }))
                        .into_any_element()
                });

            v_flex()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .gap(px(8.))
                .rounded(px(9.))
                .border_1()
                .border_color(p.border)
                .bg(p.background)
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.muted_foreground)
                                .child(kicker),
                        )
                        .when(is_go, |d| d.child(super::project_models::go_badge(p)))
                        .when(is_auto && !is_go, |d| {
                            d.child(super::project_models::soft_tag("Auto", p))
                        }),
                )
                .child(div().w_full().min_w_0().child(model_menu))
                .children(effort_bar)
        };

        let cards = if self.narrow {
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(role_card(Seat::Coordinator, "Coordinator", "COORDINATOR"))
                .child(role_card(Seat::Threads, "Threads", "THREADS"))
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_stretch()
                .child(role_card(Seat::Coordinator, "Coordinator", "COORDINATOR"))
                .child(role_card(Seat::Threads, "Threads", "THREADS"))
                .into_any_element()
        };

        look::called(&format!("{name} project defaults"), "")
            .flex()
            .flex_col()
            .gap(px(10.))
            .my(px(5.))
            .p(px(12.))
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated)
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(crate::brand::agent_logo(id, px(22.), p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(super::selectable(name)),
                    )
                    .when(any_go, |d| d.child(super::project_models::go_badge(p)))
                    .children(reset),
            )
            .child(cards)
            .into_any_element()
    }

    /// "New chats start in", for one of them: a mode of its own.
    fn starts_in_row(
        &self,
        (id, name): (&'static str, &'static str),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let modes = (self.store.read(cx).modes.get(&HarnessId(id.into()))).cloned();
        let modes = modes.unwrap_or_default();
        let set = agent_config(&self.config, id).default_permission_mode;
        let set = crate::store::usual_mode(set.as_ref().unwrap_or(&self.config.threads.start_in));
        let now = crate::mode_menu::usuals(&modes, set);
        let label = match now.iter().find(|it| it.is_on) {
            Some(it) => it.name.clone(),
            None => crate::workspace::mode_label(set).into(),
        };
        let said = format!("New {name} chats start in: {label}");
        let view = cx.entity();
        let picks = buttons::pop_up(SharedString::from(format!("agents-start-in-{id}")))
            .label(label)
            .disabled(now.is_empty())
            .debug_selector(move || format!("agents-start-in-{id}"))
            .dropdown_menu(move |menu, _, _| {
                let all = crate::mode_menu::usuals(&modes, set);
                let last = all.len().saturating_sub(1);
                (all.into_iter().enumerate()).fold(menu, |menu, (ix, it)| {
                    let (view, level) = (view.clone(), it.level);
                    let menu = if ix == last { menu.separator() } else { menu };
                    let item = PopupMenuItem::element(move |_, cx| {
                        mode_item(it.name.clone(), it.what.clone(), &Palette::of(cx))
                    });
                    menu.item(item.checked(it.is_on).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            let key = ["harness", id, "default_permission_mode"];
                            this.write(&key, crate::store::usual_mode_setting(level), true, cx);
                        });
                    }))
                })
            });
        let picks = div().debug_selector(move || said).child(picks);
        look::called(&format!("New {name} chats start in"), "")
            .flex()
            .min_h(px(42.))
            .gap(px(10.))
            .items_center()
            .child(crate::brand::agent_logo(id, px(20.), p))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(super::selectable(name)),
            )
            .child(div().flex_none().child(picks))
            .into_any_element()
    }

    fn answers_row(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let answers = Switch::new("agents-answer-others")
            .accessibility_label("Answer your other projects")
            .checked(self.config.projects.answer_others)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                // (A no is kept too: who gave it isn't told of the switch again.)
                let value = SettingValue::Bool(*on);
                this.write(&["projects", "answer_others"], value, true, cx);
            }));
        let answers = div()
            .debug_selector(|| "agents-answer-others".into())
            .child(answers);
        let note = "Agents may answer without asking you first. They are told to still ask before sharing passwords or private details.";
        let answers = answers.into_any_element();
        self.toggle_row("Answer your other projects", note, answers, p)
    }

    /// Chats outside projects keep notes for the next ones.
    /// The notes of the chats outside projects, once there were any such chats.
    fn ensure_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let chats = store.read(cx).chats_projects().into_iter().next();
        if self.agents.notes.is_none()
            && let Some(chats) = chats
        {
            let notes = cx.new(|cx| MemoryPage::of_chats(store, chats, window, cx));
            // (How many there are stands on this page.)
            cx.observe(&notes, |_, _, cx| cx.notify()).detach();
            self.agents.notes = Some(notes);
        }
    }

    /// A note is begun there and the person wasn't told yet that it isn't saved: they are, and see it.
    pub(super) fn holds_note(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(notes) = self.agents.notes.clone() else {
            return false;
        };
        let holds = notes.update(cx, |notes, cx| {
            notes.holds("Not saved yet. Once more throws it away.", cx)
        });
        self.agents.shows_notes |= holds;
        holds
    }

    /// "3 notes ›", which unfolds them.
    fn notes_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.agents.notes.as_ref()?.read(cx).count(cx)?;
        let is_open = self.agents.shows_notes;
        let label = match (is_open, count) {
            (true, _) => "Hide notes".to_owned(),
            (false, 1) => "1 note ›".into(),
            (false, count) => format!("{count} notes ›"),
        };
        let button = buttons::flat("agents-notes", cx)
            .debug_selector(|| "agents-notes".into())
            .accessibility_label(label.trim_end_matches(" ›").to_owned())
            .label(label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.agents.shows_notes ^= true;
                cx.notify();
            }));
        Some(button.into_any_element())
    }

    fn remembers_row(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let remembers = Switch::new("threads-remember-chats")
            .accessibility_label("Remember across chats")
            .checked(self.config.threads.remember_chats)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                // On is the default.
                let value = match on {
                    true => SettingValue::Unset,
                    false => SettingValue::Bool(false),
                };
                this.write(&["threads", "remember_chats"], value, true, cx);
            }))
            .cursor_pointer();
        let ends = h_flex()
            .gap(px(12.))
            .items_center()
            .children(self.notes_button(cx))
            .child(remembers);
        self.toggle_row("Remember across chats", "", ends.into_any_element(), p)
    }

    /// The agents that the person added themselves.
    fn custom_agents(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let statuses = &self.store.read(cx).harness_status;
        let row = |custom: &loft_config::CustomAcpConfig| {
            let status = statuses.get(&HarnessId(custom.id.clone()));
            let name = match custom.name.trim() {
                "" => custom.id.clone(),
                name => name.to_owned(),
            };
            let words = match status {
                None => "Checking…".to_owned(),
                Some(status) if status.installed => "✓ Ready".to_owned(),
                Some(_) => format!("`{}` not found", custom.command),
            };
            h_flex()
                .min_h(px(52.))
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .w(px(42.))
                        .child(Icon::new(IconName::Bot).size(px(28.))),
                )
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.muted_foreground)
                                .child(words),
                        ),
                )
                .into_any_element()
        };
        self.config.harness.acp.iter().map(row).collect()
    }

    fn add_custom_agent(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if crate::host::IS_WEB {
            return None;
        }
        let path = self.store.read(cx).paths().config_file();
        let open = buttons::flat("agents-custom", cx)
            .label("Open the File")
            .on_click(move |_, _, cx| cx.open_with_system(&path));
        let note = "Any that speaks ACP: name it in the settings file.";
        Some(look::row("Another agent", note, open.into_any_element(), p))
    }

    /// What else can be set for one agent.
    fn agent_page(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_agent_inputs(window, cx);
        let id = self.agents.selected;
        let store = self.store.read(cx);
        let statuses = store.harness_status.clone();
        let update = store.agent_update(&HarnessId(id.into())).cloned();
        let is_updating = store.updating_harnesses.contains(&HarnessId(id.into()));
        let models: Vec<ModelInfo> = store
            .models
            .get(&HarnessId(id.into()))
            .cloned()
            .unwrap_or_default();
        let models_loading = store.is_models_loading(&HarnessId(id.into()));
        let models_note = store.models_note(&HarnessId(id.into()));
        let narrow = self.narrow;

        // The selected agent.
        let name = AGENTS.iter().find(|(a, _)| *a == id).map_or("", |(_, n)| n);
        let h = agent_config(&self.config, id);
        let status = statuses.get(&HarnessId(id.into())).cloned();
        let broken = (status.as_ref().filter(|s| s.installed))
            .and_then(|s| s.error.as_deref())
            .map(|why| format!("It doesn't start: {}", sentence(why)));
        let enabled = h.enabled;
        let is_ours = status.as_ref().is_some_and(|s| s.is_ours);
        let header = h_flex()
            .gap_3()
            .items_center()
            .flex_wrap()
            .py(px(10.))
            .child(crate::brand::agent_logo(id, px(28.), p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child(match &status {
                                Some(s) if s.installed => {
                                    let version = (s.version.as_deref())
                                        .and_then(short_version)
                                        .map_or("Installed".into(), |v| format!("v{v}"));
                                    // (Where Aere put its own is nobody's concern.)
                                    match s.path.as_deref().filter(|_| !s.is_ours) {
                                        Some(path) => {
                                            let path = crate::workspace::tilde_path_str(path);
                                            format!("{version} · {path}")
                                        }
                                        None => version,
                                    }
                                }
                                // (The card below says it.)
                                Some(s) if s.can_be_set_up => String::new(),
                                Some(s) => {
                                    s.error.clone().unwrap_or_else(|| "Not installed".into())
                                }
                                None => "Checking…".into(),
                            }),
                    )
                    .when_some(broken, |d, why| {
                        d.child(div().text_xs().text_color(p.danger).child(why))
                    }),
            )
            .when_some(update, |d, update| {
                let runs = update.command.map(|command| format!("Runs `{command}`"));
                d.child(if runs.is_some() || is_ours {
                    buttons::main("agent-update")
                        .on_row()
                        .loading(is_updating)
                        .label(if is_updating {
                            "Updating…".to_owned()
                        } else {
                            format!("Update to v{}", update.version)
                        })
                        .when_some(runs, |b, runs| b.tooltip(runs))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let harness = HarnessId(id.into());
                            this.store.update(cx, |s, cx| s.update_harness(harness, cx));
                        }))
                        .into_any_element()
                } else {
                    // Installed some way Agentloft can't drive.
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(p.accent)
                        .child(format!("v{} is out", update.version))
                        .into_any_element()
                })
            })
            .child(
                div()
                    .id("agent-recheck")
                    .debug_selector(|| "agent recheck".into())
                    .flex_none()
                    .p(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(p.muted_foreground)
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .says("Check again")
                    .child(Icon::new(IconName::RefreshCw).small())
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("Check again").build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        // (With the path as it stands there.)
                        _ = this.saves_typed(window, cx);
                        let h = HarnessId(this.agents.selected.into());
                        this.store.update(cx, |s, cx| {
                            s.probe_harnesses(cx);
                            s.refresh_models(h, cx);
                        });
                    })),
            )
            .child(
                Switch::new("agent-enabled")
                    .accessibility_label("On")
                    .checked(enabled)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        let key = this.agent_key("enabled");
                        let v = if *on {
                            SettingValue::Unset
                        } else {
                            SettingValue::Bool(false)
                        };
                        this.write(&key, v, false, cx);
                    })),
            );

        let default_model_id = (h.default_model != "auto").then(|| h.default_model.clone());
        let effective_model = match &default_model_id {
            Some(m) => models
                .iter()
                .find(|x| &x.id == m || x.resolved_id.as_deref() == Some(m.as_str())),
            None => models.iter().find(|x| x.is_default),
        };
        let model_menu = self.default_model_menu(&models, default_model_id.as_deref(), p, cx);
        let efforts = effective_model
            .map(|m| m.efforts.clone())
            .unwrap_or_default();
        let effort_ctl = (!efforts.is_empty()).then(|| {
            let mut options: Vec<(String, String)> = vec![("auto".into(), "Auto".into())];
            options.extend(
                efforts
                    .iter()
                    .map(|e| (e.clone(), crate::model_picker::effort_label(e).to_owned())),
            );
            let mut seg = h_flex()
                .flex_wrap()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(8.))
                .bg(p.muted);
            for (value, label) in options {
                let active = h.default_effort == value;
                seg = seg.child(
                    div()
                        .id(SharedString::from(format!("default-effort-{value}")))
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .text_xs()
                        .cursor_pointer()
                        .when(active, |d| {
                            d.bg(p.background)
                                .text_color(p.foreground)
                                .font_weight(FontWeight::MEDIUM)
                                .shadow_sm()
                        })
                        .when(!active, |d| {
                            d.text_color(p.muted_foreground)
                                .hover(|d| d.text_color(p.foreground))
                        })
                        .says(label.clone())
                        .picked(active)
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let key = this.agent_key("default_effort");
                            let v = if value == "auto" {
                                SettingValue::Unset
                            } else {
                                SettingValue::Str(value.clone())
                            };
                            this.write(&key, v, true, cx);
                        })),
                );
            }
            seg.into_any_element()
        });

        // Permissions: the modes as in the menu under a message.
        let usual_mode = h.default_permission_mode.as_ref();
        let usual_mode = usual_mode.unwrap_or(&self.config.threads.start_in);
        let usual_mode: Option<loft_protocol::PermissionMode> =
            serde_json::from_value(serde_json::json!(usual_mode)).ok();
        let permissions = {
            let view = cx.weak_entity();
            crate::mode_menu::usual(
                &self.store,
                &HarnessId(id.into()),
                usual_mode,
                p,
                move |mode, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        let key = this.agent_key("default_permission_mode");
                        this.write(&key, crate::store::usual_mode_setting(mode), true, cx);
                    });
                },
                cx,
            )
        };

        // Environment rows.
        let mut env = v_flex().gap_1p5();
        for (ix, (k, v)) in self.agents.env.iter().enumerate() {
            env = env.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(150.)).child(Input::new(k).small()))
                    .child(div().text_color(p.muted_foreground).child("="))
                    .child(div().flex_1().child(Input::new(v).small()))
                    .child(
                        div()
                            .id(("env-remove", ix))
                            .p(px(4.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(p.muted_foreground)
                            .hover(|d| d.bg(p.hover).text_color(p.foreground))
                            .says("Remove the variable")
                            .child(Icon::new(IconName::X).xsmall())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if ix < this.agents.env.len() {
                                    this.agents.env.remove(ix);
                                    this.save_env(cx);
                                }
                            })),
                    ),
            );
        }
        env = env.child(
            h_flex()
                .id("env-add")
                .gap_1()
                .items_center()
                .text_sm()
                .text_color(p.muted_foreground)
                .cursor_pointer()
                .hover(|d| d.text_color(p.foreground))
                .says("Add variable")
                .child(Icon::new(IconName::Plus).xsmall())
                .child("Add variable")
                .on_click(cx.listener(|this, _, window, cx| {
                    let row = this.env_row(String::new(), String::new(), window, cx);
                    row.0.update(cx, |s, cx| s.focus(window, cx));
                    this.agents.env.push(row);
                    cx.notify();
                })),
        );

        // Models shown in the pickers.
        let hidden = h.hidden_models.clone();
        let mut model_rows: Vec<AnyElement> = Vec::new();
        if models.is_empty() {
            model_rows.push(look::quiet(models_note, p));
        }
        for m in &models {
            let shown = !hidden.contains(&m.id);
            let mid = m.id.clone();
            let toggle = Switch::new(SharedString::from(format!("show-{}", m.id)))
                .accessibility_label(m.display_name.clone())
                .small()
                .checked(shown)
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    let mut hidden = agent_config(&this.config, this.agents.selected).hidden_models;
                    hidden.retain(|x| x != &mid);
                    if !on {
                        hidden.push(mid.clone());
                    }
                    let key = this.agent_key("hidden_models");
                    let v = if hidden.is_empty() {
                        SettingValue::Unset
                    } else {
                        SettingValue::List(hidden)
                    };
                    this.write(&key, v, false, cx);
                }));
            if narrow {
                let mut sub = m.id.clone();
                if !m.efforts.is_empty() {
                    sub.push_str(&format!(" · {} efforts", m.efforts.len()));
                }
                model_rows.push(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .py_2()
                        .child(
                            div()
                                .flex_none()
                                .child(crate::brand::agent_logo(id, px(14.), p)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .when(!shown, |d| d.text_color(p.muted_foreground))
                                        .child(m.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .font_family(p.mono.clone())
                                        .text_color(p.faint_foreground)
                                        .child(sub),
                                ),
                        )
                        .child(div().flex_none().child(toggle))
                        .into_any_element(),
                );
            } else {
                model_rows.push(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_h(px(36.))
                        .child(
                            div()
                                .flex_none()
                                .child(crate::brand::agent_logo(id, px(14.), p)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .when(!shown, |d| d.text_color(p.muted_foreground))
                                .child(m.display_name.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(p.mono.clone())
                                .text_color(p.faint_foreground)
                                .child(m.id.clone()),
                        )
                        .child(div().flex_1())
                        .when(!m.efforts.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(p.faint_foreground)
                                    .child(format!("{} efforts", m.efforts.len())),
                            )
                        })
                        .child(div().flex_none().child(toggle))
                        .into_any_element(),
                );
            }
        }

        // Nothing to choose before it is there.
        let is_absent = (status.as_ref()).is_some_and(|it| !it.installed && it.can_be_set_up);
        let mut page = self.boxes(p).child(header);
        if !enabled {
            let words = "Off: new chats don\u{2019}t offer it. Those that use it go on.";
            page = page.child(look::quiet(words, p));
        }
        if !is_absent {
            let model = h_flex().child(model_menu).into_any_element();
            page = page
                .part("New chats")
                .child(self.setting_row("Model", "", model, p));
            if let Some(effort_ctl) = effort_ctl {
                page = page.child(stacked("Reasoning effort", "", effort_ctl, p));
            }
            page = page.child(stacked("New chats start in", "", permissions, p));
        }
        // Where the agent's binary lives, its arguments and environment
        // are the desktop app's to set: a browser session isn't allowed
        // to change what runs (ADR-0016).
        if crate::host::IS_WEB {
            let words = "Its program, launch arguments and environment are set in the desktop app.";
            page = page.part("Its program").child(look::quiet(words, p));
        } else {
            let field = |input: &Option<Entity<InputState>>| match input {
                Some(input) => Input::new(input).small().into_any_element(),
                None => div().into_any_element(),
            };
            let env = env.into_any_element();
            page = page
                .part("Its program")
                .child(stacked("Program", "", field(&self.agents.path), p))
                .child(stacked("Launch arguments", "", field(&self.agents.args), p))
                .child(stacked("Environment", "For this agent only.", env, p));
        }
        if !is_absent {
            let refresh = h_flex()
                .id("agent-refresh-models")
                .gap_1()
                .items_center()
                .px_2()
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(p.muted_foreground)
                .when(!models_loading, |d| {
                    d.says("Ask for the models again")
                        .cursor_pointer()
                        .claims_press()
                        .hover(|d| d.bg(p.hover).text_color(p.foreground))
                        .on_click(cx.listener(|this, _, window, cx| {
                            _ = this.saves_typed(window, cx);
                            let h = HarnessId(this.agents.selected.into());
                            this.store.update(cx, |s, cx| s.refresh_models(h, cx));
                        }))
                })
                .child(if models_loading {
                    crate::spinner::Spinner::new()
                        .xsmall()
                        .color(p.muted_foreground)
                        .into_any_element()
                } else {
                    Icon::new(IconName::RefreshCw).xsmall().into_any_element()
                })
                .child(if models_loading {
                    "Refreshing…"
                } else {
                    "Refresh"
                });
            page = page.part("Models").beside(refresh).children(model_rows);
        }
        page.into_any_element()
    }

    fn default_model_menu(
        &self,
        models: &[ModelInfo],
        current: Option<&str>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = match current {
            Some(m) => models
                .iter()
                .find(|x| x.id == m || x.resolved_id.as_deref() == Some(m))
                .map(|x| x.display_name.clone())
                .unwrap_or_else(|| m.to_owned()),
            None => match models.iter().find(|x| x.is_default) {
                Some(d) => format!("Agent's default ({})", d.display_name),
                None => "Agent's default".to_owned(),
            },
        };
        let options = models.to_vec();
        let current = current.map(str::to_owned);
        let view = cx.entity();
        let id = self.agents.selected;
        let _ = p;
        buttons::pop_up("default-model")
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                let v = view.clone();
                let default_model = options.iter().find(|m| m.is_default).cloned();
                menu = menu
                    .item(
                        PopupMenuItem::new("Agent's default")
                            .checked(current.is_none())
                            .on_click(move |_, _, cx| {
                                let default_model = default_model.clone();
                                v.update(cx, |this, cx| {
                                    let saved_effort =
                                        agent_config(&this.config, id).default_effort;
                                    this.write(
                                        &["harness", id, "default_model"],
                                        SettingValue::Unset,
                                        true,
                                        cx,
                                    );
                                    if saved_effort != "auto"
                                        && reconciled_effort(
                                            Some(&saved_effort),
                                            default_model.as_ref(),
                                        )
                                        .is_none()
                                    {
                                        this.write(
                                            &["harness", id, "default_effort"],
                                            SettingValue::Unset,
                                            true,
                                            cx,
                                        );
                                    }
                                });
                            }),
                    )
                    .separator();
                let groups = grouped_models(&options);
                let mut first_group = true;
                for (group_title, items) in groups {
                    if !first_group {
                        menu = menu.separator();
                    }
                    first_group = false;
                    if let Some(title) = group_title {
                        menu = menu.label(title);
                    }
                    for model in items {
                        let (v, mid, chosen) = (view.clone(), model.id.clone(), model.clone());
                        let checked = current.as_deref() == Some(mid.as_str());
                        menu = menu.item(
                            PopupMenuItem::new(model.display_name.clone())
                                .checked(checked)
                                .on_click(move |_, _, cx| {
                                    let (mid, chosen) = (mid.clone(), chosen.clone());
                                    v.update(cx, |this, cx| {
                                        let saved_effort =
                                            agent_config(&this.config, id).default_effort;
                                        this.write(
                                            &["harness", id, "default_model"],
                                            SettingValue::Str(mid),
                                            true,
                                            cx,
                                        );
                                        if saved_effort != "auto"
                                            && reconciled_effort(Some(&saved_effort), Some(&chosen))
                                                .is_none()
                                        {
                                            this.write(
                                                &["harness", id, "default_effort"],
                                                SettingValue::Unset,
                                                true,
                                                cx,
                                            );
                                        }
                                    });
                                }),
                        );
                    }
                }
                menu
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_arguments_round_trip() {
        let args = split_args(r#"--foo "two words" 'x y' bare"#);
        assert_eq!(args, ["--foo", "two words", "x y", "bare"]);
        assert_eq!(join_args(&args), r#"--foo "two words" "x y" bare"#);
        assert!(split_args("   ").is_empty());
        assert_eq!(
            short_version("codex-cli 0.167.0").as_deref(),
            Some("0.167.0")
        );
        assert_eq!(
            short_version("2.1.319 (Claude Code)").as_deref(),
            Some("2.1.319")
        );
        assert_eq!(short_version("opencode v2.2.5").as_deref(), Some("2.2.5"));
    }

    #[test]
    fn live_effort_reconciliation_and_group_ordering() {
        let model_a = ModelInfo {
            id: "alpha/one".into(),
            display_name: "Alpha One".into(),
            group: Some("Other".into()),
            efforts: vec!["low".into(), "high".into()],
            ..ModelInfo::default()
        };
        let model_free = ModelInfo {
            id: "free/one".into(),
            display_name: "Free One".into(),
            group: Some("Free".into()),
            efforts: vec![],
            ..ModelInfo::default()
        };
        let model_go = ModelInfo {
            id: "opencode-go/one".into(),
            display_name: "Go One".into(),
            group: Some("OpenCode Go".into()),
            efforts: vec!["medium".into()],
            ..ModelInfo::default()
        };
        let all = [model_a.clone(), model_free.clone(), model_go.clone()];
        let owned: Vec<Option<String>> = grouped_models(&all).into_iter().map(|(g, _)| g).collect();
        assert_eq!(
            owned,
            vec![
                Some("OpenCode Go".to_owned()),
                Some("Free".to_owned()),
                Some("Other".to_owned()),
            ]
        );

        assert_eq!(
            reconciled_effort(Some("high"), Some(&model_a)).as_deref(),
            Some("high")
        );
        assert_eq!(reconciled_effort(Some("high"), Some(&model_go)), None);
        assert_eq!(reconciled_effort(Some("high"), Some(&model_free)), None);
        assert_eq!(reconciled_effort(Some("auto"), Some(&model_a)), None);
        assert_eq!(reconciled_effort(None, Some(&model_a)), None);
        assert_eq!(
            role_model_button_label(
                Seat::Coordinator,
                HarnessId::OPENCODE,
                "OpenCode",
                &all,
                Some("opencode-go/one")
            ),
            "Go \u{b7} Go One"
        );
    }
}
