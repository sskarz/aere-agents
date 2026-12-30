// Changed for Aere Agents: new here.
//! Settings ▸ Agents: the row of an agent. How it stands with it, its button and its menu, and under it the accounts it is signed in to.

use crate::agent_setup::{
    Accounts, AgentCard, agent_name, bar, is_ready, opens, says_accounts, share,
};
use crate::buttons::{self, Fits as _, Tip as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, EventEmitter, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{AccountState, AgentAccount, AgentAction, AgentStep, HarnessId, HarnessStatus};

/// Where the words of a row begin, beside the logo.
const WORDS_AT: f32 = 42.;
const LOGO: f32 = 28.;
/// So that the buttons stand in one column.
const BUTTON: f32 = 104.;

/// The computer the engine runs on, in the words of its system.
pub(crate) const HERE: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this computer"
};

/// What the page does for a row.
pub(crate) enum RowEvent {
    /// Show what else can be set for the agent.
    More,
    /// Show what it has for all of its chats.
    Plugins,
    /// Offer it, or don't.
    Turn(bool),
}

impl EventEmitter<RowEvent> for AgentCard {}

/// What waits for a yes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Asks {
    /// Out of this account, or of all of them.
    SignOut(Option<AgentAccount>),
    Remove,
}

impl Asks {
    fn question(&self, agent: &HarnessId) -> (String, &'static str) {
        let name = agent_name(agent);
        let again = "again in your browser. Its chats stay.";
        match self {
            Asks::Remove => (
                format!("Remove {name}? Its program goes from {HERE}. Its chats stay."),
                "Remove",
            ),
            Asks::SignOut(_) if agent.as_str() == HarnessId::CODEX => (
                format!("Sign out of ChatGPT? Codex can\u{2019}t work until you sign in {again}"),
                "Sign Out",
            ),
            Asks::SignOut(None) => (
                format!("Sign out of {name}? It can\u{2019}t work until you sign in {again}"),
                "Sign Out",
            ),
            Asks::SignOut(Some(account)) => {
                let whose = account.label.as_ref();
                let whose = whose.map_or(String::new(), |label| format!(" ({label})"));
                let of = &account.name;
                (
                    format!("Sign {name} out of {of}{whose}? You can sign in {again}"),
                    "Sign Out",
                )
            }
        }
    }
}

type Press = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A question about something that isn't easily taken back, under what it is about.
pub(crate) fn question(
    id: &str,
    words: String,
    yes: &'static str,
    (on_no, on_yes): (Press, Press),
    p: &Palette,
) -> AnyElement {
    let button = |look: fn(SharedString) -> Button, what: &str, label: &'static str| {
        let id = SharedString::from(format!("{id}-{what}"));
        let named = id.clone();
        let button = look(id).on_row().label(label);
        button.debug_selector(move || named.into())
    };
    h_flex()
        .gap_3()
        .items_center()
        .p_3()
        .rounded(px(8.))
        .bg(p.muted)
        .child(div().flex_1().min_w_0().text_size(px(12.)).child(words))
        .child(button(buttons::soft, "no", "Cancel").on_click(on_no))
        .child(button(buttons::sure, "yes", yes).on_click(on_yes))
        .into_any_element()
}

/// How it stands with an agent, in a few words.
struct Stands {
    words: String,
    is_ready: bool,
    /// Nothing of it is on this computer.
    is_missing: bool,
    /// It is there, and broken.
    is_broken: bool,
}

fn named(agent: &HarnessId, stands: &Stands) -> String {
    format!("{}: {}", agent_name(agent), stands.words)
}

