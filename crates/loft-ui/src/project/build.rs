// Changed for Aere Agents: new here.
//! "Build This…": a coding thread gets a design's frames. The dialog asks which frames, into which project and with which agent. A design
//! outside projects can also be built in its own chat, by the agent there.

use super::sheet::small_caps;
use crate::buttons::{self, Fits as _};
use crate::command_text::words_on_a_line;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use loft_protocol::{ArtifactInfo, DesignFrame, HarnessId, ProjectId, Request, Response};

const WIDTH: f32 = 440.;
const ROW: f32 = 24.;
/// So many frames are in sight at once.
const ROWS: f32 = 8.;
const NAME_CHARACTERS: usize = 80;
pub(super) const NO_FRAMES: &str = "This design has no frames yet.";

struct Done;

pub(crate) struct BuildCard {
    store: Entity<AppStore>,
    artifact: ArtifactInfo,
    version: u32,
    /// Each with whether it is built.
    frames: Vec<(DesignFrame, bool)>,
    /// The design's own chat can build it: it is outside projects.
    has_chat: bool,
    /// `None`: in that chat.
    project: Option<ProjectId>,
    /// The one the person picked for that project.
    harness: Option<HarnessId>,
    is_starting: bool,
    keys: FocusHandle,
}

impl EventEmitter<Done> for BuildCard {}

/// `picked`: the page of the frame that is picked on the canvas. Only that one is ticked then.
pub(super) fn ask(
    store: &Entity<AppStore>,
    artifact: ArtifactInfo,
    version: u32,
    picked: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let request = Request::DesignFrames {
        artifact_id: artifact.id.clone(),
        version,
    };
    let window = window.window_handle();
    let this = store.clone();
    store.update(cx, |store, cx| {
        store.request_result(request, cx, move |store, answer, cx| match answer {
            Ok(Response::DesignFrames { frames }) if frames.is_empty() => {
                cx.emit(StoreEvent::Notify {
                    message: NO_FRAMES.into(),
                    error: false,
                });
            }
            Ok(Response::DesignFrames { frames }) => {
                // (An answer comes without a window, and while the store is told.)
                cx.defer(move |cx| {
                    _ = window.update(cx, |_, window, cx| {
                        open(this, artifact, version, frames, picked, window, cx);
                    });
                });
            }
            Ok(_) => {}
            Err(err) => store.fail(err.message, cx),
        });
    });
}

fn open(
    store: Entity<AppStore>,
    artifact: ArtifactInfo,
    version: u32,
    frames: Vec<DesignFrame>,
    picked: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let only = picked.filter(|file| frames.iter().any(|frame| frame.file == *file));
    let frames = frames.into_iter().map(|frame| {
        let is_on = only.as_ref().is_none_or(|only| frame.file == *only);
        (frame, is_on)
    });
    let is_in_project = super::design::is_in_project(&store, &artifact, cx);
    let card = cx.new(|cx| BuildCard {
        frames: frames.collect(),
        has_chat: !is_in_project,
        project: is_in_project.then(|| artifact.project_id.clone()),
        store,
        artifact,
        version,
        harness: None,
        is_starting: false,
        keys: cx.focus_handle(),
    });
    let closes = |_, _: &Done, window: &mut Window, cx: &mut App| window.close_dialog(cx);
    window.subscribe(&card, cx, closes).detach();
    let keys = card.read(cx).keys.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let entered = card.clone();
        dialog
            .centered()
            .w(crate::theme::dialog_width(window, WIDTH))
            .title(crate::reader::title("Build this"))
            .on_ok(move |_, window, cx| {
                let entered = entered.clone();
                window.defer(cx, move |_, cx| {
                    entered.update(cx, |card, cx| card.start(cx));
                });
                false
            })
            .child(card.clone())
    });
    window.focus(&keys, cx);
}

impl BuildCard {
    fn agents(&self, cx: &App) -> Vec<(HarnessId, String)> {
        let all = self.store.read(cx).available_harnesses_all();
        let named = |(id, name)| (HarnessId(id), name);
        all.into_iter().map(named).collect()
    }

    /// The one that was picked, or the one that project's threads start with.
    fn harness(&self, cx: &App) -> Option<HarnessId> {
        let project = self.project.as_ref()?;
        let store = self.store.read(cx);
        let mut projects = store.workspace.projects.iter();
        let own = projects.find(|there| there.id == *project);
        let own = own.and_then(|project| project.defaults.agent.as_ref());
        let last = store.usual_agent();
        let wanted = [self.harness.as_ref(), own, Some(&last)];
        super::new_thread::agent(&self.agents(cx), wanted)
    }

    fn files(&self) -> Vec<String> {
        let picked = self.frames.iter().filter(|(_, is_on)| *is_on);
        picked.map(|(frame, _)| frame.file.clone()).collect()
    }

