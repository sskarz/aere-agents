// Changed for Aere Agents: new here.
//! Setting up an agent and signing in to it, as the first start (`first_start.rs`) and Settings ▸ Agents show it. The engine does the work and
//! says how far it is (`Topic::AgentSetup`); nothing here asks for it. What only Settings shows of an agent is in `settings/agent_row.rs`.

use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::settings::agent_keys::KeysView;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, Context, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::{
    AccountState, AgentAccount, AgentAction, AgentSetup, AgentStep, HarnessId, HarnessStatus,
    KeyChange, Request, Response, SecretString, ServiceKeys, SignInWay, Topic, key_service_of,
};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use web_time::Instant;

/// What comes in under a row opens in this time.
const OPENS: Duration = Duration::from_millis(180);
/// More room than what comes in under a row ever takes.
const BELOW: f32 = 160.;

/// What this window knows of the agents that are being set up.
#[derive(Default)]
pub struct Setups {
    all: Vec<AgentSetup>,
    pub(crate) sub: Option<u64>,
    /// Set up from this window: signing in comes right after it.
    goes_on: HashSet<HarnessId>,
    /// Their sign-in just ended, and nobody gave it up here.
    came_back: HashSet<HarnessId>,
    accounts: HashMap<HarnessId, Accounts>,
    /// The person's own keys, as the engine said them last.
    pub(crate) keys: Option<ServiceKeys>,
    /// Said under the agents in Settings, about what was done last.
    pub(crate) said: Option<String>,
}

/// Who is signed in to an agent, as it said last itself.
#[derive(Default)]
pub(crate) struct Accounts {
    /// `None`: it hasn't said.
    pub(crate) list: Option<Vec<AgentAccount>>,
    /// It gave no answer when it was asked last.
    pub(crate) is_unsure: bool,
    is_being_asked: bool,
    asked: Option<Instant>,
}

/// An agent is asked about its accounts no more often than this, unless the person wants it.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// The agents that say themselves who is signed in to them.
pub(crate) fn says_accounts(agent: &HarnessId) -> bool {
    matches!(agent.as_str(), HarnessId::CODEX | HarnessId::OPENCODE)
}

/// Whether somebody could talk to the agent now.
pub(crate) fn is_ready(status: &HarnessStatus, agent: &HarnessId) -> bool {
    status.installed && !needs_sign_in(status, agent)
}

pub(crate) fn needs_sign_in(status: &HarnessStatus, agent: &HarnessId) -> bool {
    // (OpenCode has models that ask for no sign-in.)
    let signed_out = status.auth.as_ref().is_some_and(|auth| !auth.signed_in);
    signed_out && agent.as_str() != HarnessId::OPENCODE
}

/// The site that `page` is on, as the person knows it.
fn site(page: &str) -> &str {
    let rest = page.split_once("://").map_or(page, |(_, rest)| rest);
    let place = rest.split(['/', '\\', '?', '#']).next().unwrap_or(rest);
    let host = place.rsplit('@').next().unwrap_or(place);
    host.split(':').next().unwrap_or(host)
}

/// How much of the bar is full.
pub(crate) fn share(step: &AgentStep) -> f32 {
    match step {
        AgentStep::Downloading { done, total } if *total > 0 => {
            0.9 * (*done as f64 / *total as f64).min(1.) as f32
        }
        AgentStep::Unpacking => 0.93,
        AgentStep::Starting => 0.98,
        _ => 0.0,
    }
}

impl AppStore {
    /// Connected: hears of every agent that is being set up from now on.
    pub(crate) fn follow_agent_setups(&mut self) {
        // (Nothing for a browser to do or to know.)
        if !crate::host::IS_WEB {
            self.agent_setups.sub = (self.client()).map(|c| c.subscribe(Topic::AgentSetup));
        }
    }

    pub(crate) fn on_agent_setups(
        &mut self,
        sub: u64,
        all: Vec<AgentSetup>,
        cx: &mut Context<Self>,
    ) {
        if self.agent_setups.sub != Some(sub) {
            return;
        }
        let before = std::mem::replace(&mut self.agent_setups.all, all);
        for AgentSetup { harness, step } in before {
            let now = self.agent_step(&harness);
            // It is there now, or signed in to, or neither.
            if step.is_busy() && !now.is_some_and(AgentStep::is_busy) {
                if now.is_none() && matches!(step, AgentStep::SigningIn { .. }) {
                    self.agent_setups.came_back.insert(harness.clone());
                }
                self.pays_another_way(harness.as_str(), cx);
                if matches!(step, AgentStep::SigningIn { .. }) {
                    // (It takes the key's place.)
                    self.looks_at_keys(cx);
                }
            }
        }
        cx.notify();
    }

