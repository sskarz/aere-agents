// Changed for Aere Agents: new here.
//! What a project's threads may do without asking, because the person picked "Always allow in this project" on a card: a line for each, and an
//! × that has them ask again. Part of the project's settings.

use super::{Asking, went_away};
use crate::press::ClaimsPress as _;
use crate::settings::project_card::nothing;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable as _, h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    AnyElement, ClickEvent, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use loft_protocol::{Allowed, ErrorBody, ProjectId, Request, Response};

pub(crate) struct AllowedView {
    store: Entity<AppStore>,
    project: ProjectId,
    /// `None` until the engine said.
    allowed: Option<Vec<Allowed>>,
    /// The one that was taken back last, and its place, while that can be undone.
    taken_back: Option<(Allowed, usize)>,
    asking: Asking,
    was_connected: bool,
    problem: Option<SharedString>,
    _subs: [Subscription; 2],
}

impl AllowedView {
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::AllowedChanged { project_id } = event
                    && *project_id == this.project
                {
                    this.ask(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.ask(cx);
                }
                this.was_connected = is_connected;
            }),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            allowed: None,
            taken_back: None,
            asking: Asking::default(),
            problem: None,
            _subs: subs,
        };
        this.ask(cx);
        this
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.asking.begins() {
            let project_id = self.project.clone();
            let store = self.store.clone();
            let list = Request::ListAllowed { project_id };
            request_in(&store, list, cx, |this, answer, cx| {
                this.got(answer, cx);
                if this.asking.ends() {
                    this.ask(cx);
                }
            });
        }
    }

    fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::Allowed { allowed }) => {
                self.allowed = Some(allowed);
                self.problem = None;
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    /// Its threads ask before `what` again.
    fn take_back(&mut self, what: &Allowed, cx: &mut Context<Self>) {
        let place = self.allowed.as_ref();
        let Some(at) = place.and_then(|all| all.iter().position(|one| one == what)) else {
            return;
        };
        let (allowed, project_id) = (what.clone(), self.project.clone());
        let gone = (allowed.clone(), at);
        let store = self.store.clone();
        let request = Request::TakeBackAllowed {
            project_id,
            allowed,
        };
        request_in(&store, request, cx, |this, answer, cx| {
            match answer {
                Ok(_) => this.taken_back = Some(gone),
                Err(err) => this.problem = Some(err.message.into()),
            }
            this.ask(cx);
            cx.notify();
        });
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some((allowed, at)) = self.taken_back.take() else {
            return;
        };
        let gone = (allowed.clone(), at);
        let request = Request::PutBackAllowed {
            project_id: self.project.clone(),
            allowed,
            at,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            if let Err(err) = answer {
                this.problem = Some(err.message.into());
                this.taken_back.get_or_insert(gone);
            }
            this.ask(cx);
            cx.notify();
        });
        cx.notify();
    }

    fn row(&self, at: usize, what: &Allowed, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let words = what.words(crate::command_text::words_on_a_line);
        let (pressed, picked, view) = (what.clone(), what.clone(), cx.entity());
        let close = div()
            .id(("take-back", at))
            .flex_none()
            .size(px(22.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(p.muted_foreground)
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .claims_press()
            .child(Icon::new(IconName::Close).xsmall())
            .tooltip(|window, cx| Tooltip::new("Ask again before doing this").build(window, cx))
            // (The second click of a double-click would fall on the row that comes up from below.)
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                if e.click_count() < 2 {
                    this.take_back(&pressed, cx);
                }
            }));
        #[cfg(all(test, feature = "test-support"))]
        let close = close.debug_selector(move || format!("take back {at}"));
        h_flex()
            .id(("allowed", at))
            .h(px(36.))
            .pl(px(10.))
            .pr(px(8.))
            .gap(px(6.))
            .rounded(px(9.))
            .bg(p.muted)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::ask::sheet::points(14.))
                    .child(words),
            )
            .child(close)
            .context_menu(move |menu, _, _| {
                let (view, picked) = (view.clone(), picked.clone());
                menu.item(
                    PopupMenuItem::new("Remove Permission").on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.take_back(&picked, cx));
                    }),
                )
            })
            .into_any_element()
    }
}

impl Render for AllowedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let quiet =
            |words: SharedString| div().text_sm().text_color(p.muted_foreground).child(words);
        let mut list = v_flex().w_full().py(px(10.)).gap(px(6.));
        if let Some(problem) = &self.problem {
            list = list.child(div().text_sm().text_color(p.danger).child(problem.clone()));
        }
        let allowed = self.allowed.clone().unwrap_or_default();
        for (at, what) in allowed.iter().enumerate() {
            list = list.child(self.row(at, what, &p, cx));
        }
        if self.allowed.is_some() && allowed.is_empty() {
            list = list.child(nothing("Threads ask before they act.", &p));
        }
        if let Some((what, _)) = &self.taken_back {
            let words = what.words(crate::command_text::words_on_a_line);
            let undo = Button::new("undo-take-back");
            #[cfg(all(test, feature = "test-support"))]
            let undo = undo.debug_selector(|| "undo take back".into());
            list = list.child(
                h_flex()
                    .gap_2()
                    .child(
                        quiet(format!("Asks again: {words}").into())
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        undo.cursor_pointer()
                            .label("Undo")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                    ),
            );
        }
        list
    }
}
