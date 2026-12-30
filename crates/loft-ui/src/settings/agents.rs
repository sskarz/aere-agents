// Changed for Aere Agents.
//! Settings → Agents: how it stands with every agent (`agent_row.rs`), the
//! person's own keys (`agent_keys.rs`), and what agents may do. An agent has
//! a page of its own for the rest: its model and effort for new threads, how
//! it runs (binary, arguments, environment) and which of its models the
//! pickers offer.

use super::SettingsView;
use super::agent_keys::KeysView;
use super::agent_row::RowEvent;
use crate::agent_setup::AgentCard;
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, div, prelude::FluentBuilder as _, px,
};
use loft_config::{HarnessConfig, SettingValue};
use loft_protocol::{HarnessId, ModelInfo};

pub(super) const AGENTS: [(&str, &str); 6] = [
    (HarnessId::CLAUDE, "Claude Code"),
    (HarnessId::CODEX, "Codex"),
    (HarnessId::ANTIGRAVITY, "Antigravity"),
    (HarnessId::COPILOT, "GitHub Copilot"),
    (HarnessId::OPENCODE, "OpenCode"),
    (HarnessId::KIRO, "Kiro"),
];

/// What a new chat may do at first: the value in `config.toml`, its name, and what it means.
const START_IN: [(&str, &str, &str); 5] = [
    (
        "auto",
        "Auto",
        "Works on its own, asks only when something is risky",
    ),
    (
        "accept-edits",
        "Accept edits",
        "Edits files on its own, asks before anything else",
    ),
    (
        "ask-all",
        "Manual",
        "Asks before it changes or runs anything",
    ),
    ("read-only", "Plan", "Plans and reads, changes nothing"),
    (
        "harness-default",
        "The agent\u{2019}s own default",
        "Whatever the agent\u{2019}s own settings say",
    ),
];

/// The value in `config` that new chats start in, or `None` where an agent
/// was given another one than the rest.
fn starts_in(config: &loft_config::Config) -> Option<String> {
    let usual = &config.threads.start_in;
    let of = |id: &&(&str, &str)| agent_config(config, id.0).default_permission_mode;
    let all = AGENTS.iter().map(|id| of(&id));
    let mut others = all.map(|mode| mode.unwrap_or(usual.clone()));
    let first = others.next()?;
    others.all(|mode| mode == first).then_some(first)
}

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

/// Label and hint, with the control underneath (the pane is narrow).
fn stacked(label: &str, hint: &str, control: AnyElement, p: &Palette) -> AnyElement {
    v_flex()
        .gap_2()
        .py_3()
        .border_b_1()
        .border_color(p.border.opacity(0.6))
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(label.to_owned()),
                )
                .when(!hint.is_empty(), |d| {
                    let hint = hint.to_owned();
                    d.child(div().text_xs().text_color(p.muted_foreground).child(hint))
                }),
        )
        .child(control)
        .into_any_element()
}

/// A part of the page: its heading, and a sheet with what belongs to it.
fn group(
    title: &'static str,
    at_its_end: Option<AnyElement>,
    content: impl IntoElement,
    p: &Palette,
) -> AnyElement {
    let heading = h_flex()
        .min_h(px(30.))
        .px(px(5.))
        .pb(px(6.))
        .items_end()
        .justify_between()
        .child(
            (div().id(title).heads(title, 2))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted_foreground)
                .child(title),
        )
        .children(at_its_end);
    v_flex()
        .w_full()
        .pt_4()
        .when(!title.is_empty(), |d| d.child(heading))
        .child(
            div()
                .w_full()
                .px(px(14.))
                .py(px(6.))
                .rounded(px(12.))
                .border_1()
                .border_color(p.border)
                .bg(p.elevated)
                .child(content),
        )
        .into_any_element()
}