/// The line of an agent that can be talked to: how it signs in.
fn ready_line(
    agent: &HarnessId,
    accounts: Option<&[AgentAccount]>,
    keys: Option<usize>,
    has_own_key: bool,
) -> String {
    let pays = match agent.as_str() {
        _ if has_own_key => "your API key",
        HarnessId::CLAUDE => "your Claude plan",
        HarnessId::CODEX => match accounts.and_then(|accounts| accounts.first()) {
            Some(it) if it.state == AccountState::Other => return "✓ Ready".into(),
            _ => "your ChatGPT sign-in",
        },
        HarnessId::ANTIGRAVITY => "your Google account",
        HarnessId::COPILOT => "your GitHub account",
        HarnessId::OPENCODE => {
            let services = |count: usize| match count {
                1 => "1 service".to_owned(),
                _ => format!("{count} services"),
            };
            let Some(accounts) = accounts else {
                return "✓ Ready".into();
            };
            let signed_in = |it: &&AgentAccount| it.state == AccountState::SignedIn;
            return match (accounts.iter().filter(signed_in).count(), keys) {
                (0, None) => "✓ Ready · your keys below".into(),
                (0, Some(0)) => "✓ Ready · your keys below · none yet".into(),
                (0, Some(keys)) => format!("✓ Ready · your keys below · {}", services(keys)),
                (count, keys) => {
                    let accounts = match count {
                        1 => "1 account".to_owned(),
                        _ => format!("{count} accounts"),
                    };
                    let below = keys.filter(|keys| *keys > 0);
                    let below = below.map(|keys| format!(" · {} below", services(keys)));
                    format!("✓ Ready · {accounts}{}", below.unwrap_or_default())
                }
            };
        }
        _ => return "✓ Ready".into(),
    };
    format!("✓ Ready · {pays}")
}

/// The words of an account's line, and its button.
fn account_line(account: &AgentAccount, agent: &HarnessId) -> (String, Option<&'static str>) {
    let is_codex = agent.as_str() == HarnessId::CODEX;
    let label = account.label.clone();
    match account.state {
        AccountState::SignedIn => {
            let words = match label {
                Some(label) if is_codex => format!("Signed in as {label}"),
                Some(label) => label,
                None => "Signed in".into(),
            };
            (words, Some("Sign Out…"))
        }
        AccountState::Ended => {
            let whose = label.map_or(String::new(), |label| format!(" · {label}"));
            (format!("Sign-in ended{whose}"), Some("Sign Out…"))
        }
        AccountState::SignedOut => ("Not signed in".into(), Some("Sign In")),
        AccountState::Key => (format!("{} uses an API key", agent_name(agent)), None),
        AccountState::Other => {
            let words = format!("{} is signed in another way", agent_name(agent));
            (words, None)
        }
    }
}

impl AgentCard {
    /// The agent is asked how it stands with it, and who is signed in to it.
    pub(crate) fn looks_again(&self, cx: &mut Context<Self>) {
        let agent = self.agent.clone();
        self.store.update(cx, |store, cx| {
            store.agent_setups.said = None;
            store.probe_harness(agent.clone(), cx);
            store.refresh_models(agent.clone(), cx);
            store.ask_accounts(&agent, true, cx);
        });
    }

    /// The agent and how it stands with it, for a reader where only its name is drawn.
    pub(crate) fn said(
        &self,
        status: Option<&HarnessStatus>,
        step: Option<&AgentStep>,
        cx: &App,
    ) -> String {
        let mut stands = self.stands(status, step, cx);
        let by_hand = |status: &HarnessStatus| !status.can_be_set_up || crate::host::IS_WEB;
        if stands.is_missing && step.is_none() && status.is_some_and(by_hand) {
            // (There is no "Check again" here.)
            stands.words = "Not installed".into();
        }
        named(&self.agent, &stands)
    }

