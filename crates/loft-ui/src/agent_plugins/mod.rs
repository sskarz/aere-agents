// Changed for Aere Agents: new here.
//! What the person's agents have for all of their chats: plugins, servers, skills and the rest. Settings ▸ Plugins & Skills shows and changes
//! it (`page.rs`), with a marketplace for each agent (`market.rs`) and a page for each plugin (`plugin.rs`); a project shows what is on under
//! "From your agents" (`items.rs`).
//!
//! The engine reads it and changes it: here is only what it said last, once for all who show it.

pub(crate) mod items;
mod market;
pub(crate) mod page;
mod plugin;
mod words;

use crate::project::went_away;
use crate::store::{AppStore, StoreEvent, request_in};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::{Notification, NotificationType};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, Global, Subscription,
    WeakEntity,
};
use loft_protocol::project_kit::on_a_line;
use loft_protocol::{
    AgentChange, AgentChanged, AgentHas, AgentItem, AgentPhase, AgentRead, ErrorCode, HarnessId,
    Request, Response,
};
use std::collections::HashMap;
use words::Picture;

/// Those that can have some, as their pages stand beside each other.
pub(crate) const AGENTS: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::ANTIGRAVITY,
    HarnessId::OPENCODE,
];

/// How it stands with asking for one agent.
#[derive(Default)]
struct Asked {
    /// So many times, and which answer is shown.
    count: u64,
    shown: u64,
    /// It changed while an answer was on its way.
    is_out: bool,
    is_old: bool,
    /// Those who wait until what they changed is there.
    waits: Vec<Then>,
}

type Then = Box<dyn FnOnce(&mut App)>;

pub(crate) struct Board {
    store: WeakEntity<AppStore>,
    has: HashMap<HarnessId, AgentHas>,
    asked: HashMap<HarnessId, Asked>,
    /// Whose page is open, or was last.
    pub agent: HarnessId,
    was_connected: bool,
    _subs: [Subscription; 2],
}

/// One for each engine a window is on.
#[derive(Default)]
struct All(HashMap<EntityId, Entity<Board>>);

impl Global for All {}

pub(crate) fn of(store: &Entity<AppStore>, cx: &mut App) -> Entity<Board> {
    if let Some(there) = cx.default_global::<All>().0.get(&store.entity_id()) {
        return there.clone();
    }
    let new = cx.new(|cx| Board::new(store, cx));
    let mut all = std::mem::take(&mut cx.default_global::<All>().0);
    // (Windows that were closed.)
    all.retain(|_, board| board.read(cx).store.upgrade().is_some());
    all.insert(store.entity_id(), new.clone());
    cx.default_global::<All>().0 = all;
    new
}