/// A setting in such a part.
fn plain_row(label: &'static str, note: &str, control: AnyElement, p: &Palette) -> AnyElement {
    super::called(label, note)
        .flex()
        .min_h(px(44.))
        .py(px(6.))
        .gap_4()
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_size(px(13.)).child(label))
                .when(!note.is_empty(), |d| {
                    let note = note.to_owned();
                    let words = div().text_size(px(12.)).text_color(p.muted_foreground);
                    d.child(words.child(note))
                }),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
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
        self._subs
            .push(cx.subscribe_in(&path, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let text = state.read(cx).value().trim().to_owned();
                    let value = if text.is_empty() {
                        "auto".to_owned()
                    } else {
                        text
                    };
                    let key = this.agent_key("path");
                    if value != agent_config(&this.config, this.agents.selected).path {
                        this.write(&key, SettingValue::Str(value), true, cx);
                    }
                }
            }));
        let args = text_field(self, join_args(&h.extra_args), "none", window, cx);
        self._subs
            .push(cx.subscribe_in(&args, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let list = split_args(&state.read(cx).value());
                    if list != agent_config(&this.config, this.agents.selected).extra_args {
                        let key = this.agent_key("extra_args");
                        this.write(&key, SettingValue::List(list), true, cx);
                    }
                }
            }));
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
                .push(cx.subscribe_in(input, window, |this, _, event, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.save_env(cx);
                    }
                }));
        }
        (k, v)
    }

    fn save_env(&mut self, cx: &mut Context<Self>) {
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
        if sorted != current {
            let key = self.agent_key("env");
            let value = if pairs.is_empty() {
                SettingValue::Unset
            } else {
                SettingValue::Map(pairs)
            };
            self.write(&key, value, true, cx);
        }
    }

    /// Another section is shown: what was begun here is given up.
    pub(super) fn leaves_agents(&mut self) {
        if !self.agents.rows.is_empty() {
            self.agents = AgentsPage {
                shows_more: self.agents.shows_more,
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
            let follows = cx.subscribe(&row, move |this, _, event, cx| match event {
                RowEvent::More => {
                    this.opens_agent(id, cx);
                }
                RowEvent::Turn(on) => {
                    let value = match on {
                        true => SettingValue::Unset,
                        false => SettingValue::Bool(false),
                    };
                    this.write(&["harness", id, "enabled"], value, false, cx);
                }
            });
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
                if status.is_some_and(is_out) {
                    store.probe_harness(agent, cx);
                }
            }
        });
    }

    fn opens_agent(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.agents.open = Some(id);
        self.store
            .update(cx, |s, cx| s.ensure_models(HarnessId(id.into()), cx));
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        cx.notify();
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
        // (Few have Kiro: it is under "More" until it is there.)
        let is_usual = |card: &AgentCard| {
            let status = store.harness_status.get(card.agent());
            card.agent().as_str() != HarnessId::KIRO || status.is_some_and(|it| it.installed)
        };
        let (usual, others): (Vec<_>, Vec<_>) = (self.agents.rows.iter())
            .map(|(card, _)| card.clone())
            .partition(|card| is_usual(card.read(cx)));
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
        v_flex()
            .child(group(
                "Your agents",
                Some(check.into_any_element()),
                agents,
                p,
            ))
            .children(self.agents.keys.clone().map(|keys| {
                let keys = v_flex().py_2().child(keys);
                group("Your own keys", None, keys, p)
            }))
            .child(group(
                "What agents can do",
                None,
                v_flex()
                    .child(self.starts_in_row(p, cx))
                    .child(self.answers_row(p, cx)),
                p,
            ))
            .child(group(
                "",
                None,
                v_flex()
                    .child(plain_row("More", "", more.into_any_element(), p))
                    .when(shows_more, |d| {
                        d.child(crate::agent_setup::opens(
                            "agents-under-more",
                            under_more.into_any_element(),
                        ))
                    }),
                p,
            ))
            .into_any_element()
    }

    /// "New chats start in", for every agent.
    fn starts_in_row(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let now = starts_in(&self.config);
        let known = START_IN.iter().find(|it| now.as_deref() == Some(it.0));
        let (label, detail) = match (known, now.as_deref()) {
            (Some((_, name, detail)), _) => (*name, format!("{detail}.")),
            (None, Some("full-access")) => ("Full access", String::new()),
            (None, Some(_)) => ("Auto", String::new()),
            (None, None) => ("Different for each agent", String::new()),
        };
        let view = cx.entity();
        let said = format!("New chats start in: {label}");
        let picks = buttons::pop_up("agents-start-in")
            .label(label)
            .debug_selector(|| "agents-start-in".into())
            .dropdown_menu(move |menu, _, _| {
                START_IN.iter().fold(menu, |menu, (value, name, _)| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(*name)
                        .checked(now.as_deref() == Some(*value))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| this.start_in(value, cx));
                        });
                    menu.item(item)
                })
            });
        let picks = div().debug_selector(move || said).child(picks);
        plain_row("New chats start in", &detail, picks.into_any_element(), p)
    }

    /// The same for all of them: what one had of its own goes.
    fn start_in(&mut self, value: &str, cx: &mut Context<Self>) {
        self.set_str(&["threads", "start_in"], value, true, cx);
        for (id, _) in AGENTS {
            if agent_config(&self.config, id)
                .default_permission_mode
                .is_some()
            {
                let key = ["harness", id, "default_permission_mode"];
                self.write(&key, SettingValue::Unset, true, cx);
            }
        }
    }

    fn answers_row(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let answers = Switch::new("agents-answer-others")
            .accessibility_label("Answer your other projects")
            .checked(self.config.projects.answer_others)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let value = match on {
                    true => SettingValue::Bool(true),
                    false => SettingValue::Unset,
                };
                this.write(&["projects", "answer_others"], value, true, cx);
            }));
        let answers = div()
            .debug_selector(|| "agents-answer-others".into())
            .child(answers);
        let note = "Agents may answer without asking you first. They are told to still ask before sharing passwords or private details.";
        plain_row(
            "Answer your other projects",
            note,
            answers.into_any_element(),
            p,
        )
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
            .label("Open config.toml")
            .on_click(move |_, _, cx| cx.open_with_system(&path));
        let note = "Any agent that speaks ACP: add [[harness.acp]].";
        Some(plain_row("Another agent", note, open.into_any_element(), p))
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
        let back = h_flex()
            .id("agent-back")
            .debug_selector(|| "agent-back".into())
            .gap_1()
            .items_center()
            .ml(px(-6.))
            .px(px(6.))
            .py_1()
            .rounded(px(6.))
            .text_sm()
            .text_color(p.muted_foreground)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .says("Back to Agents")
            .child(Icon::new(IconName::ChevronLeft).small())
            .child("Agents")
            .on_click(cx.listener(|this, _, _, cx| {
                this.agents.open = None;
                cx.notify();
            }));
        let header = h_flex()
            .gap_3()
            .items_center()
            .flex_wrap()
            .pb_3()
            .border_b_1()
            .border_color(p.border)
            .child(crate::brand::agent_logo(id, px(28.), p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_lg()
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
                    .on_click(cx.listener(|this, _, _, cx| {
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
        let effort_ctl = if efforts.is_empty() {
            div()
                .text_xs()
                .text_color(p.muted_foreground)
                .child("This model has no effort setting.")
                .into_any_element()
        } else {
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
                        .aria_selected(active)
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
        };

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
        let mut model_rows = v_flex().gap_px();
        if models.is_empty() {
            model_rows = model_rows.child(
                div()
                    .py_2()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(models_note),
            );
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
                model_rows = model_rows.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .py_2()
                        .px_1()
                        .rounded(px(7.))
                        .hover(|d| d.bg(p.hover))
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
                        .child(div().flex_none().child(toggle)),
                );
            } else {
                model_rows = model_rows.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_h(px(34.))
                        .px_2()
                        .rounded(px(7.))
                        .hover(|d| d.bg(p.hover))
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
                        .child(div().flex_none().child(toggle)),
                );
            }
        }

        let section = |title: &'static str, hint: &'static str| {
            v_flex()
                .pt_5()
                .pb_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .when(!hint.is_empty(), |d| {
                    d.child(div().text_xs().text_color(p.muted_foreground).child(hint))
                })
        };
        // Nothing to choose before it is there.
        let is_absent = (status.as_ref()).is_some_and(|it| !it.installed && it.can_be_set_up);
        let detail = v_flex()
            .flex_1()
            .min_w_0()
            .w_full()
            .p(if narrow { px(14.) } else { px(20.) })
            .rounded(px(14.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted.opacity(0.4))
            .child(header)
            .when(!enabled, |d| {
                d.child(
                    div()
                        .mt_3()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .bg(p.muted)
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child("Off: hidden from pickers. Threads that use it keep working."),
                )
            })
            .when(!is_absent, |d| {
                d.child(section("Defaults for new threads", ""))
                    .child(stacked(
                        "Model",
                        "",
                        h_flex().child(model_menu).into_any_element(),
                        p,
                    ))
                    .child(stacked("Reasoning effort", "", effort_ctl, p))
                    .child(stacked("New chats start in", "", permissions, p))
            })
            // Where the agent's binary lives, its arguments and environment
            // are the desktop app's to set: a browser session isn't allowed
            // to change what runs (ADR-0016).
            .when(crate::host::IS_WEB, |d| {
                d.child(section(
                    "Runtime",
                    "The binary, launch arguments and environment are set in the desktop app.",
                ))
            })
            .when(!crate::host::IS_WEB, |d| {
                d.child(section("Runtime", ""))
                    .child(stacked(
                        "Binary",
                        "",
                        self.agents
                            .path
                            .as_ref()
                            .map(|i| {
                                div()
                                    .w_full()
                                    .child(Input::new(i).small())
                                    .into_any_element()
                            })
                            .unwrap_or_else(|| div().into_any_element()),
                        p,
                    ))
                    .child(stacked(
                        "Launch arguments",
                        "",
                        self.agents
                            .args
                            .as_ref()
                            .map(|i| {
                                div()
                                    .w_full()
                                    .child(Input::new(i).small())
                                    .into_any_element()
                            })
                            .unwrap_or_else(|| div().into_any_element()),
                        p,
                    ))
                    .child(
                        v_flex()
                            .gap_2()
                            .py_3()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("Environment"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.muted_foreground)
                                    .child("For this agent only."),
                            )
                            .child(env),
                    )
            })
            .when(!is_absent, |d| {
                d.child(
                    h_flex()
                        .items_end()
                        .justify_between()
                        .child(section("Models", ""))
                        .child(
                            h_flex()
                                .id("agent-refresh-models")
                                .gap_1()
                                .items_center()
                                .px_2()
                                .py_1()
                                .rounded(px(6.))
                                .text_xs()
                                .text_color(p.muted_foreground)
                                .when(!models_loading, |d| {
                                    d.says("Ask for the models again")
                                        .cursor_pointer()
                                        .hover(|d| d.bg(p.hover).text_color(p.foreground))
                                        .on_click(cx.listener(|this, _, _, cx| {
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
                                }),
                        ),
                )
                .child(model_rows)
            });
        v_flex()
            .gap_2()
            .items_start()
            .child(back)
            .child(detail)
            .into_any_element()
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
        let options: Vec<(String, String)> = models
            .iter()
            .map(|m| (m.id.clone(), m.display_name.clone()))
            .collect();
        let current = current.map(str::to_owned);
        let view = cx.entity();
        let id = self.agents.selected;
        let _ = p;
        buttons::pop_up("default-model")
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                let v = view.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new("Agent's default")
                            .checked(current.is_none())
                            .on_click(move |_, _, cx| {
                                v.update(cx, |this, cx| {
                                    this.write(
                                        &["harness", id, "default_model"],
                                        SettingValue::Unset,
                                        true,
                                        cx,
                                    );
                                });
                            }),
                    )
                    .separator();
                for (mid, name) in &options {
                    let (v, mid) = (view.clone(), mid.clone());
                    let checked = current.as_deref() == Some(mid.as_str());
                    menu = menu.item(PopupMenuItem::new(name.clone()).checked(checked).on_click(
                        move |_, _, cx| {
                            let mid = mid.clone();
                            v.update(cx, |this, cx| {
                                this.write(
                                    &["harness", id, "default_model"],
                                    SettingValue::Str(mid),
                                    true,
                                    cx,
                                );
                            });
                        },
                    ));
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
}