    fn stands(&self, status: Option<&HarnessStatus>, step: Option<&AgentStep>, cx: &App) -> Stands {
        let store = self.store.read(cx);
        let is_off = store.disabled_agents.contains(self.agent.as_str());
        let is_updating = store.updating_harnesses.contains(&self.agent);
        let is_missing = status.is_some_and(|status| !status.installed);
        let says = |words: &str| Stands {
            words: words.to_owned(),
            is_ready: false,
            is_missing,
            is_broken: false,
        };
        match step {
            Some(AgentStep::SigningIn { .. } | AgentStep::Choosing { .. }) => {
                return says("Signing in…");
            }
            // (Where it has several, the one that goes says so itself.)
            Some(AgentStep::SigningOut) if !says_accounts(&self.agent) => {
                return says("Signing out…");
            }
            Some(AgentStep::SigningOut | AgentStep::Failed { .. }) | None => {}
            Some(_) => return says("Setting up…"),
        }
        let Some(status) = status else {
            return says("Checking…");
        };
        if is_updating {
            return says("Updating…");
        }
        if !status.installed {
            return match status.can_be_set_up && !crate::host::IS_WEB {
                true => says(&format!("Not on {HERE} yet")),
                false => says("Install it, then press Check again"),
            };
        }
        if is_off {
            return says("Off");
        }
        if let Some(why) = &status.error {
            let why = super::agents::sentence(why);
            return Stands {
                is_broken: true,
                ..says(&format!("It doesn\u{2019}t start: {why}"))
            };
        }
        if !is_ready(status, &self.agent) {
            return says("Signed out");
        }
        let accounts = store.accounts(&self.agent);
        let accounts = accounts.and_then(|it| it.list.as_deref());
        let keys = store.agent_setups.keys.as_ref();
        Stands {
            is_ready: true,
            ..says(&ready_line(
                &self.agent,
                accounts,
                // (The others are agents' own.)
                keys.map(|it| it.kept.iter().filter(|key| key.agent.is_none()).count()),
                store.has_own_key(&self.agent),
            ))
        }
    }

    fn sign_in(&self, status: &HarnessStatus, cx: &mut Context<Self>) -> Option<Press> {
        if crate::host::IS_WEB {
            return None;
        }
        let auth = status.auth.clone()?;
        let command = auth.login_command.filter(|_| !auth.in_app);
        if !auth.in_app && command.is_none() {
            return None;
        }
        Some(Box::new(self.does(
            move |store, agent, cx| match &command {
                Some(command) => store.run_login_command(agent.clone(), command.clone(), cx),
                None => store.sign_in_to(agent, cx),
            },
            cx,
        )))
    }

    /// The one thing to do about how it stands.
    fn main_button(
        &self,
        status: Option<&HarnessStatus>,
        step: Option<&AgentStep>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // (Its line has the button.)
        let has_line = self.agent.as_str() == HarnessId::CODEX && !crate::host::IS_WEB;
        match step {
            Some(AgentStep::SigningIn { .. } | AgentStep::Choosing { .. }) => {
                return (!has_line).then(|| self.cancel(cx).into_any_element());
            }
            Some(AgentStep::SigningOut) => return None,
            Some(step) if step.is_busy() => {
                let along = h_flex().gap_2().items_center();
                let along = along.child(bar(share(step), p)).child(self.cancel(cx));
                return Some(along.into_any_element());
            }
            _ => {}
        }
        let status = status?;
        let (what, label, press) = if !status.installed {
            if !status.can_be_set_up || crate::host::IS_WEB {
                return None;
            }
            let does = self.does(|s, a, cx| s.agent_action(a, AgentAction::SetUp, cx), cx);
            ("agent-set-up", "Set it up", Box::new(does) as Press)
        } else if self.agent.as_str() == HarnessId::OPENCODE {
            ("agent-sign-in", "Add account…", self.sign_in(status, cx)?)
        } else if !is_ready(status, &self.agent) && !has_line {
            ("agent-sign-in", "Sign in…", self.sign_in(status, cx)?)
        } else {
            return None;
        };
        let button = self.flat(what, label, cx).min_w(px(BUTTON));
        let button = button.on_click(press);
        let is_out = status.installed && !is_ready(status, &self.agent);
        let own_key = is_out.then(|| self.own_key_button(cx)).flatten();
        let along = h_flex().gap_1().items_center().children(own_key);
        Some(along.child(button).into_any_element())
    }

    /// Whether there is a page of its plugins and skills to go to.
    fn has_plugins(&self, status: Option<&HarnessStatus>, cx: &App) -> bool {
        let store = self.store.read(cx);
        let is_off = store.disabled_agents.contains(self.agent.as_str());
        let is_there = status.is_some_and(|it| it.installed && it.error.is_none());
        let has_page = super::Section::all().contains(&super::Section::Plugins);
        let is_listed = crate::agent_plugins::AGENTS.contains(&self.agent.as_str());
        is_there && !is_off && has_page && is_listed
    }

