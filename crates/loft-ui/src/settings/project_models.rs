// Changed for Aere Agents: new here.
//! "Models" in a project's settings: `a16` Option A visual role cards for its
//! coordinator and its threads, each with its agent logo, model menu, optional
//! `Go` badge, and inline live effort pills when supported by the selected model
//! (`loft_protocol::project_models` has the rules).

use super::project_card::ProjectCard;
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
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

/// Resolved display state for one role card (`a16` Option A).
struct RoleDisplay<'a> {
    label: String,
    is_auto: bool,
    is_go: bool,
    status_tag: Option<&'static str>,
    effective: Option<&'a ModelInfo>,
}

/// True when `model` belongs to OpenCode Go.
pub(super) fn is_go_model(model: &ModelInfo) -> bool {
    model
        .group
        .as_deref()
        .is_some_and(|g| g.eq_ignore_ascii_case("OpenCode Go"))
        || aere_limits::opencode::is_on_go(&model.id)
}

/// Compact **`Go`** pill badge matching `a16` Option A / Mac `ProjectModelsView.GoBadgeView`.
pub(super) fn go_badge(p: &Palette) -> AnyElement {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(p.red.opacity(0.32))
        .bg(p.red.opacity(0.12))
        .text_size(px(10.))
        .line_height(px(13.))
        .font_weight(FontWeight::BOLD)
        .text_color(p.red)
        .child("Go")
        .into_any_element()
}

/// Compact subtle chip (`"Auto"`, `"Unavailable"`, `"On start"`).
pub(super) fn soft_tag(text: &'static str, p: &Palette) -> AnyElement {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(p.muted)
        .text_size(px(10.))
        .line_height(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.muted_foreground)
        .child(text)
        .into_any_element()
}

/// Reconciles `effort` against `model`'s live advertised efforts.
fn valid_thread_effort<'a>(effort: Option<&'a str>, model: Option<&ModelInfo>) -> Option<&'a str> {
    let effort = effort.filter(|e| !e.is_empty() && *e != "auto")?;
    let model = model?;
    model.efforts.iter().any(|e| e == effort).then_some(effort)
}

/// True when `defaults` overrides any coordinator/thread agent, model, or effort
/// (ignoring the independent `worktree` preference).
pub(super) fn has_model_overrides(defaults: &ProjectDefaults) -> bool {
    defaults.agent.is_some()
        || defaults.model.is_some()
        || defaults.effort.is_some()
        || !defaults.coordinator.is_empty()
        || !defaults.earlier.is_empty()
}

/// Returns defaults with only model/agent/effort overrides cleared, preserving `worktree`.
pub(super) fn cleared_model_overrides(defaults: &ProjectDefaults) -> ProjectDefaults {
    ProjectDefaults {
        worktree: defaults.worktree,
        ..ProjectDefaults::default()
    }
}

/// Builds `(id_slug, effort_value, display_label)` options for an inline effort pill bar.
/// The unset ("Default") choice always uses the reserved slug `"unset"` (distinct from any
/// advertised `"default"` effort value), and duplicate advertised effort values are skipped
/// so sibling accessible IDs can never collide.
pub(super) fn effort_pill_options(efforts: &[String]) -> Vec<(String, Option<String>, String)> {
    let mut out = vec![("unset".to_owned(), None, "Default".to_owned())];
    let mut seen = std::collections::HashSet::new();
    for effort in efforts {
        if seen.insert(effort.as_str()) {
            let slug = format!("opt-{effort}");
            let label = crate::model_picker::effort_label(effort).to_owned();
            out.push((slug, Some(effort.clone()), label));
        }
    }
    out
}

