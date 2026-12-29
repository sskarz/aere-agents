// Changed for Aere Agents: new here.
//! "Models" in a project's settings: a row for its coordinator and one for its
//! threads, each with its model as a menu and a line that says whether Aere
//! picks it. The models are the agent's own, as it lists them
//! (`loft_protocol::project_models` has the rules).

use super::project_card::{ProjectCard, row as setting};
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, div,
};
use loft_protocol::project_models::{Seat, automatic, has_automatic, offered, without_notes};
use loft_protocol::{HarnessId, ModelInfo, Project, ProjectDefaults, ProjectId};

/// An agent and what it lists.
#[derive(Clone)]
struct Agent {
    id: HarnessId,
    name: String,
    offers: Vec<ModelInfo>,
    /// Those the person took out of the menus.
    hidden: Vec<String>,
}

impl ProjectCard {
    pub(super) fn models(
        &mut self,
        project: &Project,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (main, others) = agents(project, self.store.read(cx));
        let used = project.defaults.agent.clone().unwrap_or(main.id.clone());
        self.store.update(cx, |store, cx| {
            for agent in [&main.id, &used] {
                // (One that couldn't say, or has none, isn't asked at every
                // drawing.)
                if !store.models.contains_key(agent) && !store.model_errors.contains_key(agent) {
                    store.ensure_models(agent.clone(), cx);
                }
            }
        });
        let of_threads = std::iter::once(&main).chain(&others);
        let of_threads = of_threads.clone().find(|agent| agent.id == used);
        let of_threads = of_threads.unwrap_or(&main).clone();
        let rows = [
            (Seat::Coordinator, "Coordinator", &main),
            (Seat::Threads, "Threads", &of_threads),
        ];
        let rows = rows.map(|(seat, title, agent)| {
            let (value, line) = row(seat, agent, &project.defaults);
            let menu = self.models_menu(seat, value, project, cx);
            setting(title, line, menu, p)
        });
        rows.into()
    }

    fn models_menu(
        &self,
        seat: Seat,
        value: String,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = match seat {
            Seat::Coordinator => "coordinator-model",
            Seat::Threads => "threads-model",
        };
        let is_away = project.is_archived;
        let (store, project) = (self.store.clone(), project.id.clone());
        let button = Button::new(id).small().outline().label(value);
        let button = button.disabled(is_away);
        let button = button.dropdown_caret(true).dropdown_menu({
            let (store, project) = (store.clone(), project.clone());
            move |menu, window, cx| {
                let known = store.read(cx).workspace.projects.iter();
                let Some(project) = known.clone().find(|p| p.id == project).cloned() else {
                    return menu;
                };
                let (main, others) = agents(&project, store.read(cx));
                let used = project.defaults.agent.clone().unwrap_or(main.id.clone());
                let list = List {
                    store: store.clone(),
                    seat,
                    project: project.id.clone(),
                    defaults: project.defaults.clone(),
                    main: main.id.clone(),
                };
                let mut menu = list.models(
                    menu.scrollable(false),
                    &main,
                    seat == Seat::Coordinator || used == main.id,
                );
                if seat == Seat::Coordinator || others.is_empty() {
                    return menu.scrollable(seat == Seat::Coordinator);
                }
                menu = menu.separator();
                for agent in others {
                    let is_used = agent.id == used;
                    let tick = is_used.then(|| Icon::new(IconName::Check));
                    let name = format!("{} Threads", agent.name);
                    let list = list.clone();
                    menu = menu.submenu_with_icon(tick, name, window, cx, move |menu, _, _| {
                        list.models(menu.scrollable(true), &agent, is_used)
                    });
                }
                menu
            }
        });
        // The menu has the other agents' models too: they are asked for
        // which they have when somebody is about to open it.
        div()
            .id(gpui_kit::SharedString::from(format!("{id}-row")))
            .on_hover(cx.listener(move |_, is_over: &bool, _, cx| {
                if *is_over && seat == Seat::Threads {
                    store.update(cx, |store, cx| {
                        for (id, _) in store.available_harnesses_all() {
                            store.ensure_models(HarnessId(id), cx);
                        }
                    });
                }
            }))
            .debug_selector(move || id.into())
            .child(button)
            .into_any_element()
    }
}

