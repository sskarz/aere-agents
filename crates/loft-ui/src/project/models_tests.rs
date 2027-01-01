// Changed for Aere Agents: new here.
//! What a project's coordinator and its threads run on: its settings' rows,
//! and the picker in a chat.

use super::*;
use crate::model_picker::{Menu, ModelPicker};
use crate::settings::project_card::Page;
use loft_protocol::project_models::Seat;
use loft_protocol::{HarnessId, ModelInfo, Project, ProjectDefaults};

fn agent(id: &str) -> HarnessId {
    HarnessId(id.into())
}

fn offers(models: &[(&str, &str, &str)]) -> Vec<ModelInfo> {
    let model = |(id, name, line): &(&str, &str, &str)| ModelInfo {
        id: (*id).to_owned(),
        display_name: (*name).to_owned(),
        description: Some((*line).to_owned()),
        ..ModelInfo::default()
    };
    models.iter().map(model).collect()
}

impl Shown<'_> {
    /// Claude Code coordinates, OpenCode is there too, both have said which
    /// models they have, and Codex isn't set up.
    pub(super) fn has_agents(&mut self) {
        self.store.update(self.cx, |store, cx| {
            let opus = ("opus", "Opus 5.6", "For complex work");
            let sonnet = ("sonnet", "Sonnet 5.6 (new)", "Most efficient");
            let open = [("maker/deep", "Deep", ""), ("maker/other", "Other", "")];
            store.models = [
                (agent("claude"), offers(&[opus, sonnet])),
                (agent("opencode"), offers(&open)),
            ]
            .into();
            store.harness_status = [("claude", true), ("codex", false), ("opencode", true)]
                .map(|(id, is_there)| {
                    let is_there = json!({"installed": is_there});
                    (agent(id), read::<loft_protocol::HarnessStatus>(is_there))
                })
                .into();
            for thread in &mut store.workspace.threads {
                thread.harness = agent("claude");
            }
            cx.notify();
        });
    }

    fn project(&self) -> Project {
        (self.store).read_with(self.cx, |store, _| store.workspace.projects[0].clone())
    }

    fn shows_picker(&mut self, chat: &str) {
        self.shows_list(chat, Menu::Model);
    }

    fn shows_list(&mut self, chat: &str, menu: Menu) {
        let (store, chat) = (self.store.clone(), id(chat));
        self.cx.update(|window, cx| {
            let picker = cx.new(|cx| ModelPicker::new(store, chat, window, cx));
            picker.update(cx, |picker, cx| picker.opens(menu, window, cx));
            window.replace_root(cx, |window, cx| {
                gpui_kit::component::Root::new(picker, window, cx)
            });
        });
        self.draws();
        built::sent();
    }

    /// The models that were asked for, chat by chat.
    fn models_set(&mut self) -> Vec<(ThreadId, Option<String>)> {
        self.cx.run_until_parked();
        let sent = built::sent().into_iter();
        let set = sent.filter_map(|request| match request {
            Request::SetModel {
                thread_id, model, ..
            } => Some((thread_id, model)),
            _ => None,
        });
        set.collect()
    }

    /// Presses keys in the menu of a row.
    pub(super) fn picks_by_keys(&mut self, row: &'static str, keys: &str) -> ProjectDefaults {
        self.clicks(row);
        self.plays(1_000);
        // (The menu may have come under the pointer.)
        self.leaves_the_list();
        self.cx.simulate_keystrokes(keys);
        self.draws();
        let asked = built::sent()
            .into_iter()
            .rev()
            .find_map(|request| match request {
                Request::SetProjectDefaults { defaults, .. } => Some(defaults),
                _ => None,
            });
        let defaults = asked.expect("nothing was picked");
        // (As the engine answers.)
        self.store.update(self.cx, |store, cx| {
            store.workspace.projects[0].defaults = defaults.clone();
            cx.notify();
        });
        self.draws();
        defaults
    }
}