    fn can_start(&self, cx: &App) -> bool {
        let has_agent = match self.project {
            Some(_) => self.harness(cx).is_some(),
            None => self.has_chat,
        };
        !self.is_starting && has_agent && self.frames.iter().any(|(_, is_on)| *is_on)
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if !self.can_start(cx) {
            return;
        }
        self.is_starting = true;
        cx.notify();
        let request = Request::BuildDesign {
            artifact_id: self.artifact.id.clone(),
            version: self.version,
            files: self.files(),
            project_id: self.project.clone(),
            harness: self.harness(cx),
        };
        // (The person hears of it also when the dialog is closed by then.)
        let card = cx.weak_entity();
        self.store.update(cx, |store, cx| {
            store.request_result(request, cx, move |_, answer, cx| {
                let is_done = answer.is_ok();
                _ = card.update(cx, |card, cx| {
                    card.is_starting = false;
                    cx.notify();
                    if is_done {
                        cx.emit(Done);
                    }
                });
                let (message, error) = match answer {
                    Ok(Response::Thread { thread }) => (super::new_thread::started(&thread), false),
                    Ok(_) => return,
                    Err(err) => (err.message, true),
                };
                cx.emit(StoreEvent::Notify { message, error });
            });
        });
    }

    fn frame(
        &self,
        ix: usize,
        (frame, is_on): &(DesignFrame, bool),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = SharedString::from(words_on_a_line(&frame.name, NAME_CHARACTERS));
        let icon = match is_on {
            true => IconName::SquareCheck,
            false => IconName::Square,
        };
        let row = h_flex().id(("build-frame", ix));
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(move || format!("build frame {ix}"));
        row.flex_none()
            .h(px(ROW))
            .gap(px(8.))
            .items_center()
            .cursor_pointer()
            .says(name.clone())
            .picked(*is_on)
            .child(Icon::new(icon).small().text_color(match is_on {
                true => p.accent,
                false => p.muted_foreground,
            }))
            .child(div().min_w_0().truncate().text_sm().child(name))
            .claims_press()
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some((_, is_on)) = this.frames.get_mut(ix) {
                    *is_on = !*is_on;
                }
                cx.notify();
            }))
    }

    fn place(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let store = self.store.read(cx);
        let there = store.workspace.projects.iter();
        let projects: Vec<_> = there
            .filter(|project| !store.is_chats(project) && !project.is_archived)
            .map(|project| (Some(project.id.clone()), project.name.clone()))
            .collect();
        let chat = self.has_chat.then(|| (None, "This chat".to_owned()));
        let places: Vec<_> = chat.into_iter().chain(projects).collect();
        let now = self.project.clone();
        let name = places.iter().find(|(id, _)| *id == now);
        let name = name.map_or_else(String::new, |(_, name)| name.clone());
        let view = cx.weak_entity();
        named("build into", buttons::pop_up("build-into").on_row())
            .accessibility_label(format!("Into: {name}"))
            .label(name)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &places {
                    let (view, to) = (view.clone(), id.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(*id == now);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        _ = view.update(cx, |view, cx| {
                            // (Another project has its own agent for threads.)
                            if view.project != to {
                                view.harness = None;
                            }
                            view.project = to.clone();
                            cx.notify();
                        });
                    }));
                }
                menu.scrollable(true)
            })
    }

    fn with(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let agents = self.agents(cx);
        let now = self.harness(cx);
        let name = agents.iter().find(|(id, _)| Some(id) == now.as_ref());
        let name = name.map_or("No agent set up".to_owned(), |(_, name)| name.clone());
        let view = cx.weak_entity();
        named("build with", buttons::pop_up("build-with").on_row())
            .accessibility_label(format!("Agent: {name}"))
            .label(name)
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &agents {
                    let (view, id) = (view.clone(), id.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(now.as_ref() == Some(&id));
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        _ = view.update(cx, |view, cx| {
                            view.harness = Some(id.clone());
                            cx.notify();
                        });
                    }));
                }
                menu
            })
    }
}

fn named(name: &'static str, button: Button) -> Button {
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(move || name.into());
    #[cfg(not(all(test, feature = "test-support")))]
    let _ = name;
    button
}

impl Render for BuildCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let frames: Vec<_> = (self.frames.iter().enumerate())
            .map(|(ix, frame)| self.frame(ix, frame, &p, cx))
            .collect();
        let part = |caps: &str| v_flex().gap(px(6.)).child(small_caps(caps, &p));
        let place = h_flex().child(self.place(cx));
        // (In its own chat the agent is the chat's.)
        let agent =
            (self.project.is_some()).then(|| part("WITH").child(h_flex().child(self.with(cx))));
        v_flex()
            .key_context(super::KEY_CONTEXT)
            .track_focus(&self.keys)
            .gap(px(16.))
            .child(
                part("FRAMES").child(
                    v_flex()
                        .id("build-frames")
                        .max_h(px(ROW * ROWS))
                        .overflow_y_scroll()
                        .children(frames),
                ),
            )
            .child(part("INTO").child(place))
            .children(agent)
            .child(
                h_flex()
                    .gap(px(8.))
                    .justify_end()
                    .child(
                        named("cancel build", buttons::soft("cancel-build"))
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done))),
                    )
                    .child(
                        named("start build", buttons::main("start-build"))
                            .label("Start")
                            .disabled(!self.can_start(cx))
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    ),
            )
    }
}