impl Board {
    fn new(store: &Entity<AppStore>, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(store, |this, _, event, cx| match event {
                StoreEvent::AgentHasChanged { agent } => this.asks_again(agent.clone(), cx),
                // (They know a plugin's picture, its words and its newest version.)
                StoreEvent::MarketplacesChanged => {
                    for agent in this.known() {
                        this.asks_again(agent, cx);
                    }
                }
                _ => {}
            }),
            // What changed while the engine was away wasn't told, and another one read nothing yet.
            cx.observe(store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    for agent in this.known() {
                        this.look(&agent, AgentRead::Lately, cx);
                    }
                }
                this.was_connected = is_connected;
            }),
        ];
        Self {
            store: store.downgrade(),
            has: HashMap::new(),
            asked: HashMap::new(),
            agent: HarnessId(HarnessId::CLAUDE.into()),
            was_connected: store.read(cx).client().is_some(),
            _subs: subs,
        }
    }

    fn known(&self) -> Vec<HarnessId> {
        self.asked.keys().cloned().collect()
    }

    /// `None` until the engine said.
    pub fn has(&self, agent: &HarnessId) -> Option<&AgentHas> {
        self.has.get(agent)
    }

    pub fn phase(&self, agent: &HarnessId) -> AgentPhase {
        let has = self.has.get(agent);
        has.map_or(AgentPhase::Loading, |has| has.phase.clone())
    }

    /// Many may come in a row: they are asked for once.
    fn asks_again(&mut self, agent: HarnessId, cx: &mut Context<Self>) {
        // (What nobody looked at isn't shown.)
        let Some(asked) = self.asked.get_mut(&agent) else {
            return;
        };
        if asked.is_out {
            asked.is_old = true;
            return;
        }
        self.look(&agent, AgentRead::No, cx);
    }

    /// The person looks at what `agent` has.
    pub fn look(&mut self, agent: &HarnessId, read: AgentRead, cx: &mut Context<Self>) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        let asked = self.asked.entry(agent.clone()).or_default();
        asked.count += 1;
        (asked.is_out, asked.is_old) = (true, false);
        let (number, agent) = (asked.count, agent.clone());
        let request = Request::LookAtAgent {
            agent: agent.clone(),
            read,
        };
        request_in(&store, request, cx, move |this, answer, cx| {
            let asked = this.asked.entry(agent.clone()).or_default();
            let is_last = asked.count == number;
            let is_new = number > asked.shown;
            if is_last {
                asked.is_out = false;
            }
            let again = is_last && std::mem::take(&mut asked.is_old);
            if is_last && !again {
                for then in std::mem::take(&mut asked.waits) {
                    cx.defer(then);
                }
            }
            // (Without an answer, what was there stays: it is asked again when the engine is back.)
            if let Ok(Response::AgentHas { has }) = answer
                && is_new
            {
                asked.shown = number;
                if this.has.get(&agent) != Some(&*has) {
                    this.has.insert(agent.clone(), *has);
                    cx.notify();
                }
            }
            if again {
                this.look(&agent, AgentRead::No, cx);
            }
        });
    }

    /// The person changes something. `then` hears what came of it, or why nothing did.
    pub fn change(
        &mut self,
        agent: &HarnessId,
        change: AgentChange,
        cx: &mut Context<Self>,
        then: impl FnOnce(Result<AgentChanged, String>, &mut App) + 'static,
    ) {
        let request = Request::ChangeAgent {
            agent: agent.clone(),
            change,
        };
        self.asks_for(agent, request, cx, then);
    }

    pub fn sign_in(
        &mut self,
        agent: &HarnessId,
        item: AgentItem,
        cx: &mut Context<Self>,
        then: impl FnOnce(Result<AgentChanged, String>, &mut App) + 'static,
    ) {
        let request = Request::SignInForAgent {
            agent: agent.clone(),
            item,
        };
        self.asks_for(agent, request, cx, then);
    }

    fn asks_for(
        &mut self,
        agent: &HarnessId,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(Result<AgentChanged, String>, &mut App) + 'static,
    ) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        let (agent, of) = (agent.clone(), store.clone());
        request_in(&store, request, cx, move |this, answer, cx| {
            let done = match answer {
                Ok(Response::AgentChanged { done }) => Ok(done),
                Ok(_) => Ok(AgentChanged::default()),
                Err(err) if err.code == ErrorCode::Stopped => Ok(AgentChanged::default()),
                // (The app says by itself that its engine is away.)
                Err(err) if went_away(&of, &err, cx) => Err(String::new()),
                Err(err) => Err(on_a_line(&err.message)),
            };
            // What it came to stands there by the time it is said.
            let then = move |cx: &mut App| then(done, cx);
            match this.asked.get_mut(&agent) {
                Some(asked) => asked.waits.push(Box::new(then)),
                None => cx.defer(then),
            }
            this.asks_again(agent, cx);
        });
    }
}

#[cfg(all(test, feature = "test-support"))]
thread_local! {
    /// For the tests.
    pub(crate) static TOLD: std::cell::RefCell<Vec<String>> = Default::default();
}

/// Said in the window where the person did something.
fn say(window: AnyWindowHandle, words: String, is_bad: bool, cx: &mut App) {
    if words.is_empty() {
        return;
    }
    #[cfg(all(test, feature = "test-support"))]
    TOLD.with_borrow_mut(|told| told.push(words.clone()));
    _ = window.update(cx, |_, window, cx| {
        let kind = match is_bad {
            true => NotificationType::Error,
            false => NotificationType::Success,
        };
        crate::reader::notes(words.clone());
        let note = Notification::new().message(words).with_type(kind);
        window.push_notification(note, cx);
    });
}

/// What went wrong is said, and nothing else.
fn says_why(
    window: AnyWindowHandle,
) -> impl FnOnce(Result<AgentChanged, String>, &mut App) + 'static {
    move |done, cx| match done {
        Err(why) => say(window, why, true, cx),
        Ok(done) => {
            if let Some(said) = done.said {
                say(window, on_a_line(&said), false, cx);
            }
        }
    }
}
