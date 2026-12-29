// Changed for Aere Agents: new here.
//! Setting up an agent and signing in to it, as the first start (`first_start.rs`) and Settings ▸ Agents show it. The engine does the work and
//! says how far it is (`Topic::AgentSetup`); nothing here asks for it.

use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, ClipboardItem, Context, Entity,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px, relative,
};
use loft_protocol::{
    AgentAction, AgentSetup, AgentStep, HarnessId, HarnessStatus, Request, SecretString, Topic,
};
use std::collections::HashSet;
use std::time::Duration;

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
}

/// Whether somebody could talk to the agent now.
pub(crate) fn is_ready(status: &HarnessStatus, agent: &HarnessId) -> bool {
    status.installed && !needs_sign_in(status, agent)
}

fn needs_sign_in(status: &HarnessStatus, agent: &HarnessId) -> bool {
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
fn share(step: &AgentStep) -> f32 {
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
                // (Who is signed in decides which models there are.)
                self.models.remove(&harness);
                self.probe_harness(harness, cx);
            }
        }
        cx.notify();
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
            AgentAction::SetUp => drop(self.agent_setups.goes_on.insert(agent.clone())),
            AgentAction::Code { .. } => {}
            _ => drop(self.agent_setups.goes_on.remove(agent)),
        }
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

    fn sign_in_to(&mut self, agent: &HarnessId, cx: &mut Context<Self>) {
        let from_elsewhere = self.is_elsewhere();
        self.agent_action(agent, AgentAction::SignIn { from_elsewhere }, cx);
    }

    /// The engine looked at the agent again.
    pub(crate) fn agent_looked_at(&mut self, agent: &HarnessId, cx: &mut Context<Self>) {
        if self.agent_step(agent).is_some_and(AgentStep::is_busy) {
            return;
        }
        let goes_on = self.agent_setups.goes_on.remove(agent);
        let status = self.harness_status.get(agent);
        let signs_in = goes_on
            && status.is_some_and(|status| {
                let in_app = status.auth.as_ref().is_some_and(|auth| auth.in_app);
                status.installed && in_app && needs_sign_in(status, agent)
            });
        if signs_in {
            self.sign_in_to(agent, cx);
        }
    }
}