    /// Again, where they are shown.
    fn looks_at_keys(&mut self, cx: &mut Context<Self>) {
        if self.agent_setups.keys.is_none() {
            return;
        }
        self.request_result(Request::ServiceKeys, cx, |store, answer, cx| {
            if let Ok(Response::ServiceKeys { keys }) = answer {
                store.agent_setups.keys = Some(keys);
                cx.notify();
            }
        });
    }

    /// Whoever typed the key that is still tried closed its card, which may be gone by the time of the answer.
    pub(crate) fn calls_key_off(&mut self, of: Option<&'static str>, cx: &mut Context<Self>) {
        let agent = of.map(|agent| HarnessId(agent.into()));
        let change = KeyChange::Cancel { agent };
        self.request_result(Request::ChangeKeys { change }, cx, move |store, _, cx| {
            // (It may just have been kept, also by the agent itself.)
            if let Some(agent) = of {
                store.pays_another_way(agent, cx);
            }
            store.looks_at_keys(cx);
        });
    }

    /// `agent` may be signed in to another account, or with a key: that decides which models there are, too.
    pub(crate) fn pays_another_way(&mut self, agent: &str, cx: &mut Context<Self>) {
        let agent = HarnessId(agent.into());
        self.signed_out_explicitly.remove(&agent);
        self.bump_auth_gen(&agent);
        self.ask_accounts(&agent, true, cx);
        self.invalidate_models(&agent, false, cx);
        self.clear_plan_limits(&agent, cx);
        self.probe_harness(agent, cx);
    }

    /// What goes on with `agent`, or what went wrong.
    pub(crate) fn agent_step(&self, agent: &HarnessId) -> Option<&AgentStep> {
        let mut all = self.agent_setups.all.iter();
        all.find(|one| one.harness == *agent).map(|one| &one.step)
    }

