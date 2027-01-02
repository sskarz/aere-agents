// Changed for Aere Agents: new here.
//! Animated Cue onboarding: four quiet, show-don't-tell steps — Hello, Your
//! agents, Your folder, and Launch — standing where the first chat will live
//! until an agent is ready and the workspace opens.

mod drawn;
mod folders;
mod steps;

use self::folders::{FolderOption, FolderPick};
use crate::agent_setup::{self, AgentCard};
use crate::store::{AppStore, ConnState, request_in};
use crate::theme::{self, Palette};
use aere_cue::{Doing, Ended, Job, News};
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
/// Brief celebratory launch beat before opening the live workspace composer.
const LAUNCH_BEAT: Duration = Duration::from_millis(420);

/// Four-step onboarding progression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Hello,
    Agents,
    Folder,
    Launch,
}

/// Discrete Cue animation reaction paired with a monotonic sequence id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CueReaction {
    #[default]
    Calm,
    Agree(u64),
    Celebrate(u64),
    Launch(u64),
}

pub(crate) struct FirstStart {
    store: Entity<AppStore>,
    cards: Vec<(Entity<AgentCard>, Subscription)>,
    cue: Entity<crate::cue::CueView>,
    step: Step,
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
            step: Step::Hello,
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

    /// Synchronises onboarding cards, newly-ready reactions, and recent folders.
    fn on_store_changed(&mut self, cx: &mut Context<Self>) {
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
        if had_known && self.step == Step::Agents && !newly_ready.is_empty() {
            self.celebrate();
        }
        if self.step == Step::Folder {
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

    fn go_to(&mut self, next: Step, cx: &mut Context<Self>) {
        self.step_task = None;
        self.focused_agent = None;
        self.step = next;
        match next {
            Step::Hello => {
                self.cue_reaction = CueReaction::Calm;
            }
            Step::Agents => {
                self.sync_cards(cx);
                self.seed_known_ready(cx);
                self.agree();
                self.start_agent_spotlight(cx);
            }
            Step::Folder => {
                self.agree();
                self.query_recent_folders(cx);
            }
            Step::Launch => {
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
        self.step_task = Some(cx.spawn(async move |this, cx| {
            for id in detected {
                let ok = this.update(cx, |this, cx| {
                    if this.step != Step::Agents {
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

    /// Queries each detected installed agent's existing session history once (no disk crawl).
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
            let from = harness.clone();
            let body = Request::EarlierChats {
                harness,
                after: None,
            };
            request_in(&self.store, body, cx, move |this, result, cx| {
                if let Ok(Response::EarlierChats { page }) = result {
                    folders::merge_from_history(&mut this.recent_folders, &from, &page.chats);
                    cx.notify();
                }
            });
        }
    }

    fn hover_agent(&mut self, id: &HarnessId, over: bool, cx: &mut Context<Self>) {
        if self.step != Step::Agents {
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
        self.folder_pick = FolderPick::Picked(path);
        self.agree();
        self.cue.update(cx, |cue, cx| cue.swallowed(cx));
        cx.notify();
    }

    fn open_folder_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let view = cx.entity().downgrade();
        crate::project::given::pick_folder(
            &store,
            Some("Choose a folder"),
            window,
            cx,
            move |path, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(norm) = folders::insert_chosen(&mut this.recent_folders, path) {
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
        self.folder_pick = FolderPick::Skipped;
        self.begin_launch(cx);
    }

    fn begin_launch(&mut self, cx: &mut Context<Self>) {
        self.step_task = None;
        if self.selected_agent(self.store.read(cx)).is_none() {
            return;
        }
        if theme::reduce_motion(cx) {
            self.launch_now(cx);
            return;
        }
        self.step = Step::Launch;
        let seq = self.bump_seq();
        self.cue_reaction = CueReaction::Launch(seq);
        self.step_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LAUNCH_BEAT).await;
            let _ = this.update(cx, |this, cx| this.launch_now(cx));
        }));
        cx.notify();
    }

    fn launch_now(&mut self, cx: &mut Context<Self>) {
        self.step_task = None;
        let folder =
            folders::selected_path(&self.folder_pick, &self.recent_folders).map(str::to_owned);
        let chosen = self.selected_agent(self.store.read(cx));
        let Some(agent) = chosen else {
            return;
        };
        self.store.update(cx, |store, cx| {
            store.default_harness = agent.clone();
            match folder {
                None => store.new_chat(None, cx),
                Some(folder) => {
                    let body = Request::CreateChat {
                        harness: agent,
                        folder: Some(folder),
                        own_copy: false,
                    };
                    store.request(body, cx, |store, resp, cx| {
                        if let Response::Thread { thread } = resp {
                            store.select_thread(thread.id, cx);
                        }
                    });
                }
            }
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
        let (answer, ended) = match self.cue_reaction {
            CueReaction::Calm => (None, None),
            CueReaction::Agree(seq) => (Some((format!("first-start-agree-{seq}"), true)), None),
            CueReaction::Celebrate(seq) => (
                None,
                Some((format!("first-start-ready-{seq}"), Ended::Well, 10.)),
            ),
            CueReaction::Launch(seq) => (
                None,
                Some((format!("first-start-launch-{seq}"), Ended::Well, 150.)),
            ),
        };
        News {
            chat: "first start".into(),
            is_new: self.step != Step::Launch,
            job,
            ended,
            answer,
            ..Default::default()
        }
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
            Step::Hello => self.render_hello(reduced, &p, cx),
            Step::Agents => self.render_agents(reduced, &p, window, cx),
            Step::Folder => self.render_folder(reduced, &p, cx),
            Step::Launch => self.render_launch(reduced, &p, cx),
        };

        v_flex()
            .relative()
            .size_full()
            .bg(p.page)
            .items_center()
            .justify_center()
            .px_6()
            .debug_selector(|| "first-start-stage".into())
            .child(drawn::dotted_paper(&p))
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