#[gpui::test]
fn a_pick_for_threads_is_their_agent_and_model(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.has_agents();
    app.sets_up(Page::General);

    // Automatic, Opus, Sonnet; then what other agents have.
    let picked = app.picks_by_keys("threads-model", "down down down enter");
    assert_eq!(picked.agent, Some(agent("claude")));
    assert_eq!(picked.model.as_deref(), Some("sonnet"));
    // (In the 2-column role card grid, the primary tile sits on the left so submenus open right.)
    let picked = app.picks_by_keys("threads-model", "down down down down right down enter");
    assert_eq!(picked.agent, Some(agent("opencode")));
    assert_eq!(picked.model.as_deref(), Some("maker/deep"));
    assert_eq!(
        picked.picked(Seat::Threads, &agent("claude")),
        Some("sonnet")
    );
    // The coordinator's own agent, without a model: as nobody had picked.
    let picked = app.picks_by_keys("threads-model", "down enter");
    assert_eq!((picked.agent, picked.model), (None, None));

    let picked = app.picks_by_keys("coordinator-model", "down down enter");
    assert_eq!(
        picked.picked(Seat::Coordinator, &agent("claude")),
        Some("opus")
    );
    assert_eq!(picked.agent, None, "the threads' own is left alone");
    let picked = app.picks_by_keys("coordinator-model", "down enter");
    assert!(picked.coordinator.is_empty());
    assert_eq!(app.project().defaults, picked);
}

#[gpui::test]
fn a_thread_with_a_model_of_its_own_takes_the_projects_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.has_agents();
    let of_thread = |app: &mut Shown, own_model: bool| {
        app.gets(HELPER, 3);
        app.state(HELPER).update(app.cx, |state, _| {
            let more = json!({"harness": "claude", "model": "opus", "own_model": own_model});
            state.model.as_mut().unwrap().thread = helper(more);
        });
        app.shows_picker(HELPER);
    };
    of_thread(&mut app, false);
    assert!(!app.sees("Same as the project’s threads"));
    // The one it has already is now its own, by its name.
    app.clicks("✓ Opus 5.6");
    assert_eq!(app.models_set(), [(id(HELPER), Some("opus".into()))]);

    of_thread(&mut app, true);
    app.clicks("Same as the project’s threads");
    assert_eq!(app.models_set(), [(id(HELPER), None)]);
}

/// What is picked for one thread of a project isn't how the agent's next chats think.
#[gpui::test]
fn how_hard_a_thread_thinks_is_only_its_own(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.has_agents();
    app.store.update(app.cx, |store, _| {
        for model in store.models.get_mut(&agent("claude")).unwrap() {
            model.efforts = vec!["low".into(), "high".into()];
        }
    });
    app.gets(HELPER, 3);
    app.state(HELPER).update(app.cx, |state, _| {
        let more = json!({"harness": "claude", "model": "opus"});
        state.model.as_mut().unwrap().thread = helper(more);
    });
    app.shows_list(HELPER, Menu::Thinking);
    app.clicks("High");
    app.cx.run_until_parked();
    let sent = built::sent();
    let is_set =
        |r: &Request| matches!(r, Request::SetEffort { effort: Some(e), .. } if e == "high");
    assert!(sent.iter().any(is_set), "{sent:?}");
    let is_kept = |r: &Request| matches!(r, Request::ReloadConfig);
    assert!(!sent.iter().any(is_kept), "{sent:?}");
}

#[gpui::test]
fn role_cards_show_live_thread_effort_pills_and_reset(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.has_agents();
    app.store.update(app.cx, |store, _| {
        store.workspace.projects[0].defaults.worktree = Some(false);
        for model in store.models.get_mut(&agent("claude")).unwrap() {
            if model.id == "sonnet" {
                model.efforts = vec!["low".into(), "high".into()];
            }
        }
    });
    app.sets_up(Page::General);
    // Worktree-only override must NOT trigger Models Reset.
    assert!(!app.sees("models-reset"));
    assert!(app.sees("thread-effort-claude-opt-high"));
    app.clicks("thread-effort-claude-opt-high");
    app.cx.run_until_parked();
    let set = built::sent()
        .into_iter()
        .rev()
        .find_map(|request| match request {
            Request::SetProjectDefaults { defaults, .. } => Some(defaults),
            _ => None,
        })
        .expect("effort pill should update project defaults");
    assert_eq!(set.effort.as_deref(), Some("high"));
    assert_eq!(set.worktree, Some(false));

    app.store.update(app.cx, |store, cx| {
        store.workspace.projects[0].defaults = set;
        cx.notify();
    });
    app.draws();
    assert!(app.sees("models-reset"));

    app.clicks("models-reset");
    app.cx.run_until_parked();
    let reset = built::sent()
        .into_iter()
        .rev()
        .find_map(|request| match request {
            Request::SetProjectDefaults { defaults, .. } => Some(defaults),
            _ => None,
        })
        .expect("reset should clear model overrides");
    assert_eq!(reset.worktree, Some(false));
    assert_eq!(reset.agent, None);
    assert_eq!(reset.model, None);
    assert_eq!(reset.effort, None);
    assert!(reset.coordinator.is_empty());
    assert!(reset.earlier.is_empty());
}