    pub(crate) fn agent_action(
        &mut self,
        agent: &HarnessId,
        action: AgentAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            AgentAction::SetUp => {
                self.signed_out_explicitly.remove(agent);
                self.bump_auth_gen(agent);
                self.schedule_plan_limits_reset(cx);
                let _ = self.agent_setups.goes_on.insert(agent.clone());
                cx.notify();
            }
            AgentAction::SignIn { .. } => {
                self.signed_out_explicitly.remove(agent);
                self.bump_auth_gen(agent);
                self.schedule_plan_limits_reset(cx);
                self.agent_setups.goes_on.remove(agent);
                cx.notify();
            }
            AgentAction::SignOut { .. } => {
                self.signed_out_explicitly.insert(agent.clone());
                self.bump_auth_gen(agent);
                self.agent_setups.goes_on.remove(agent);
                self.invalidate_models(agent, false, cx);
                self.clear_plan_limits(agent, cx);
            }
            AgentAction::Code { .. } => {}
            _ => drop(self.agent_setups.goes_on.remove(agent)),
        }
        self.agent_setups.said = None;
        let (harness, agent) = (agent.clone(), agent.clone());
        let look = action == AgentAction::Remove;
        let body = Request::SetUpAgent { harness, action };
        self.request_result(body, cx, move |store, result, cx| {
            match result {
                Err(err) => {
                    store.agent_setups.goes_on.remove(&agent);
                    store.fail(err.message, cx);
                }
                Ok(_) if !look => return,
                Ok(_) => {}
            }
            store.probe_harness(agent, cx);
        });
    }

    pub(crate) fn sign_in_to(&mut self, agent: &HarnessId, cx: &mut Context<Self>) {
        let from_elsewhere = self.is_elsewhere();
        self.agent_action(agent, AgentAction::SignIn { from_elsewhere }, cx);
    }

    /// The engine looked at the agent again.
    pub(crate) fn agent_looked_at(&mut self, agent: &HarnessId, cx: &mut Context<Self>) {
        if self.agent_step(agent).is_some_and(AgentStep::is_busy) {
            return;
        }
        let goes_on = self.agent_setups.goes_on.remove(agent);
        let came_back = self.agent_setups.came_back.remove(agent);
        let status = self.harness_status.get(agent);
        let signs_in = goes_on
            && status.is_some_and(|status| {
                let in_app = status.auth.as_ref().is_some_and(|auth| auth.in_app);
                status.installed && in_app && needs_sign_in(status, agent)
            });
        if signs_in {
            self.sign_in_to(agent, cx);
        } else if came_back
            && let Some(status) = status
            && status.auth.as_ref().is_some_and(|auth| auth.signed_in)
        {
            let name = agent_name(agent);
            let said = format!("You\u{2019}re signed in to {name}. Start a new chat with it.");
            self.agent_setups.said = Some(said);
        }
    }

    /// Whether `agent` is signed in with a key of the person's own.
    pub(crate) fn has_own_key(&self, agent: &HarnessId) -> bool {
        let is_key = |it: &AgentAccount| it.state == AccountState::Key;
        let says = self.accounts(agent).and_then(|it| it.list.as_ref());
        let keys = self.agent_setups.keys.as_ref();
        says.is_some_and(|list| list.iter().any(is_key))
            || keys.is_some_and(|keys| keys.of_agent(agent).is_some())
    }

    pub(crate) fn accounts(&self, agent: &HarnessId) -> Option<&Accounts> {
        self.agent_setups.accounts.get(agent)
    }

    /// Has `agent` say who is signed in to it, if it can. `now`: also if it was asked a moment ago.
    pub(crate) fn ask_accounts(&mut self, agent: &HarnessId, now: bool, cx: &mut Context<Self>) {
        let is_there = is_there(self.harness_status.get(agent));
        if crate::host::IS_WEB || !says_accounts(agent) || !is_there {
            return;
        }
        let known = self.agent_setups.accounts.entry(agent.clone()).or_default();
        let is_fresh = known
            .asked
            .is_some_and(|at| at.elapsed() < ASKED_AGAIN_AFTER);
        if (is_fresh && !now) || (known.is_being_asked && !now) {
            return;
        }
        let asked = Instant::now();
        (known.asked, known.is_being_asked) = (Some(asked), true);
        let harness = agent.clone();
        let agent = agent.clone();
        self.request_result(
            Request::AgentAccounts { harness },
            cx,
            move |store, result, cx| {
                let known = store.agent_setups.accounts.entry(agent).or_default();
                if known.asked != Some(asked) {
                    // (It was asked again since: that answer counts.)
                    return;
                }
                known.is_being_asked = false;
                // (Without an answer, what it said before stands.)
                known.is_unsure = match result {
                    Ok(Response::AgentAccounts { accounts }) => {
                        known.list = Some(accounts);
                        false
                    }
                    _ => true,
                };
                cx.notify();
            },
        );
        cx.notify();
    }
}

fn is_there(status: Option<&HarnessStatus>) -> bool {
    status.is_some_and(|status| status.installed)
}

/// The agent's own name for itself.
pub(crate) fn agent_name(agent: &HarnessId) -> &'static str {
    let mut all = crate::settings::agents().iter();
    let known = all.find(|(id, _)| *id == agent.as_str());
    known.map_or_else(|| crate::workspace::harness_name(agent), |(_, name)| name)
}

/// An agent: how it stands with it, and the one thing to do about that.
pub(crate) struct AgentCard {
    pub(crate) store: Entity<AppStore>,
    pub(crate) agent: HarnessId,
    /// In Settings it is a row with a menu, and with the agent's accounts under it.
    in_settings: bool,
    /// The page was opened from here, and may give the person a code to bring back.
    opened: bool,
    /// A way to sign in was picked here: its page opens here too.
    picked: bool,
    /// In Settings: what the person is asked before it is done.
    pub(crate) asks: Option<crate::settings::agent_row::Asks>,
    /// The account that was last signed out of from here.
    pub(crate) leaves: Option<String>,
    code: Option<(Entity<InputState>, Subscription)>,
    /// The card for a key of the person's own, while it is open.
    pub(crate) own_key: Option<(Entity<KeysView>, Subscription)>,
    _store: Subscription,
}

impl AgentCard {
    pub(crate) fn new(
        store: &Entity<AppStore>,
        agent: HarnessId,
        in_settings: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        AgentCard {
            _store: cx.observe(store, |this, _, cx| {
                this.opens_page(cx);
                cx.notify()
            }),
            store: store.clone(),
            agent,
            in_settings,
            opened: false,
            picked: false,
            asks: None,
            leaves: None,
            code: None,
            own_key: None,
        }
    }

