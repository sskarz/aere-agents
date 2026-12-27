// Changed for Aere Agents: new here.
//! The first thing somebody sees of Aere: which agents are theirs, and Start. It stands where a chat would be, in the first window that has none
//! yet, and wherever there is no agent to talk to.

use crate::agent_setup::{self, AgentCard};
use crate::ink;
use crate::store::{AppStore, ConnState};
use crate::theme::Palette;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{HarnessId, HarnessStatus};

/// The agents Aere can set up. The others are listed where they are installed.
const ALWAYS: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::OPENCODE,
    HarnessId::COPILOT,
];
const WIDTH: f32 = 440.;

pub(crate) struct FirstStart {
    store: Entity<AppStore>,
    cards: Vec<Entity<AgentCard>>,
    cue: Entity<crate::cue::CueView>,
    _store: Subscription,
}

/// Whether the window begins with it: nobody has talked to an agent here yet, or there is none to talk to.
pub(crate) fn is_due(store: &AppStore) -> bool {
    if store.conn != ConnState::Connected || !store.has_workspace() || store.selected.is_some() {
        return false;
    }
    // (The first chat made a project for chats, which stays when they go.)
    let workspace = &store.workspace;
    let is_new = workspace.threads.is_empty() && workspace.projects.is_empty();
    let is_new = is_new && !crate::host::IS_WEB;
    let known = |id: &str| store.harness_status.get(&HarnessId(id.into()));
    let all = crate::settings::agents().iter().map(|(id, _)| known(id));
    let none = all
        .clone()
        .all(|agent| agent.is_some_and(|agent| !agent.installed));
    // (An agent of the person's own is one too.)
    is_new
        || (none
            && store
                .available_harnesses_all()
                .iter()
                .all(|(id, _)| !is_there(known(id))))
}

fn is_there(status: Option<&HarnessStatus>) -> bool {
    status.is_some_and(|status| status.installed)
}

/// The agent that the first chat is with: the usual one if somebody could talk to it, else the first that is ready. One whose sign-in is a
/// matter of its own (and hard to see from here) will do if there is no other.
fn starts_with(store: &AppStore) -> Option<HarnessId> {
    let usual = store.default_harness.clone();
    let mut all: Vec<HarnessId> = (store.available_harnesses_all().into_iter())
        .map(|(id, _)| HarnessId(id))
        .collect();
    all.sort_by_key(|id| *id != usual);
    let having = |test: &dyn Fn(&HarnessStatus, &HarnessId) -> bool| {
        let mut all = all.iter();
        all.find(|id| store.harness_status.get(id).is_some_and(|s| test(s, id)))
            .cloned()
    };
    having(&agent_setup::is_ready).or_else(|| {
        having(&|status, _| {
            status.installed && !status.auth.as_ref().is_some_and(|auth| auth.in_app)
        })
    })
}

impl FirstStart {
    pub(crate) fn new(
        store: &Entity<AppStore>,
        cue: Entity<crate::cue::CueView>,
        cx: &mut Context<Self>,
    ) -> Self {
        FirstStart {
            _store: cx.observe(store, |_, _, cx| cx.notify()),
            store: store.clone(),
            cards: Vec::new(),
            cue,
        }
    }

    /// The agents to show, those that came since at the end.
    fn list(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let due: Vec<HarnessId> = (crate::settings::agents().iter())
            .map(|(id, _)| HarnessId((*id).into()))
            .filter(|id| {
                let known = store.harness_status.get(id);
                (ALWAYS.contains(&id.as_str()) || is_there(known))
                    && !store.disabled_agents.contains(id.as_str())
            })
            .collect();
        for id in due {
            if !self.cards.iter().any(|card| *card.read(cx).agent() == id) {
                let card = cx.new(|cx| AgentCard::new(&self.store, id, false, cx));
                self.cards.push(card);
            }
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            if let Some(agent) = starts_with(store) {
                store.default_harness = agent;
                store.new_chat(None, cx);
            }
        });
    }
}

impl Render for FirstStart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        self.list(cx);
        let store = self.store.read(cx);
        let can_start = starts_with(store).is_some();
        // (Another computer's machines are that computer's.)
        let has_machines = !crate::host::IS_WEB && store.remote().is_none();
        let machines = has_machines.then(|| {
            let store = self.store.clone();
            Button::new("first-start-machines")
                .small()
                .ghost()
                .cursor_pointer()
                .label("Connect an iPhone or another computer")
                .on_click(move |_, _, cx| {
                    let page = Some(crate::settings::Section::Machines);
                    crate::settings::open(store.clone(), page, cx)
                })
        });
        let news = aere_cue::News {
            chat: "first start".into(),
            is_new: true,
            ..Default::default()
        };
        self.cue
            .update(cx, |cue, cx| cue.tell(&news, true, false, &p, cx));
        let edge = self.cue.read(cx).edge();
        let line = |card: &Entity<AgentCard>, first: bool| -> AnyElement {
            div()
                .when(!first, |d| d.border_t_1().border_color(p.border))
                .child(card.clone())
                .into_any_element()
        };
        let cards = (self.cards.iter().enumerate()).map(|(at, card)| line(card, at == 0));
        let title = div()
            .relative()
            .child(ink::title(34.).child("Which agents are yours?"))
            .child(ink::underline(&p));
        let sheet = v_flex()
            .relative()
            .w_full()
            .px_4()
            .py_1()
            .child(ink::sheet(p.foreground, &p))
            .children(cards);
        v_flex()
            .relative()
            .size_full()
            .items_center()
            .justify_center()
            .px_4()
            .gap(px(64.))
            .child(title)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(WIDTH))
                    .child(edge)
                    .child(sheet)
                    .child(
                        v_flex()
                            .pt_6()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("first-start")
                                    .primary()
                                    .large()
                                    .cursor_pointer()
                                    .label("Start")
                                    .disabled(!can_start)
                                    .debug_selector(|| "first-start".into())
                                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                            )
                            .children(machines),
                    ),
            )
            .child(self.cue.clone())
    }
}
