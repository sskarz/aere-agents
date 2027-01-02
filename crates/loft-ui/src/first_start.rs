// Changed for Aere Agents: new here.
//! Thin GPUI integration for Aere's four-step animated Cue onboarding
//! (`aere_cue::onboarding` + `aere_ink::onboarding`): Hello, Your agents,
//! Your folder, and Launch. Stands where the first chat will live until an
//! agent is ready and the workspace opens.

mod steps;

use crate::agent_setup::{self, AgentCard};
use crate::store::{AppStore, ConnState, request_in};
use crate::theme::{self, Palette};
use aere_cue::{
    CueReaction, Doing, FolderHistoryEntry, FolderOption, FolderPick, Job, News, OnboardingStep,
    insert_chosen_folder, merge_recent_folders, onboarding_news, quiet_onboarding_news,
    selected_folder_path,
};
use gpui_kit::component::v_flex;
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Task, Window,
};
use loft_protocol::{AgentStep, HarnessId, HarnessStatus, Request, Response};
use std::collections::HashSet;
use web_time::Duration;

/// Coding agents shown in onboarding (never Copilot).
const AGENTS: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::OPENCODE,
    HarnessId::ANTIGRAVITY,
];

/// Pause per detected agent during Step 2's one-shot Cue spotlight.
const SPOTLIGHT_STEP: Duration = Duration::from_millis(420);
/// Brief celebratory launch beat before sending `CreateChat` under full motion.
const LAUNCH_BEAT: Duration = Duration::from_millis(420);

/// Lifecycle of the single in-flight onboarding launch request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum LaunchState {
    #[default]
    Idle,
    /// Full-motion Step 4 launch beat before sending `CreateChat` for this attempt.
    Animating(u64),
    /// `CreateChat` is in flight for this attempt; blocks duplicate clicks under both full and reduce motion.
    Pending(u64),
    /// Launch failed (disconnect, stale folder, or missing agent); user retries on Step 3.
    Failed(String),
}

#[cfg(all(test, feature = "test-support"))]
mod task_watch {
    use std::cell::Cell;

    thread_local! {
        static ACTIVE: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) struct Guard;

    impl Guard {
        pub(super) fn enter() -> Self {
            ACTIVE.with(|count| count.set(count.get() + 1));
            Self
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            ACTIVE.with(|count| count.set(count.get().saturating_sub(1)));
        }
    }

    pub(crate) fn active() -> usize {
        ACTIVE.with(Cell::get)
    }
}

/// Number of active onboarding timer tasks on this thread (tests only).
#[cfg(all(test, feature = "test-support"))]
pub(crate) fn pending_tasks() -> usize {
    task_watch::active()
}

pub(crate) struct FirstStart {
    store: Entity<AppStore>,
    cards: Vec<(Entity<AgentCard>, Subscription)>,
    cue: Entity<crate::cue::CueView>,
    step: OnboardingStep,
    launch: LaunchState,
    launch_attempt: u64,
    chosen_agent: Option<HarnessId>,
    focused_agent: Option<HarnessId>,
    recent_folders: Vec<FolderOption>,
    folder_pick: FolderPick,
    queried_agents: HashSet<HarnessId>,
    known_ready: HashSet<HarnessId>,
    cue_seq: u64,
    cue_reaction: CueReaction,
    step_task: Option<Task<()>>,
    _store: Subscription,
}