    pub(crate) fn agent(&self) -> &HarnessId {
        &self.agent
    }

    /// Once a way to sign in was picked and its page is known. (The agents that are signed in to by their own program have that open it.)
    fn opens_page(&mut self, cx: &mut Context<Self>) {
        let step = self.store.read(cx).agent_step(&self.agent).cloned();
        if !matches!(step, Some(AgentStep::SigningIn { .. })) {
            // The next one has a page and a code of its own.
            (self.opened, self.code) = (false, None);
        }
        if !self.picked {
            return;
        }
        let page = match step {
            Some(AgentStep::Choosing { .. } | AgentStep::SigningIn { page: None, .. }) => return,
            Some(AgentStep::SigningIn { page, .. }) => page,
            _ => None,
        };
        self.picked = false;
        if let Some(page) = page {
            crate::file_links::open_outside(&page, cx);
            self.opened = true;
        }
    }

    pub(crate) fn id(&self, what: &str) -> SharedString {
        format!("{what}-{}", self.agent.as_str()).into()
    }

    pub(crate) fn does(
        &self,
        what: impl Fn(&mut AppStore, &HarnessId, &mut Context<AppStore>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static {
        cx.listener(move |this, _, _, cx| {
            (this.opened, this.picked, this.asks) = (false, false, None);
            this.own_key = None;
            let agent = this.agent.clone();
            this.store.update(cx, |store, cx| what(store, &agent, cx));
        })
    }

    /// `look`: one of [`buttons`].
    pub(crate) fn button(
        &self,
        look: fn(SharedString) -> Button,
        what: &str,
        label: impl Into<SharedString>,
    ) -> Button {
        self.named(look(self.id(what)).on_row(), what, label)
    }

    pub(crate) fn flat(
        &self,
        what: &str,
        label: impl Into<SharedString>,
        cx: &gpui_kit::App,
    ) -> Button {
        self.named(buttons::flat(self.id(what), cx), what, label)
    }

    fn named(&self, button: Button, what: &str, label: impl Into<SharedString>) -> Button {
        let id = self.id(what);
        button.label(label).debug_selector(move || id.into())
    }

    pub(crate) fn cancel(&self, cx: &mut Context<Self>) -> Button {
        let does = self.does(|s, a, cx| s.agent_action(a, AgentAction::Cancel, cx), cx);
        self.button(buttons::soft, "agent-cancel", "Cancel")
            .on_click(does)
    }

    /// Whether the agent, which is there, can be signed in with a key instead, and isn't.
    pub(crate) fn takes_own_key(&self, cx: &gpui_kit::App) -> bool {
        !crate::host::IS_WEB
            && key_service_of(&self.agent).is_some()
            && !self.store.read(cx).has_own_key(&self.agent)
    }

    pub(crate) fn opens_own_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asks = None;
        let card = cx.new(|cx| KeysView::for_agent(&self.store, &self.agent, window, cx));
        let closes = cx.observe(&card, |this, card, cx| {
            if !card.read(cx).has_card() {
                this.own_key = None;
            }
            cx.notify();
        });
        self.own_key = Some((card, closes));
        cx.notify();
    }

    /// The last way to sign in, beside the agent's own.
    pub(crate) fn own_key_button(&self, cx: &Context<Self>) -> Option<Button> {
        let is_offered = self.own_key.is_none() && self.takes_own_key(cx);
        let opens = cx.listener(|this, _, window, cx| this.opens_own_key(window, cx));
        let button = || self.button(buttons::bare, "agent-own-key", "Use an API key");
        is_offered.then(|| button().on_click(opens))
    }

    /// At the right end of the row.
    fn control(
        &self,
        status: Option<&HarnessStatus>,
        step: Option<&AgentStep>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let quiet = |words: &'static str| {
            let words = div().text_sm().text_color(p.muted_foreground).child(words);
            words.into_any_element()
        };
        let spinner = || {
            crate::spinner::Spinner::new()
                .small()
                .color(p.muted_foreground)
        };
        let again = |label, of_signing_in| match step {
            Some(AgentStep::Failed { signing_in, .. }) if *signing_in == of_signing_in => {
                "Try again"
            }
            _ => label,
        };
        match (step, status) {
            (Some(AgentStep::Choosing { .. }), _) => self.cancel(cx).into_any_element(),
            (Some(AgentStep::SigningOut), _) => spinner().into_any_element(),
            (Some(AgentStep::SigningIn { .. }), _) => h_flex()
                .gap_2()
                .items_center()
                .child(spinner())
                .child(self.cancel(cx))
                .into_any_element(),
            (Some(step), _) if step.is_busy() => h_flex()
                .gap_2()
                .items_center()
                .child(bar(share(step), p))
                .child(self.cancel(cx))
                .into_any_element(),
            (_, None) => spinner().into_any_element(),
            (_, Some(status)) if !status.installed => {
                if !status.can_be_set_up || crate::host::IS_WEB {
                    return quiet("Not installed");
                }
                let does = self.does(|s, a, cx| s.agent_action(a, AgentAction::SetUp, cx), cx);
                self.flat("agent-set-up", again("Set up", false), cx)
                    .on_click(does)
                    .into_any_element()
            }
            (_, Some(status)) => {
                let auth = status.auth.clone().filter(|_| !crate::host::IS_WEB);
                let ready = is_ready(status, &self.agent);
                let tick = || {
                    Icon::new(IconName::Check)
                        .small()
                        .text_color(p.foreground)
                        .into_any_element()
                };
                if ready {
                    return tick();
                }
                let sign_in = auth.and_then(|auth| {
                    let command = auth.login_command.filter(|_| !auth.in_app);
                    if !auth.in_app && command.is_none() {
                        return None;
                    }
                    let does = self.does(
                        move |store, agent, cx| match &command {
                            Some(command) => {
                                store.run_login_command(agent.clone(), command.clone(), cx)
                            }
                            None => store.sign_in_to(agent, cx),
                        },
                        cx,
                    );
                    let label = again("Sign in", true);
                    Some(self.flat("agent-sign-in", label, cx).on_click(does))
                });
                let sign_in = match sign_in {
                    Some(button) => button.into_any_element(),
                    None => quiet("Not signed in"),
                };
                let along = h_flex().gap_1().items_center();
                along
                    .children(self.own_key_button(cx))
                    .child(sign_in)
                    .into_any_element()
            }
        }
    }