/// The coordinator's agent, and the others that are set up here or that the
/// threads have.
fn agents(project: &Project, store: &AppStore) -> (Agent, Vec<Agent>) {
    let agent = |id: HarnessId, name: String| Agent {
        offers: store.models.get(&id).cloned().unwrap_or_default(),
        hidden: (store.hidden_models.get(id.as_str()))
            .cloned()
            .unwrap_or_default(),
        id,
        name,
    };
    let coordinator = store.coordinator(&project.id);
    let main = coordinator.map_or(&store.default_harness, |thread| &thread.harness);
    let mut others = store.available_harnesses_all();
    others.retain(|(id, _)| {
        let status = store.harness_status.get(&HarnessId(id.clone()));
        id != main.as_str() && status.is_none_or(|status| status.installed)
    });
    if let Some(picked) = &project.defaults.agent
        && picked != main
        && others.iter().all(|(id, _)| id != picked.as_str())
    {
        others.push((picked.0.clone(), store.harness_name(picked)));
    }
    let others = others.into_iter();
    (
        agent(main.clone(), store.harness_name(main)),
        others
            .map(|(id, name)| agent(HarnessId(id), name))
            .collect(),
    )
}

/// What a row's button says, and the line beside it.
fn row(seat: Seat, agent: &Agent, defaults: &ProjectDefaults) -> (String, String) {
    let Agent {
        id, name, offers, ..
    } = agent;
    let picked = defaults.picked(seat, id);
    let its_own = || format!("{name}’s own");
    if offers.is_empty() {
        // It hasn't said yet which models it has.
        let value = match picked {
            Some(picked) => picked.to_owned(),
            None if has_automatic(id) => "Automatic".to_owned(),
            None => its_own(),
        };
        return (
            value,
            format!("{name} lists its models once it has started."),
        );
    }
    let gone = picked.filter(|picked| offered(offers, picked).is_none());
    let model = defaults.model_for(seat, id, offers);
    let Some(model) = model.and_then(|model| offered(offers, &model)) else {
        return (
            its_own(),
            match gone {
                Some(gone) => format!("{name} doesn’t offer {gone} any more."),
                None => format!("The model your other {name} chats use."),
            },
        );
    };
    let line = match (gone, picked, seat) {
        (Some(gone), ..) => format!("Automatic. {name} doesn’t offer {gone} any more."),
        (None, Some(_), _) => format!("Your pick for {name}."),
        (None, None, Seat::Coordinator) => format!("Automatic: {name}’s biggest model."),
        (None, None, Seat::Threads) => format!("Automatic: a smaller {name} model."),
    };
    (without_notes(&model.display_name), line)
}

#[derive(Clone)]
struct List {
    store: Entity<AppStore>,
    seat: Seat,
    project: ProjectId,
    defaults: ProjectDefaults,
    /// The coordinator's agent.
    main: HarnessId,
}

impl List {
    /// Automatic and what `agent` lists. One of all is ticked, where the
    /// agent `is_used`.
    fn models(&self, mut menu: PopupMenu, agent: &Agent, is_used: bool) -> PopupMenu {
        let Agent {
            id, name, offers, ..
        } = agent;
        let picked = self.defaults.picked(self.seat, id);
        let picked = picked.filter(|picked| offers.is_empty() || offered(offers, picked).is_some());
        let first = match automatic(self.seat, id, offers) {
            Some(now) => format!("Automatic ({})", without_notes(&now.display_name)),
            None if has_automatic(id) => "Automatic".to_owned(),
            None => format!("Same as Other {name} Chats"),
        };
        menu = menu
            .item(
                self.entry(first, id, None)
                    .checked(is_used && picked.is_none()),
            )
            .separator();
        if offers.is_empty() {
            let note = format!("{name} lists its models once it has started");
            return menu.item(PopupMenuItem::new(note).disabled(true));
        }
        let picked = picked.and_then(|picked| offered(offers, picked));
        for model in offers {
            let is_picked = picked.is_some_and(|picked| picked.id == model.id);
            if agent.hidden.contains(&model.id) && !is_picked {
                continue;
            }
            let is_on = is_used && is_picked;
            let entry = self.entry(model.display_name.clone(), id, Some(model.id.clone()));
            menu = menu.item(entry.checked(is_on));
        }
        menu
    }

    fn entry(&self, title: String, agent: &HarnessId, model: Option<String>) -> PopupMenuItem {
        let (list, agent) = (self.clone(), agent.clone());
        PopupMenuItem::new(title).on_click(move |_, _, cx| {
            let model = model.clone();
            list.store.update(cx, |store, cx| {
                // (As it is by now.)
                let project = store.workspace.projects.iter();
                let project = project.clone().find(|p| p.id == list.project);
                let Some(mut defaults) = project.map(|p| p.defaults.clone()) else {
                    return;
                };
                defaults.pick(list.seat, &agent, model, Some(&list.main));
                store.set_project_defaults(list.project.clone(), defaults, cx);
            });
        })
    }
}