/// Whether the window begins with onboarding: nobody has talked to an agent
/// here yet, or there is no installed agent to talk to.
pub(crate) fn is_due(store: &AppStore) -> bool {
    if store.conn != ConnState::Connected || !store.has_workspace() || store.selected.is_some() {
        return false;
    }
    let workspace = &store.workspace;
    let is_new = workspace.threads.is_empty() && workspace.projects.is_empty();
    let is_new = is_new && !crate::host::IS_WEB;
    let known = |id: &str| store.harness_status.get(&HarnessId(id.into()));
    let all = crate::settings::agents().iter().map(|(id, _)| known(id));
    let none = all
        .clone()
        .all(|agent| agent.is_some_and(|agent| !agent.installed));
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

fn can_chat_with(status: &HarnessStatus, id: &HarnessId) -> bool {
    agent_setup::is_ready(status, id)
        || (status.installed && !status.auth.as_ref().is_some_and(|auth| auth.in_app))
}

/// The agent the first chat starts with: the usual one if it can answer, else
/// the first ready onboarding agent.
fn starts_with(store: &AppStore) -> Option<HarnessId> {
    let usual = store.default_harness.clone();
    let mut all: Vec<HarnessId> = AGENTS
        .iter()
        .map(|id| HarnessId((*id).into()))
        .filter(|id| !store.disabled_agents.contains(id.as_str()))
        .collect();
    for (id, _) in store.available_harnesses_all() {
        if id != HarnessId::COPILOT && !all.iter().any(|it| it.as_str() == id) {
            all.push(HarnessId(id));
        }
    }
    all.sort_by_key(|id| *id != usual);
    let having = |test: &dyn Fn(&HarnessStatus, &HarnessId) -> bool| {
        all.iter()
            .find(|id| store.harness_status.get(id).is_some_and(|s| test(s, id)))
            .cloned()
    };
    having(&agent_setup::is_ready).or_else(|| having(&can_chat_with))
}

impl FirstStart {
    pub(crate) fn new(
        store: &Entity<AppStore>,
        cue: Entity<crate::cue::CueView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(store, |this, _, cx| {
            this.on_store_changed(cx);
            cx.notify();
        });
        FirstStart {
            store: store.clone(),
            cards: Vec::new(),
            cue,
            step: OnboardingStep::Hello,
            launch: LaunchState::Idle,
            launch_attempt: 0,
            chosen_agent: None,
            focused_agent: None,
            recent_folders: Vec::new(),
            folder_pick: FolderPick::Auto,
            queried_agents: HashSet::new(),
            known_ready: HashSet::new(),
            cue_seq: 0,
            cue_reaction: CueReaction::Calm,
            step_task: None,
            _store: observe,
        }
    }

    fn is_launching(&self) -> bool {
        matches!(
            self.launch,
            LaunchState::Animating(_) | LaunchState::Pending(_)
        )
    }

    fn next_launch_attempt(&mut self) -> u64 {
        self.launch_attempt = self.launch_attempt.wrapping_add(1);
        self.launch_attempt
    }

    fn launch_error(&self) -> Option<&str> {
        match &self.launch {
            LaunchState::Failed(message) => Some(message.as_str()),
            _ => None,
        }
    }

    fn bump_seq(&mut self) -> u64 {
        self.cue_seq = self.cue_seq.wrapping_add(1);
        self.cue_seq
    }

    fn agree(&mut self) {
        let seq = self.bump_seq();
        self.cue_reaction = CueReaction::Agree(seq);
    }

    fn celebrate(&mut self) {
        let seq = self.bump_seq();
        self.cue_reaction = CueReaction::Celebrate(seq);
    }

    /// Synchronises onboarding cards, newly-ready reactions, disconnect recovery, and recent folders.
    fn on_store_changed(&mut self, cx: &mut Context<Self>) {
        if self.is_launching() && self.store.read(cx).conn != ConnState::Connected {
            self.fail_launch("Connection lost. Try again once reconnected.".into(), cx);
            return;
        }
        if matches!(self.launch, LaunchState::Animating(_))
            && self.selected_agent(self.store.read(cx)).is_none()
        {
            self.fail_launch("No agent is ready yet. Go back and pick one.".into(), cx);
            return;
        }
        self.sync_cards(cx);
        let newly_ready: Vec<HarnessId> = {
            let store = self.store.read(cx);
            AGENTS
                .iter()
                .map(|id| HarnessId((*id).into()))
                .filter(|id| {
                    store
                        .harness_status
                        .get(id)
                        .is_some_and(|status| agent_setup::is_ready(status, id))
                        && !self.known_ready.contains(id)
                })
                .collect()
        };
        let had_known = !self.known_ready.is_empty();
        for id in &newly_ready {
            self.known_ready.insert(id.clone());
        }
        if had_known && self.step == OnboardingStep::Agents && !newly_ready.is_empty() {
            self.celebrate();
        }
        if self.step == OnboardingStep::Folder {
            self.query_recent_folders(cx);
        }
    }

    /// Ensures one `AgentCard` entity exists per supported onboarding agent (never Copilot).
    fn sync_cards(&mut self, cx: &mut Context<Self>) {
        let disabled = self.store.read(cx).disabled_agents.clone();
        let due: Vec<HarnessId> = AGENTS
            .iter()
            .filter(|id| !disabled.contains(**id))
            .map(|id| HarnessId((*id).into()))
            .collect();
        self.cards
            .retain(|(card, _)| due.contains(card.read(cx).agent()));
        for id in due {
            if !self
                .cards
                .iter()
                .any(|(card, _)| *card.read(cx).agent() == id)
            {
                let card = cx.new(|cx| AgentCard::new(&self.store, id, false, cx));
                let sub = cx.observe(&card, |_, _, cx| cx.notify());
                self.cards.push((card, sub));
            }
        }
    }

    fn selected_agent(&self, store: &AppStore) -> Option<HarnessId> {
        if let Some(id) = &self.chosen_agent
            && store
                .harness_status
                .get(id)
                .is_some_and(|status| can_chat_with(status, id))
        {
            return Some(id.clone());
        }
        starts_with(store)
    }

    fn go_to(&mut self, next: OnboardingStep, cx: &mut Context<Self>) {
        if self.is_launching() {
            return;
        }
        self.step_task = None;
        self.focused_agent = None;
        self.launch = LaunchState::Idle;
        self.step = next;
        match next {
            OnboardingStep::Hello => {
                self.cue_reaction = CueReaction::Calm;
            }
            OnboardingStep::Agents => {
                self.sync_cards(cx);
                self.seed_known_ready(cx);
                self.agree();
                self.start_agent_spotlight(cx);
            }
            OnboardingStep::Folder => {
                self.agree();
                self.query_recent_folders(cx);
            }
            OnboardingStep::Launch => {
                self.begin_launch(cx);
                return;
            }
        }
        cx.notify();
    }

    fn seed_known_ready(&mut self, cx: &App) {
        let store = self.store.read(cx);
        for id in AGENTS {
            let harness = HarnessId(id.into());
            if store
                .harness_status
                .get(&harness)
                .is_some_and(|status| agent_setup::is_ready(status, &harness))
            {
                self.known_ready.insert(harness);
            }
        }
    }

    /// Briefly spotlights detected ready agents once on entering Step 2 (skipped under Reduce Motion).
    fn start_agent_spotlight(&mut self, cx: &mut Context<Self>) {
        if theme::reduce_motion(cx) {
            return;
        }
        let detected: Vec<HarnessId> = {
            let store = self.store.read(cx);
            AGENTS
                .iter()
                .map(|id| HarnessId((*id).into()))
                .filter(|id| {
                    store
                        .harness_status
                        .get(id)
                        .is_some_and(|status| agent_setup::is_ready(status, id))
                })
                .collect()
        };
        if detected.is_empty() {
            return;
        }
        #[cfg(all(test, feature = "test-support"))]
        let guard = task_watch::Guard::enter();
        self.step_task = Some(cx.spawn(async move |this, cx| {
            #[cfg(all(test, feature = "test-support"))]
            let _guard = guard;
            for id in detected {
                let ok = this.update(cx, |this, cx| {
                    if this.step != OnboardingStep::Agents {
                        return false;
                    }
                    this.focused_agent = Some(id.clone());
                    this.agree();
                    cx.notify();
                    true
                });
                if ok.unwrap_or(false) {
                    cx.background_executor().timer(SPOTLIGHT_STEP).await;
                } else {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.focused_agent = None;
                this.step_task = None;
                cx.notify();
            });
        }));
    }

    /// Queries each detected installed agent's own existing session store once via
    /// `Request::EarlierChats`. This reads only the agents' session stores and never
    /// crawls user workspace directories or macOS TCC-protected folders.
    fn query_recent_folders(&mut self, cx: &mut Context<Self>) {
        let to_query: Vec<HarnessId> = {
            let store = self.store.read(cx);
            AGENTS
                .iter()
                .map(|id| HarnessId((*id).into()))
                .filter(|id| {
                    is_there(store.harness_status.get(id)) && !self.queried_agents.contains(id)
                })
                .collect()
        };
        for harness in to_query {
            self.queried_agents.insert(harness.clone());
            let from = harness.as_str().to_owned();
            let body = Request::EarlierChats {
                harness,
                after: None,
            };
            request_in(&self.store, body, cx, move |this, result, cx| {
                if let Ok(Response::EarlierChats { page }) = result {
                    let entries = page.chats.iter().map(|chat| FolderHistoryEntry {
                        path: chat.folder.as_deref(),
                        own_folder: chat.own_folder,
                        updated_at_ms: chat.updated_at_ms,
                    });
                    merge_recent_folders(&mut this.recent_folders, &from, entries);
                    cx.notify();
                }
            });
        }
    }

    fn hover_agent(&mut self, id: &HarnessId, over: bool, cx: &mut Context<Self>) {
        if self.step != OnboardingStep::Agents {
            return;
        }
        // User pointer takes over from the one-shot intro spotlight immediately.
        self.step_task = None;
        let next = over.then(|| id.clone());
        if self.focused_agent != next {
            self.focused_agent = next;
            cx.notify();
        }
    }

    fn pick_agent(&mut self, id: HarnessId, cx: &mut Context<Self>) {
        self.step_task = None;
        self.chosen_agent = Some(id);
        self.agree();
        self.cue.update(cx, |cue, cx| cue.sent(cx));
        cx.notify();
    }

    fn pick_recent_folder(&mut self, path: String, cx: &mut Context<Self>) {
        if self.is_launching() {
            return;
        }
        self.launch = LaunchState::Idle;
        self.folder_pick = FolderPick::Picked(path);
        self.agree();
        self.cue.update(cx, |cue, cx| cue.swallowed(cx));
        cx.notify();
    }

    fn open_folder_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_launching() {
            return;
        }
        self.launch = LaunchState::Idle;
        let store = self.store.clone();
        let view = cx.entity().downgrade();
        crate::project::given::pick_folder(
            &store,
            Some("Choose a folder"),
            window,
            cx,
            move |path, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(norm) = insert_chosen_folder(&mut this.recent_folders, path) {
                        this.folder_pick = FolderPick::Picked(norm);
                        this.agree();
                        this.cue.update(cx, |cue, cx| cue.swallowed(cx));
                        cx.notify();
                    }
                });
            },
        );
    }

    fn skip_folder_and_launch(&mut self, cx: &mut Context<Self>) {
        if self.is_launching() {
            return;
        }
        self.folder_pick = FolderPick::Skipped;
        self.begin_launch(cx);
    }

    fn begin_launch(&mut self, cx: &mut Context<Self>) {
        if self.is_launching() {
            return;
        }
        self.step_task = None;
        if self.selected_agent(self.store.read(cx)).is_none() {
            return;
        }
        let attempt = self.next_launch_attempt();
        if theme::reduce_motion(cx) {
            self.launch_now(attempt, cx);
            return;
        }
        self.step = OnboardingStep::Launch;
        self.launch = LaunchState::Animating(attempt);
        let seq = self.bump_seq();
        self.cue_reaction = CueReaction::Launch(seq);
        #[cfg(all(test, feature = "test-support"))]
        let guard = task_watch::Guard::enter();
        self.step_task = Some(cx.spawn(async move |this, cx| {
            #[cfg(all(test, feature = "test-support"))]
            let _guard = guard;
            cx.background_executor().timer(LAUNCH_BEAT).await;
            let _ = this.update(cx, |this, cx| {
                if this.launch == LaunchState::Animating(attempt) {
                    this.launch_now(attempt, cx);
                }
            });
        }));
        cx.notify();
    }

    fn launch_now(&mut self, attempt: u64, cx: &mut Context<Self>) {
        self.step_task = None;
        if self.launch_attempt != attempt {
            return;
        }
        let (connected, agent, revision) = {
            let store = self.store.read(cx);
            (
                store.conn == ConnState::Connected,
                self.selected_agent(store),
                store.selection_revision,
            )
        };
        if !connected {
            self.fail_launch(
                "Couldn\u{2019}t reach Aere\u{2019}s engine. Try again.".into(),
                cx,
            );
            return;
        }
        let Some(agent) = agent else {
            self.fail_launch("No agent is ready yet. Go back and pick one.".into(), cx);
            return;
        };
        let folder =
            selected_folder_path(&self.folder_pick, &self.recent_folders).map(str::to_owned);
        self.launch = LaunchState::Pending(attempt);
        self.store.update(cx, |store, _| {
            store.default_harness = agent.clone();
        });
        let body = Request::CreateChat {
            harness: agent,
            folder,
            own_copy: false,
        };
        request_in(&self.store, body, cx, move |this, result, cx| {
            if this.launch_attempt != attempt || this.launch != LaunchState::Pending(attempt) {
                return;
            }
            match result {
                Ok(Response::Thread { thread }) => {
                    this.launch = LaunchState::Idle;
                    this.step_task = None;
                    let selected = this.store.update(cx, |store, cx| {
                        if store.selection_revision == revision {
                            store.select_thread(thread.id, cx);
                            true
                        } else {
                            false
                        }
                    });
                    if selected {
                        this.quiet_cue_for_handoff(cx);
                    } else {
                        this.step = OnboardingStep::Folder;
                        cx.notify();
                    }
                }
                Ok(_) => {
                    this.launch = LaunchState::Idle;
                    this.step_task = None;
                    this.step = OnboardingStep::Folder;
                    cx.notify();
                }
                Err(err) => {
                    let message = if err.message.trim().is_empty() {
                        "Couldn\u{2019}t start the chat. Pick another folder or try again.".into()
                    } else {
                        err.message
                    };
                    this.fail_launch(message, cx);
                }
            }
        });
        cx.notify();
    }

    fn fail_launch(&mut self, message: String, cx: &mut Context<Self>) {
        let _ = self.next_launch_attempt();
        self.step_task = None;
        self.step = OnboardingStep::Folder;
        self.launch = LaunchState::Failed(message);
        self.cue_reaction = CueReaction::Calm;
        cx.notify();
    }

    /// Quiets onboarding reactions and cancels any armed wake timer on the shared
    /// `CueView` before handing off to the workspace.
    fn quiet_cue_for_handoff(&mut self, cx: &mut Context<Self>) {
        self.cue_reaction = CueReaction::Calm;
        let p = Palette::of(cx);
        let news = quiet_onboarding_news();
        self.cue.update(cx, |cue, cx| {
            cue.clear_wake();
            cue.tell(&news, false, false, &p, cx);
        });
    }

    fn cue_news(&self, store: &AppStore) -> News {
        let mut job = Job::Rest;
        for id in AGENTS {
            let harness = HarnessId(id.into());
            match store.agent_step(&harness) {
                Some(
                    AgentStep::Downloading { .. } | AgentStep::Unpacking | AgentStep::Starting,
                ) => {
                    job = Job::Work {
                        doing: Doing::Think,
                        many: false,
                    };
                    break;
                }
                Some(AgentStep::SigningIn { .. } | AgentStep::Choosing { .. }) => {
                    job = Job::Ask;
                }
                _ => {}
            }
        }
        onboarding_news(self.step, self.cue_reaction, job)
    }
}

impl Render for FirstStart {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let reduced = theme::reduce_motion(cx);
        let news = self.cue_news(self.store.read(cx));
        self.cue
            .update(cx, |cue, cx| cue.tell(&news, true, false, &p, cx));

        let body = match self.step {
            OnboardingStep::Hello => self.render_hello(reduced, &p, cx),
            OnboardingStep::Agents => self.render_agents(reduced, &p, window, cx),
            OnboardingStep::Folder => self.render_folder(reduced, &p, cx),
            OnboardingStep::Launch => self.render_launch(reduced, &p, cx),
        };

        v_flex()
            .relative()
            .size_full()
            .bg(p.page)
            .items_center()
            .justify_center()
            .px_6()
            .debug_selector(|| "first-start-stage".into())
            .child(steps::dotted_paper(&p))
            .child(body)
            .child(self.cue.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onboarding_agents_never_include_copilot() {
        assert_eq!(
            AGENTS,
            [
                HarnessId::CLAUDE,
                HarnessId::CODEX,
                HarnessId::OPENCODE,
                HarnessId::ANTIGRAVITY,
            ]
        );
        assert!(!AGENTS.contains(&HarnessId::COPILOT));
    }
}