impl ProjectCard {
    /// Full `Models` section in Project Settings → General (`a16` Option A visual role cards).
    pub(super) fn models_block(
        &mut self,
        project: &Project,
        is_slim: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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

        let mut all_agents = vec![main.clone()];
        for agent in &others {
            if agent.id != main.id {
                all_agents.push(agent.clone());
            }
        }
        let of_threads = all_agents
            .iter()
            .find(|agent| agent.id == used)
            .cloned()
            .unwrap_or_else(|| main.clone());

        let is_customized = has_model_overrides(&project.defaults);
        let reset = (is_customized && !project.is_archived).then(|| {
            let store = self.store.clone();
            let project_id = project.id.clone();
            buttons::flat("models-reset", cx)
                .low()
                .label("Reset")
                .accessibility_label("Use AI Agents defaults")
                .debug_selector(|| "models-reset".into())
                .on_click(move |_, _, cx| {
                    store.update(cx, |store, cx| {
                        let Some(current) = store
                            .workspace
                            .projects
                            .iter()
                            .find(|p| p.id == project_id)
                            .map(|p| &p.defaults)
                        else {
                            return;
                        };
                        let next = cleared_model_overrides(current);
                        store.set_project_defaults(project_id.clone(), next, cx);
                    });
                })
        });

        // 1. Coordinator Role Card
        let coord_info = describe_role(Seat::Coordinator, &main, &project.defaults);
        let coord_menu = self.models_menu(Seat::Coordinator, coord_info.label.clone(), project, cx);
        let coord_card = v_flex()
            .id("coordinator-role-card")
            .w_full()
            .px(px(11.))
            .py(px(7.))
            .gap(px(6.))
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated)
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(crate::brand::agent_logo(main.id.as_str(), px(28.), p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.muted_foreground)
                                    .child("COORDINATOR"),
                            )
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(main.name.clone()),
                                    )
                                    .when(coord_info.is_go, |d| d.child(go_badge(p)))
                                    .when(
                                        coord_info.is_auto && coord_info.status_tag.is_none(),
                                        |d| d.child(soft_tag("Auto", p)),
                                    )
                                    .when_some(coord_info.status_tag, |d, tag| {
                                        d.child(soft_tag(tag, p))
                                    }),
                            ),
                    )
                    .child(div().flex_none().child(coord_menu)),
            );

        // 2. Threads Sub-kicker + Responsive 2-column Agent Tiles
        let mut tiles: Vec<AnyElement> = Vec::with_capacity(all_agents.len());
        // Always show the active/primary thread agent first so it anchors cleanly.
        let mut ordered = vec![of_threads];
        for agent in all_agents {
            if agent.id != used {
                ordered.push(agent);
            }
        }

        for agent in &ordered {
            let is_primary = agent.id == used;
            let info = describe_role(Seat::Threads, agent, &project.defaults);
            let menu = if is_primary {
                self.models_menu(Seat::Threads, info.label.clone(), project, cx)
            } else {
                self.tile_models_menu(agent, info.label.clone(), project, cx)
            };
            let effort_bar = (is_primary && !project.is_archived)
                .then(|| {
                    info.effective
                        .filter(|m| !m.efforts.is_empty())
                        .map(|m| self.thread_effort_bar(&agent.id, &agent.name, m, project, p))
                })
                .flatten();

            let tile = v_flex()
                .id(SharedString::from(format!(
                    "thread-tile-{}",
                    agent.id.as_str()
                )))
                .flex_1()
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .gap(px(6.))
                .rounded(px(11.))
                .border_1()
                .border_color(if is_primary {
                    p.foreground.opacity(0.65)
                } else {
                    p.border
                })
                .bg(p.elevated)
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(7.))
                        .items_center()
                        .child(crate::brand::agent_logo(agent.id.as_str(), px(22.), p))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    h_flex()
                                        .gap(px(5.))
                                        .items_center()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(agent.name.clone()),
                                        )
                                        .when(is_primary, |d| {
                                            d.child(
                                                div()
                                                    .flex_none()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(p.foreground)
                                                    .text_size(px(9.5))
                                                    .line_height(px(12.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(p.background)
                                                    .child("Default"),
                                            )
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .gap(px(4.))
                                        .items_center()
                                        .min_w_0()
                                        .when(info.is_go, |d| d.child(go_badge(p)))
                                        .when(info.is_auto && info.status_tag.is_none(), |d| {
                                            d.child(soft_tag("Auto", p))
                                        })
                                        .when_some(info.status_tag, |d, tag| {
                                            d.child(soft_tag(tag, p))
                                        }),
                                ),
                        )
                        .child(div().flex_none().child(menu)),
                )
                .children(effort_bar);
            tiles.push(tile.into_any_element());
        }

        let threads_grid = if is_slim || tiles.len() <= 1 {
            v_flex()
                .w_full()
                .gap(px(8.))
                .children(tiles)
                .into_any_element()
        } else {
            let mut rows = v_flex().w_full().gap(px(8.));
            let mut iter = tiles.into_iter();
            while let Some(first) = iter.next() {
                let second = iter.next();
                let mut pair = h_flex().w_full().gap(px(8.)).items_stretch().child(first);
                match second {
                    Some(second) => pair = pair.child(second),
                    None => pair = pair.child(div().flex_1().min_w_0()),
                }
                rows = rows.child(pair);
            }
            rows.into_any_element()
        };

        v_flex()
            .w_full()
            .flex_none()
            .gap(px(5.))
            .child(
                h_flex()
                    .w_full()
                    .px(px(3.))
                    .items_center()
                    .child(
                        div()
                            .id("models-heading")
                            .flex_1()
                            .heads("Models", 2)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.muted_foreground)
                            .child("Models"),
                    )
                    .children(reset),
            )
            .child(coord_card)
            .child(
                div()
                    .px(px(3.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.muted_foreground)
                    .child("THREADS"),
            )
            .child(threads_grid)
            .into_any_element()
    }

    fn thread_effort_bar(
        &self,
        agent_id: &HarnessId,
        agent_name: &str,
        model: &ModelInfo,
        project: &Project,
        p: &Palette,
    ) -> AnyElement {
        let current = valid_thread_effort(project.defaults.effort.as_deref(), Some(model));
        let options = effort_pill_options(&model.efforts);
        let store = self.store.clone();
        let project_id = project.id.clone();
        h_flex()
            .w_full()
            .flex_wrap()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(p.muted)
            .border_1()
            .border_color(p.border)
            .children(options.into_iter().map(|(slug, value, label)| {
                let is_on = current == value.as_deref();
                let id = SharedString::from(format!("thread-effort-{}-{slug}", agent_id.as_str()));
                let accessible = format!("{agent_name} threads effort {label}");
                let store = store.clone();
                let project_id = project_id.clone();
                let pill = div()
                    .id(id)
                    .flex_grow(1.)
                    .h(px(24.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .font_weight(if is_on {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .cursor_pointer()
                    .when(is_on, |d| {
                        d.bg(p.background).text_color(p.foreground).shadow_sm()
                    })
                    .when(!is_on, |d| {
                        d.text_color(p.muted_foreground)
                            .hover(|d| d.text_color(p.foreground))
                    })
                    .says(accessible)
                    .picked(is_on)
                    .child(label)
                    .on_click(move |_, _, cx| {
                        let next_effort = value.clone();
                        let project_id = project_id.clone();
                        store.update(cx, |store, cx| {
                            let Some(mut defaults) = store
                                .workspace
                                .projects
                                .iter()
                                .find(|p| p.id == project_id)
                                .map(|p| p.defaults.clone())
                            else {
                                return;
                            };
                            defaults.effort = next_effort;
                            store.set_project_defaults(project_id, defaults, cx);
                        });
                    });
                #[cfg(all(test, feature = "test-support"))]
                let pill = pill.debug_selector({
                    let agent = agent_id.as_str().to_owned();
                    move || format!("thread-effort-{agent}-{slug}")
                });
                pill
            }))
            .into_any_element()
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
        let accessible = match seat {
            Seat::Coordinator => "Coordinator model",
            Seat::Threads => "Threads model",
        };
        let is_away = project.is_archived;
        let (store, project) = (self.store.clone(), project.id.clone());
        let button = buttons::pop_up(id)
            .label(value)
            .accessibility_label(accessible)
            .disabled(is_away);
        let button = button.dropdown_menu({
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

    fn tile_models_menu(
        &self,
        agent: &Agent,
        value: String,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("thread-tile-model-{}", agent.id.as_str()));
        let accessible = format!("{} threads model", agent.name);
        let (store, project_id, agent_id) =
            (self.store.clone(), project.id.clone(), agent.id.clone());
        let menu_store = store.clone();
        let menu_agent = agent_id.clone();
        let button = buttons::pop_up(id.clone())
            .label(value)
            .accessibility_label(accessible)
            .disabled(project.is_archived)
            .dropdown_menu(move |menu, _, cx| {
                // Ensure a cold agent cache starts loading even if opened without hovering first.
                menu_store.update(cx, |store, cx| {
                    if !store.models.contains_key(&menu_agent)
                        && !store.model_errors.contains_key(&menu_agent)
                    {
                        store.ensure_models(menu_agent.clone(), cx);
                    }
                });
                let s = menu_store.read(cx);
                let Some(project) = s
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.id == project_id)
                    .cloned()
                else {
                    return menu;
                };
                let (live_main, others) = agents(&project, s);
                let used = project
                    .defaults
                    .agent
                    .clone()
                    .unwrap_or(live_main.id.clone());
                let live_agent = std::iter::once(&live_main)
                    .chain(&others)
                    .find(|a| a.id == menu_agent)
                    .cloned();
                let Some(live_agent) = live_agent else {
                    return menu;
                };
                let list = List {
                    store: menu_store.clone(),
                    seat: Seat::Threads,
                    project: project.id.clone(),
                    defaults: project.defaults.clone(),
                    main: live_main.id.clone(),
                };
                list.models(menu.scrollable(true), &live_agent, live_agent.id == used)
            });
        // Also warm the cache on hover so the list is ready when the menu opens.
        div()
            .id(SharedString::from(format!("{id}-row")))
            .on_hover(cx.listener(move |_, is_over: &bool, _, cx| {
                if *is_over {
                    store.update(cx, |store, cx| {
                        store.ensure_models(agent_id.clone(), cx);
                    });
                }
            }))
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
    let usual = store.usual_agent();
    let main = coordinator.map_or(&usual, |thread| &thread.harness);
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

/// Concise label, auto/Go badges, and effective live model for one role card.
fn describe_role<'a>(seat: Seat, agent: &'a Agent, defaults: &ProjectDefaults) -> RoleDisplay<'a> {
    let Agent {
        id, name, offers, ..
    } = agent;
    let picked = defaults.picked(seat, id);
    let its_own = || format!("{name}\u{2019}s own");
    if offers.is_empty() {
        let label = match picked {
            Some(picked) => picked.to_owned(),
            None if has_automatic(id) => "Automatic".to_owned(),
            None => its_own(),
        };
        return RoleDisplay {
            label,
            is_auto: picked.is_none() && has_automatic(id),
            is_go: picked.is_some_and(aere_limits::opencode::is_on_go),
            status_tag: Some("On start"),
            effective: None,
        };
    }
    let gone = picked.filter(|picked| offered(offers, picked).is_none());
    let model = defaults.model_for(seat, id, offers);
    let Some(model) = model.and_then(|model| offered(offers, &model)) else {
        return RoleDisplay {
            label: its_own(),
            is_auto: false,
            is_go: false,
            status_tag: gone.map(|_| "Unavailable"),
            effective: None,
        };
    };
    let is_auto = picked.is_none() || gone.is_some();
    RoleDisplay {
        label: without_notes(&model.display_name),
        is_auto,
        is_go: is_go_model(model),
        status_tag: gone.map(|_| "Unavailable"),
        effective: Some(model),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_reset_preserves_worktree_and_effort_ids_are_unique() {
        let worktree_only = ProjectDefaults {
            worktree: Some(true),
            ..ProjectDefaults::default()
        };
        assert!(!has_model_overrides(&worktree_only));

        let mut full = ProjectDefaults {
            agent: Some(HarnessId("opencode".into())),
            model: Some("maker/deep".into()),
            effort: Some("high".into()),
            worktree: Some(false),
            ..ProjectDefaults::default()
        };
        full.coordinator.insert("claude".into(), "opus".into());
        full.earlier.insert("codex".into(), "gpt".into());
        assert!(has_model_overrides(&full));
        let cleared = cleared_model_overrides(&full);
        assert!(!has_model_overrides(&cleared));
        assert_eq!(cleared.worktree, Some(false));

        let efforts: Vec<String> = ["default", "unset", "high", "high", "low"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let opts = effort_pill_options(&efforts);
        let slugs: Vec<&str> = opts.iter().map(|(s, _, _)| s.as_str()).collect();
        assert_eq!(
            slugs,
            ["unset", "opt-default", "opt-unset", "opt-high", "opt-low"]
        );
        let unique: std::collections::HashSet<&str> = slugs.iter().copied().collect();
        assert_eq!(unique.len(), slugs.len());
    }
}