    /// Under the row, while there is something to say or to do.
    pub(crate) fn below(
        &mut self,
        step: Option<&AgentStep>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(&'static str, AnyElement)> {
        if let Some((card, _)) = &self.own_key {
            return Some(("key", card.clone().into_any_element()));
        }
        let (page, code, takes_code) = match step? {
            AgentStep::Failed { reason, .. } => {
                let reason = crate::settings::selectable(reason.clone());
                let words = div().flex_1().min_w_0().text_sm().text_color(p.danger);
                // Seen, it goes: from every window.
                let seen = self.does(|s, a, cx| s.agent_action(a, AgentAction::Cancel, cx), cx);
                let id = self.id("agent-seen");
                let close = buttons::close(id.clone()).debug_selector(move || id.into());
                let line = h_flex()
                    .gap_2()
                    .items_start()
                    .child(words.child(reason))
                    .child(close.on_click(seen))
                    .debug_selector(|| "agent-failed".into());
                return Some(("failed", line.into_any_element()));
            }
            AgentStep::SigningIn {
                page,
                code,
                takes_code,
            } => (page.clone()?, code.clone(), *takes_code),
            AgentStep::Choosing { ways } => return Some(("ways", self.ways(ways, p, cx))),
            _ => return None,
        };
        // The agent opened its page itself, unless the person sits elsewhere or has to take a code there.
        let is_open = code.is_none() && !self.store.read(cx).is_elsewhere();
        let takes_now = takes_code && (self.opened || is_open);
        // (One main button: once the code is to be typed, that's Send code.)
        let open = match is_open {
            true => {
                let again = "Open the sign-in page".to_owned();
                self.button(buttons::bare, "agent-page", again)
            }
            false => {
                let look = [buttons::main, buttons::soft][usize::from(takes_now)];
                self.button(look, "agent-page", format!("Open {}", site(&page)))
            }
        };
        let open = open.on_click(cx.listener(move |this, _, _, cx| {
            crate::file_links::open_outside(&page, cx);
            this.opened = true;
            cx.notify();
        }));
        let field = (takes_code && (self.opened || !is_open)).then(|| self.code_field(window, cx));
        let look = [buttons::soft, buttons::main][usize::from(takes_now)];
        let hint = (self.agent.as_str() == HarnessId::ANTIGRAVITY).then(|| {
            let hint = "Google may ask you to make sure you downloaded Antigravity from Google. That\u{2019}s Google\u{2019}s usual check for Antigravity: press Sign in.";
            div().text_xs().text_color(p.muted_foreground).child(hint)
        });
        let leaves_key = self.store.read(cx).has_own_key(&self.agent).then(|| {
            let name = agent_name(&self.agent);
            let words = format!(
                "{name} uses your API key. Sign in with an account, and it uses that one from then on."
            );
            let id = self.id("agent-leaves-key");
            let words = div().text_xs().text_color(p.muted_foreground).child(words);
            words.debug_selector(move || id.into())
        });
        // (Where the person picked a way, that was said over the ways.)
        let has_ways = matches!(self.agent.as_str(), HarnessId::CLAUDE | HarnessId::OPENCODE);
        let about = (!has_ways).then(|| {
            let words = intro(&self.agent).map(|intro| format!("{intro} "));
            let words = format!("{}{}", words.unwrap_or_default(), trust(&self.agent));
            div().text_xs().text_color(p.muted_foreground).child(words)
        });
        let lines =
            v_flex()
                .gap_2()
                .children(leaves_key)
                .children(about)
                .children(hint)
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .when(is_open, |d| {
                            let words = "Finish in your browser";
                            d.child(div().text_sm().text_color(p.muted_foreground).child(words))
                        })
                        .when_some(code, |d, code| d.child(self.code_shown(code, p)))
                        .child(open),
                )
                .children(field.map(|field| {
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&field).small()))
                        .child(self.button(look, "agent-code", "Send code").on_click(
                            cx.listener(|this, _, window, cx| this.send_code(window, cx)),
                        ))
                }));
        Some(("page", lines.into_any_element()))
    }

    /// The ways to sign in to pick from.
    fn ways(&self, ways: &[SignInWay], p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let all = ways.iter().enumerate().map(|(ix, way)| {
            let id = way.id.clone();
            let picks = cx.listener(move |this, _, _, cx| {
                let way = id.clone();
                // (The others' own programs open it.)
                this.picked = this.agent.as_str() == HarnessId::OPENCODE;
                this.store.clone().update(cx, |store, cx| {
                    store.agent_action(&this.agent, AgentAction::Pick { way }, cx)
                });
            });
            let done = way.is_done.then(|| {
                let words = div().text_xs().text_color(p.muted_foreground);
                words.child("Signed in")
            });
            let look = match way.is_first {
                true => buttons::main,
                false => buttons::soft,
            };
            let button = self.button(look, &format!("agent-way-{ix}"), way.label.clone());
            h_flex()
                .gap_2()
                .items_center()
                .child(button.on_click(picks))
                .children(done)
        });
        let quiet = || div().text_xs().text_color(p.muted_foreground);
        let intro = intro(&self.agent).map(|intro| quiet().child(intro));
        v_flex()
            .gap_2()
            .children(intro)
            .children(all)
            .child(quiet().child(trust(&self.agent)))
            .into_any_element()
    }

    /// What the person types on the page.
    fn code_shown(&self, code: String, p: &Palette) -> impl IntoElement + use<> {
        let copied = code.clone();
        h_flex()
            .gap_1()
            .items_center()
            .child(
                div()
                    .font_family(p.mono.clone())
                    .font_weight(FontWeight::BOLD)
                    .text_lg()
                    .child(crate::settings::selectable(code))
                    .debug_selector(|| "agent-shown-code".into()),
            )
            .child(
                buttons::copy_glyph(self.id("agent-copy"), "Copy", move || copied.clone()).small(),
            )
    }

    fn code_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((field, _)) = &self.code {
            return field.clone();
        }
        let field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Got a code? Paste it here"));
        let entered = cx.subscribe_in(&field, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send_code(window, cx);
            }
        });
        field.update(cx, |field, cx| field.focus(window, cx));
        self.code = Some((field.clone(), entered));
        field
    }

    fn send_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((field, _)) = &self.code else { return };
        let typed = field.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            return;
        }
        field.update(cx, |field, cx| field.set_value("", window, cx));
        let code = SecretString::new(typed);
        let agent = self.agent.clone();
        self.store.update(cx, |store, cx| {
            store.agent_action(&agent, AgentAction::Code { code }, cx)
        });
    }
}