    /// What else can be done with it.
    fn menu(&self, menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        let store = self.store.read(cx);
        let status = store.harness_status.get(&self.agent).cloned();
        let is_busy = store
            .agent_step(&self.agent)
            .is_some_and(AgentStep::is_busy)
            || store.updating_harnesses.contains(&self.agent);
        let is_off = store.disabled_agents.contains(self.agent.as_str());
        let can_update = store.agent_update(&self.agent).is_some_and(|update| {
            update.command.is_some() || status.as_ref().is_some_and(|status| status.is_ours)
        });
        let (here, web) = (cx.entity(), crate::host::IS_WEB);
        let item = |label: String, does: fn(&mut AgentCard, &mut Context<AgentCard>)| {
            let here = here.clone();
            PopupMenuItem::new(label).on_click(move |_, _, cx| here.update(cx, does))
        };
        let is_there = status.as_ref().is_some_and(|status| status.installed);
        let mut menu = menu;
        if is_busy {
            return menu.item(item("Check Again".into(), |card, cx| card.looks_again(cx)));
        }
        if let Some(status) = status.as_ref().filter(|_| !web) {
            let is_opencode = self.agent.as_str() == HarnessId::OPENCODE;
            let auth = status.auth.as_ref().filter(|_| status.installed);
            if !status.installed && status.can_be_set_up {
                menu = menu.item(item("Set It Up".into(), |card, cx| {
                    card.store.clone().update(cx, |store, cx| {
                        store.agent_action(&card.agent, AgentAction::SetUp, cx)
                    });
                }));
            } else if let Some(auth) = auth.filter(|auth| auth.in_app) {
                let label = match auth.signed_in {
                    _ if is_opencode => "Add Account…",
                    true if store.has_own_key(&self.agent) => "Sign In…",
                    true => "Sign In Again…",
                    false => "Sign In…",
                };
                menu = menu.item(item(label.into(), |card, cx| {
                    let store = card.store.clone();
                    card.own_key = None;
                    store.update(cx, |store, cx| store.sign_in_to(&card.agent, cx));
                }));
            }
            if status.installed && self.takes_own_key(cx) {
                let here = here.clone();
                let item = PopupMenuItem::new("Use an API Key…");
                menu = menu.item(item.on_click(move |_, window, cx| {
                    here.update(cx, |card, cx| card.opens_own_key(window, cx))
                }));
            }
        }
        if self.has_plugins(status.as_ref(), cx) {
            menu = menu.item(item("Plugins & Skills…".into(), |_, cx| {
                cx.emit(RowEvent::Plugins)
            }));
        }
        menu = menu.item(item("More Settings…".into(), |_, cx| {
            cx.emit(RowEvent::More)
        }));
        if can_update {
            let label = format!("Update {}", agent_name(&self.agent));
            menu = menu.item(item(label, |card, cx| {
                let agent = card.agent.clone();
                let store = card.store.clone();
                store.update(cx, |store, cx| store.update_harness(agent, cx));
            }));
        }
        menu = menu.item(item("Check Again".into(), |card, cx| card.looks_again(cx)));
        if is_there {
            menu = menu.item(match is_off {
                true => item("Turn On".into(), |_, cx| cx.emit(RowEvent::Turn(true))),
                false => item("Turn Off".into(), |_, cx| cx.emit(RowEvent::Turn(false))),
            });
        }
        let Some(status) = status.filter(|status| status.installed && !web) else {
            return menu;
        };
        let in_app = |auth: &loft_protocol::HarnessAuth| auth.signed_in && auth.in_app;
        // (With a key, that is what signs it in: it goes under "Your own keys".)
        let signs_out = !says_accounts(&self.agent)
            && !self.store.read(cx).has_own_key(&self.agent)
            && status.auth.as_ref().is_some_and(in_app);
        if signs_out || status.is_ours {
            menu = menu.separator();
        }
        if signs_out {
            menu = menu.item(item("Sign Out…".into(), |card, cx| {
                card.asks = Some(Asks::SignOut(None));
                cx.notify();
            }));
        }
        if status.is_ours {
            menu = menu.item(item("Remove…".into(), |card, cx| {
                card.asks = Some(Asks::Remove);
                cx.notify();
            }));
        }
        menu
    }