/// An agent: how it stands with it, and the one thing to do about that.
pub(crate) struct AgentCard {
    store: Entity<AppStore>,
    agent: HarnessId,
    /// In Settings it stands under the agent's name, and says whose account it is.
    in_settings: bool,
    /// The page was opened from here, and may give the person a code to bring back.
    opened: bool,
    code: Option<(Entity<InputState>, Subscription)>,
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
            _store: cx.observe(store, |_, _, cx| cx.notify()),
            store: store.clone(),
            agent,
            in_settings,
            opened: false,
            code: None,
        }
    }

    pub(crate) fn agent(&self) -> &HarnessId {
        &self.agent
    }

    fn id(&self, what: &str) -> SharedString {
        format!("{what}-{}", self.agent.as_str()).into()
    }

    fn does(
        &self,
        what: impl Fn(&mut AppStore, &HarnessId, &mut Context<AppStore>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static {
        cx.listener(move |this, _, _, cx| {
            this.opened = false;
            let agent = this.agent.clone();
            this.store.update(cx, |store, cx| what(store, &agent, cx));
        })
    }

    fn button(&self, what: &str, label: impl Into<SharedString>) -> Button {
        let id = self.id(what);
        Button::new(id.clone())
            .small()
            .cursor_pointer()
            .label(label)
            .debug_selector(move || id.into())
    }

    fn cancel(&self, cx: &mut Context<Self>) -> Button {
        let does = self.does(|s, a, cx| s.agent_action(a, AgentAction::Cancel, cx), cx);
        self.button("agent-cancel", "Cancel").ghost().on_click(does)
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
                self.button("agent-set-up", again("Set up", false))
                    .outline()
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
                if ready && !self.in_settings {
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
                    let label = if auth.signed_in {
                        "Sign in again"
                    } else {
                        again("Sign in", true)
                    };
                    Some(self.button("agent-sign-in", label).outline().on_click(does))
                });
                match sign_in {
                    Some(button) => button.into_any_element(),
                    None if ready => tick(),
                    None => quiet("Not signed in"),
                }
            }
        }
    }

    /// Under the row, while there is something to say or to do.
    fn below(
        &mut self,
        step: Option<&AgentStep>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(&'static str, AnyElement)> {
        let (page, code, takes_code) = match step? {
            AgentStep::Failed { reason, .. } => {
                let reason = crate::settings::selectable(reason.clone());
                let words = div().flex_1().min_w_0().text_sm().text_color(p.danger);
                // Seen, it goes: from every window.
                let seen = self.does(|s, a, cx| s.agent_action(a, AgentAction::Cancel, cx), cx);
                let close = self.button("agent-seen", "").ghost().icon(IconName::X);
                let line = h_flex()
                    .gap_2()
                    .items_start()
                    .child(words.child(reason))
                    .child(close.tooltip("Close").on_click(seen))
                    .debug_selector(|| "agent-failed".into());
                return Some(("failed", line.into_any_element()));
            }
            AgentStep::SigningIn {
                page,
                code,
                takes_code,
            } => (page.clone()?, code.clone(), *takes_code),
            _ => return None,
        };
        // The agent opened its page itself, unless the person sits elsewhere or has to take a code there.
        let is_open = code.is_none() && !self.store.read(cx).is_elsewhere();
        let open = self
            .button(
                "agent-page",
                match is_open {
                    true => format!("Open {} again", site(&page)),
                    false => format!("Open {}", site(&page)),
                },
            )
            .map(|b| if is_open { b.ghost() } else { b.outline() })
            .on_click(cx.listener(move |this, _, _, cx| {
                crate::file_links::open_outside(&page, cx);
                this.opened = true;
                cx.notify();
            }));
        let field = (takes_code && (self.opened || !is_open)).then(|| self.code_field(window, cx));
        let lines =
            v_flex()
                .gap_2()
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
                        .child(self.button("agent-code", "Continue").outline().on_click(
                            cx.listener(|this, _, window, cx| this.send_code(window, cx)),
                        ))
                }));
        Some(("page", lines.into_any_element()))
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
                Button::new(self.id("agent-copy"))
                    .small()
                    .ghost()
                    .cursor_pointer()
                    .icon(IconName::Copy)
                    .tooltip("Copy")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                    }),
            )
    }

    fn code_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((field, _)) = &self.code {
            return field.clone();
        }
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Code from the page"));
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

    /// In Settings: the row's words.
    fn words(status: Option<&HarnessStatus>, step: Option<&AgentStep>) -> (String, Option<String>) {
        let words = match (step, status) {
            (Some(AgentStep::Downloading { .. }), _) => "Downloading",
            (Some(AgentStep::Unpacking | AgentStep::Starting), _) => "Setting up",
            (Some(AgentStep::SigningIn { .. }), _) => "Signing in",
            (_, None) => "",
            (_, Some(status)) if !status.installed => "Not installed",
            (_, Some(status)) => match &status.auth {
                Some(auth) if auth.signed_in => return ("Signed in".into(), auth.account.clone()),
                Some(_) => "Not signed in",
                None => "Installed",
            },
        };
        (words.into(), None)
    }
}

/// `share` of it is full.
fn bar(share: f32, p: &Palette) -> impl IntoElement + use<> {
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
        if !matches!(step, Some(AgentStep::SigningIn { .. })) {
            // The next one has a page and a code of its own.
            (self.opened, self.code) = (false, None);
        }
        let control = self.control(status.as_ref(), step.as_ref(), &p, cx);
        let below = self.below(step.as_ref(), &p, window, cx);
        let name = match self.in_settings {
            false => div()
                .font_weight(FontWeight::MEDIUM)
                .child(crate::workspace::harness_name(&self.agent))
                .into_any_element(),
            true => {
                let (words, account) = Self::words(status.as_ref(), step.as_ref());
                v_flex()
                    .text_sm()
                    .child(words)
                    .children(account.map(|account| {
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child(crate::settings::selectable(account))
                    }))
                    .into_any_element()
            }
        };
        let logo =
            (!self.in_settings).then(|| crate::brand::agent_logo(self.agent.as_str(), px(20.), &p));
        let indent = if self.in_settings { 0. } else { 32. };
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .min_h(px(44.))
                    .gap_3()
                    .items_center()
                    .children(logo)
                    .child(div().flex_1().min_w_0().child(name))
                    .child(div().flex_none().child(control)),
            )
            .children(below.map(|(what, below)| {
                let below = div().pl(px(indent)).pb_3().child(below);
                opens(self.id(what), below.into_any_element())
            }))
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