/// Why the person signs in to it, before they pick how.
fn intro(agent: &HarnessId) -> Option<&'static str> {
    Some(match agent.as_str() {
        HarnessId::CLAUDE => "Claude Code needs you signed in. Pick how you pay for Claude.",
        HarnessId::CODEX => "Codex uses your ChatGPT plan.",
        HarnessId::ANTIGRAVITY => {
            "Antigravity needs you signed in to your Google account before it can chat."
        }
        HarnessId::COPILOT => "GitHub Copilot needs you signed in to your GitHub account.",
        HarnessId::OPENCODE => {
            "OpenCode works with local models and your own keys already. Sign in to add an account you pay for."
        }
        _ => return None,
    })
}

/// Who gets the password.
fn trust(agent: &HarnessId) -> String {
    let name = agent_name(agent);
    format!(
        "You sign in on the provider\u{2019}s own page. {name} keeps you signed in; Aere never sees your password."
    )
}

/// `share` of it is full.
pub(crate) fn bar(share: f32, p: &Palette) -> impl IntoElement + use<> {
    let full = div().h_full().rounded_full().bg(p.accent);
    div()
        .w(px(110.))
        .h(px(4.))
        .rounded_full()
        .bg(p.border)
        .child(full.w(relative(share)))
}

/// Comes in under what is there already, instead of popping up.
pub(crate) fn opens(id: impl Into<SharedString>, content: AnyElement) -> AnyElement {
    opens_with(id, false, content)
}