    /// A line of its own for each account.
    fn account_lines(
        &self,
        step: Option<&AgentStep>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let is_codex = self.agent.as_str() == HarnessId::CODEX;
        let unknown = Accounts::default();
        let store = self.store.clone();
        let known = store.read(cx).accounts(&self.agent).unwrap_or(&unknown);
        let is_leaving = matches!(step, Some(AgentStep::SigningOut));
        let is_waiting = matches!(step, Some(AgentStep::SigningIn { .. }));
        let line = |name: String, words: String, other: Option<Button>, button: Option<Button>| {
            let said = format!("{name}: {words}");
            let words = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.muted_foreground)
                .child(super::selectable(words));
            h_flex()
                .debug_selector(move || said)
                .min_h(px(36.))
                .gap(px(10.))
                .items_center()
                .text_size(px(12.))
                .when(is_codex, |d| {
                    d.child(crate::brand::agent_logo(HarnessId::CODEX, px(18.), p))
                })
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .child(words)
                .children(other)
                .children(button)
                .into_any_element()
        };
        let plan = || "ChatGPT plan".to_owned();
        if is_codex && is_waiting {
            let words = "Waiting for the browser…".to_owned();
            return vec![line(plan(), words, None, Some(self.cancel(cx)))];
        }
        let Some(accounts) = &known.list else {
            if !is_codex {
                return Vec::new();
            }
            let (words, button) = match known.is_unsure {
                true => {
                    let again = self.flat("agent-ask-again", "Try Again", cx);
                    let again = again.on_click(cx.listener(|this, _, _, cx| {
                        let agent = this.agent.clone();
                        let store = this.store.clone();
                        store.update(cx, |store, cx| store.ask_accounts(&agent, true, cx));
                    }));
                    ("Couldn\u{2019}t check your plan", Some(again))
                }
                false => ("Checking…", None),
            };
            return vec![line(plan(), words.to_owned(), None, button)];
        };
        let all = accounts.iter().enumerate().map(|(ix, account)| {
            // (Which one goes is known only where it was asked for.)
            let goes = is_leaving && (is_codex || self.leaves.as_ref() == Some(&account.id));
            let (words, label) = account_line(account, &self.agent);
            let words = if goes {
                "Signing out…".to_owned()
            } else {
                words
            };
            let button = label.map(|label| {
                let is_out = account.state == AccountState::SignedOut;
                let button = self.flat(&format!("agent-account-{ix}"), label, cx);
                let button = button.disabled(step.is_some_and(AgentStep::is_busy));
                let account = account.clone();
                button.on_click(cx.listener(move |this, _, _, cx| {
                    let store = this.store.clone();
                    if is_out {
                        (this.asks, this.own_key) = (None, None);
                        store.update(cx, |store, cx| store.sign_in_to(&this.agent, cx));
                    } else {
                        this.asks = Some(Asks::SignOut(Some(account.clone())));
                    }
                    cx.notify();
                }))
            });
            let is_out = account.state == AccountState::SignedOut && step.is_none();
            let own_key = is_out.then(|| self.own_key_button(cx)).flatten();
            line(account.name.clone(), words, own_key, button)
        });
        all.collect()
    }

    fn asked(
        &self,
        step: Option<&AgentStep>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let asks = self.asks.clone()?;
        if step.is_some_and(AgentStep::is_busy) {
            return None;
        }
        let (words, yes) = asks.question(&self.agent);
        let no = cx.listener(|this, _, _, cx| {
            this.asks = None;
            cx.notify();
        });
        let says_yes = cx.listener(move |this, _, _, cx| {
            let action = match &asks {
                Asks::Remove => AgentAction::Remove,
                Asks::SignOut(account) => {
                    this.leaves = account.as_ref().map(|it| it.id.clone());
                    let account = this.leaves.clone();
                    AgentAction::SignOut { account }
                }
            };
            this.asks = None;
            let store = this.store.clone();
            store.update(cx, |store, cx| store.agent_action(&this.agent, action, cx));
            cx.notify();
        });
        let presses = (Box::new(no) as Press, Box::new(says_yes) as Press);
        Some(question("agent-asks", words, yes, presses, p))
    }

    pub(crate) fn row_in_settings(
        &mut self,
        status: Option<&HarnessStatus>,
        step: Option<&AgentStep>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stands = self.stands(status, step, cx);
        let button = self.main_button(status, step, p, cx);
        let has_lines = says_accounts(&self.agent)
            && !crate::host::IS_WEB
            && status.is_some_and(|status| status.installed && status.error.is_none());
        let lines = match has_lines {
            true => self.account_lines(step, p, cx),
            false => Vec::new(),
        };
        let below = self.below(step, p, window, cx);
        let asked = self.asked(step, p, cx);
        let said = named(&self.agent, &stands);
        let here = cx.entity().downgrade();
        let more = self
            .button(buttons::glyph, "agent-more", "")
            .icon(IconName::Ellipsis)
            .tip("More")
            .accessibility_label(format!("{}, its menu", agent_name(&self.agent)))
            .dropdown_menu(move |menu, _, cx| match here.upgrade() {
                Some(here) => here.update(cx, |card, cx| card.menu(menu, cx)),
                None => menu,
            });
        let has_plugins = self.has_plugins(status, cx);
        let is_busy = step.is_some_and(AgentStep::is_busy);
        // (One that is ready is there for them; else its button goes first.)
        let opens_plugins = has_plugins && button.is_none() && stands.is_ready && !is_busy;
        let plugins = has_plugins.then(|| {
            let button = self.flat("agent-plugins", "Plugins & skills", cx);
            let name = format!("{} plugins and skills", agent_name(&self.agent));
            button
                .accessibility_label(name)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(RowEvent::Plugins)))
        });
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(stands.is_missing, |d| d.opacity(0.5))
                    .child(agent_name(&self.agent)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(match (stands.is_ready, stands.is_broken) {
                        (true, _) => p.foreground,
                        (_, true) => p.danger,
                        _ => p.muted_foreground,
                    })
                    .child(match opens_plugins {
                        true => stands.words.into_any_element(),
                        false => super::selectable(stands.words).into_any_element(),
                    }),
            );
        let group = SharedString::from(said.clone());
        let words = words.debug_selector(move || said);
        let logo = crate::brand::agent_logo(self.agent.as_str(), px(LOGO), p);
        let under = |content: AnyElement| div().pl(px(WORDS_AT)).child(content);
        (v_flex().id(self.id("row")).holds(group))
            .w_full()
            .child(
                h_flex()
                    .min_h(px(52.))
                    .items_center()
                    .child(
                        h_flex()
                            .id(self.id("opens"))
                            .flex_1()
                            .min_w_0()
                            .min_h(px(52.))
                            .items_center()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(WORDS_AT))
                                    .when(stands.is_missing, |d| d.opacity(0.45))
                                    .child(logo),
                            )
                            .child(words)
                            .when(opens_plugins, |d| {
                                d.says_quietly(agent_name(&self.agent))
                                    .cursor_pointer()
                                    .claims_press()
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RowEvent::Plugins)))
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .children(button)
                            .children(plugins)
                            .child(more),
                    ),
            )
            .children(lines.into_iter().map(under))
            .children(asked.map(|asked| under(opens(self.id("asks"), asked)).pb_2()))
            .children(below.map(|(what, below)| under(opens(self.id(what), below)).pb_3()))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(state: AccountState, label: Option<&str>) -> AgentAccount {
        AgentAccount {
            id: "it".into(),
            name: "GitHub Copilot".into(),
            label: label.map(Into::into),
            state,
        }
    }

    #[test]
    fn a_ready_agent_says_how_it_is_paid() {
        let line = |agent: &str, accounts: Option<&[AgentAccount]>, keys| {
            let is_key = |list: &[AgentAccount]| list[0].state == AccountState::Key;
            let own = agent == "codex" && accounts.is_some_and(is_key);
            ready_line(&HarnessId(agent.into()), accounts, keys, own)
        };
        let claude = HarnessId("claude".into());
        let with_key = ready_line(&claude, None, Some(0), true);
        assert_eq!(with_key, "✓ Ready · your API key");
        assert_eq!(line("claude", None, None), "✓ Ready · your Claude plan");
        assert_eq!(line("codex", None, None), "✓ Ready · your ChatGPT sign-in");
        assert_eq!(line("kiro", None, Some(2)), "✓ Ready");
        for (state, words) in [
            (AccountState::SignedIn, "✓ Ready · your ChatGPT sign-in"),
            (AccountState::Key, "✓ Ready · your API key"),
            (AccountState::Other, "✓ Ready"),
        ] {
            assert_eq!(line("codex", Some(&[account(state, None)]), None), words);
        }
        // OpenCode works without an account, on keys.
        let (is_in, ended) = (
            account(AccountState::SignedIn, None),
            account(AccountState::Ended, None),
        );
        for (accounts, keys, words) in [
            (None, Some(1), "✓ Ready"),
            (Some(vec![]), None, "✓ Ready · your keys below"),
            (
                Some(vec![]),
                Some(0),
                "✓ Ready · your keys below · none yet",
            ),
            (
                Some(vec![ended.clone()]),
                Some(1),
                "✓ Ready · your keys below · 1 service",
            ),
            (
                Some(vec![]),
                Some(3),
                "✓ Ready · your keys below · 3 services",
            ),
            (
                Some(vec![is_in.clone(), ended]),
                Some(0),
                "✓ Ready · 1 account",
            ),
            (
                Some(vec![is_in.clone()]),
                Some(1),
                "✓ Ready · 1 account · 1 service below",
            ),
            (
                Some(vec![is_in.clone(), is_in]),
                Some(2),
                "✓ Ready · 2 accounts · 2 services below",
            ),
        ] {
            assert_eq!(line("opencode", accounts.as_deref(), keys), words);
        }
    }

    #[test]
    fn an_account_says_whose_it_is() {
        let line = |agent: &str, state, label| {
            let agent = HarnessId(agent.into());
            account_line(&account(state, label), &agent)
        };
        let out = Some("Sign Out…");
        for (agent, state, label, words, button) in [
            (
                "codex",
                AccountState::SignedIn,
                Some("a@b"),
                "Signed in as a@b",
                out,
            ),
            ("codex", AccountState::SignedIn, None, "Signed in", out),
            (
                "codex",
                AccountState::SignedOut,
                None,
                "Not signed in",
                Some("Sign In"),
            ),
            (
                "codex",
                AccountState::Key,
                None,
                "Codex uses an API key",
                None,
            ),
            (
                "codex",
                AccountState::Other,
                None,
                "Codex is signed in another way",
                None,
            ),
            (
                "opencode",
                AccountState::SignedIn,
                Some("work"),
                "work",
                out,
            ),
            (
                "opencode",
                AccountState::Ended,
                Some("work"),
                "Sign-in ended · work",
                out,
            ),
            ("opencode", AccountState::Ended, None, "Sign-in ended", out),
        ] {
            assert_eq!(line(agent, state, label), (words.to_owned(), button));
        }
    }

    #[test]
    fn a_question_names_what_goes() {
        let ask = |agent: &str, asks: Asks| asks.question(&HarnessId(agent.into())).0;
        let mine = account(AccountState::SignedIn, Some("work"));
        assert_eq!(
            ask("opencode", Asks::SignOut(Some(mine.clone()))),
            "Sign OpenCode out of GitHub Copilot (work)? You can sign in again in your browser. Its chats stay."
        );
        assert_eq!(
            ask("codex", Asks::SignOut(Some(mine))),
            "Sign out of ChatGPT? Codex can\u{2019}t work until you sign in again in your browser. Its chats stay."
        );
        assert!(ask("claude", Asks::SignOut(None)).starts_with("Sign out of Claude Code?"));
    }
}