/// Same as [`opens`], passing `content` straight through under Reduce Motion.
pub(crate) fn opens_with(
    id: impl Into<SharedString>,
    reduced: bool,
    content: AnyElement,
) -> AnyElement {
    if reduced {
        return content;
    }
    div()
        .w_full()
        .overflow_hidden()
        .child(content)
        .with_animation(id.into(), Animation::new(OPENS), |d, along| {
            // (Done, it is as high as it is.)
            d.opacity(along)
                .when(along < 1., |d| d.max_h(px(BELOW * along)))
        })
        .into_any_element()
}

impl Render for AgentCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let store = self.store.read(cx);
        let status = store.harness_status.get(&self.agent).cloned();
        let step = store.agent_step(&self.agent).cloned();
        if self.in_settings {
            return self.row_in_settings(status.as_ref(), step.as_ref(), &p, window, cx);
        }
        let said = self.said(status.as_ref(), step.as_ref(), cx);
        let control = self.control(status.as_ref(), step.as_ref(), &p, cx);
        let below = self.below(step.as_ref(), &p, window, cx);
        (v_flex().id(self.id("row")).holds(said))
            .w_full()
            .child(
                h_flex()
                    .min_h(px(44.))
                    .gap_3()
                    .items_center()
                    .child(crate::brand::agent_logo(self.agent.as_str(), px(20.), &p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(crate::workspace::harness_name(&self.agent)),
                    )
                    .child(div().flex_none().child(control)),
            )
            .children(below.map(|(what, below)| {
                let below = div().pl(px(32.)).pb_3().child(below);
                opens_with(
                    self.id(what),
                    crate::theme::reduce_motion(cx),
                    below.into_any_element(),
                )
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_names_the_site_it_leads_to() {
        for (page, is_on) in [
            ("https://claude.ai/oauth/authorize?code=true", "claude.ai"),
            ("https://github.com", "github.com"),
            ("https://claude.ai@evil.example:8443/x", "evil.example"),
            ("https://evil.example?@claude.ai/", "evil.example"),
            ("https://evil.example\\@claude.ai/", "evil.example"),
        ] {
            assert_eq!(site(page), is_on);
        }
    }

    #[test]
    fn the_bar_only_grows() {
        let fetched = |done, total| AgentStep::Downloading { done, total };
        let shares: Vec<f32> = [
            fetched(0, 0),
            fetched(50, 100),
            fetched(100, 100),
            AgentStep::Unpacking,
            AgentStep::Starting,
        ]
        .iter()
        .map(share)
        .collect();
        assert!(shares.is_sorted_by(|a, b| a < b), "{shares:?}");
        // More came than was said.
        assert_eq!(share(&fetched(300, 100)), share(&fetched(100, 100)));
    }
}
