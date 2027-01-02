// Changed for Aere Agents: new here.
//! The person's comments on an artifact. While they comment, a layer of the app's own lies over the page: it takes every press, so the page
//! doesn't learn of them, and passes on nothing but the wheel. The engine says what is under the pointer, and what it says is a page's words.
//!
//! A comment that isn't sent waits in the tray under the page, also when the artifact is closed.

use super::Asking;
use super::artifact::ArtifactView;
use crate::buttons::{self, Fits as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::request_in;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactPin, ArtifactSpot, PageRect, Request, RequestId,
    Response, ThreadId,
};
use std::hash::{Hash as _, Hasher as _};
use std::time::Duration;

const PLACE_CHARACTERS: usize = 240;
/// The engine keeps no more of one (`aere_artifacts::limits`).
const MOST_CHARACTERS: usize = 2_000;
/// The pointer may tremble so far, and it is still a press.
const TREMBLES: f32 = 4.;
/// So long the engine can take it back.
const UNDO: Duration = Duration::from_secs(8);
const PIN: f32 = 20.;
/// A page that changes all the time is asked for its pins so often.
const LOOKS_AGAIN: Duration = Duration::from_millis(300);

type At = (f64, f64);

/// A comment being written.
struct Draft {
    /// `None`: another one's words are being changed.
    spot: Option<ArtifactSpot>,
    of: Option<ArtifactCommentId>,
    /// The version it is on.
    version: u32,
    place: String,
    body: Entity<TextareaState>,
    /// What it said before it was changed.
    before: String,
    is_busy: bool,
    _sub: Subscription,
}

#[derive(Default)]
pub(crate) struct Comments {
    pub(super) all: Vec<ArtifactComment>,
    /// The person comments: presses are for that, not for the page.
    pub(super) is_on: bool,
    /// What is under the pointer.
    spot: Option<ArtifactSpot>,
    /// The engine is asked about one place at a time. This is the one it is asked next.
    looks: Option<(At, Option<At>)>,
    is_looking: bool,
    /// How often what was under the pointer went away: what was asked before that is about something else.
    aways: u64,
    pressed: Option<Point<Pixels>>,
    /// How many presses there were: only the last one's answer counts.
    presses: u64,
    draft: Option<Draft>,
    pins: Vec<ArtifactPin>,
    asking: Asking,
    /// The page changed, and its pins are looked at in a moment.
    soon: Option<Task<()>>,
    /// Those that were just removed, while that can be undone.
    removed: Option<Removed>,
    is_sending: bool,
    problem: Option<SharedString>,
}

struct Removed {
    ids: Vec<ArtifactCommentId>,
    /// One of them was being changed.
    draft: Option<Draft>,
    _over: Task<()>,
}

impl Comments {
    /// Nothing is under the pointer now.
    fn looks_away(&mut self) {
        self.spot = None;
        self.looks = None;
        self.aways += 1;
    }

    fn waiting(&self) -> Vec<ArtifactCommentId> {
        let waits = self.all.iter().filter(|comment| comment.sent.is_none());
        waits.map(|comment| comment.id.clone()).collect()
    }

    /// What a press on the page or on another comment mustn't take away.
    fn has_unsaved(&self, cx: &App) -> bool {
        self.draft.as_ref().is_some_and(|draft| {
            draft.is_busy || draft.body.read(cx).value().trim() != draft.before.trim()
        })
    }
}

/// Whose comments they are for: the chat's id, and what it goes by.
type Reader = (ThreadId, String);

impl ArtifactView {
    /// There is a comment, or a change of one, that would be lost with this.
    pub fn has_unsaved(&self, cx: &App) -> bool {
        self.comments.has_unsaved(cx) && !self.is_gone_for_good()
    }

    pub(super) fn toggle_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_video() {
            if self.comments.draft.is_none()
                && let Some(version) = self.version()
            {
                self.comments.is_on = true;
                self.link = None;
                let spot = ArtifactSpot {
                    anchor: serde_json::json!({ "what": "video" }),
                    place: "On the video".to_owned(),
                    rects: Vec::new(),
                };
                self.write(
                    Some(spot),
                    None,
                    version,
                    "On the video".to_owned(),
                    "",
                    window,
                    cx,
                );
                return;
            }
            if !self.comments.has_unsaved(cx) {
                self.comments.draft = None;
                self.comments.is_on = false;
                cx.notify();
            } else {
                self.goes_to_unsaved(window, cx);
            }
            return;
        }
        self.comments.is_on = !self.comments.is_on;
        if self.comments.is_on {
            self.link = None;
            window.focus(&self.focus, cx);
        }
        self.cover_page(cx);
        self.moved();
        self.comments.pressed = None;
        cx.notify();
    }

    /// While the person comments, the page learns of nothing they do.
    fn cover_page(&self, cx: &mut Context<Self>) {
        let is_on = self.comments.is_on;
        if let Some(page) = self.page() {
            page.update(cx, |page, cx| page.cover(is_on, cx));
        }
    }

    /// The page moves: what is outlined isn't there any more.
    fn moved(&mut self) {
        self.comments.looks_away();
        if let Some(spot) = (self.comments.draft.as_mut()).and_then(|draft| draft.spot.as_mut()) {
            spot.rects.clear();
        }
    }

    /// The page looks different now, and may again in a moment.
    pub(super) fn look_for_pins_soon(&mut self, cx: &mut Context<Self>) {
        if self.is_design() || self.comments.all.is_empty() || self.comments.soon.is_some() {
            return;
        }
        self.comments.soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOKS_AGAIN).await;
            _ = this.update(cx, |this, cx| {
                this.comments.soon = None;
                if this.page().is_some_and(|page| page.read(cx).is_in_sight()) {
                    this.ask_for_pins(cx);
                }
            });
        }));
    }

    /// Another version stands there.
    pub(super) fn turned(&mut self, cx: &mut Context<Self>) {
        // (On a design they stand on the canvas.)
        if self.is_design() {
            return;
        }
        self.cover_page(cx);
        self.comments.pins.clear();
        // What was begun stays, but where it is in the new one isn't known.
        self.moved();
        self.ask_for_pins(cx);
    }

    /// Where the pins are now: the page moves under them.
    pub(super) fn ask_for_pins(&mut self, cx: &mut Context<Self>) {
        if self.comments.all.is_empty() {
            self.comments.pins.clear();
            return;
        }
        let id = self.page().and_then(|page| page.read(cx).id().cloned());
        let Some(id) = id else { return };
        if !self.comments.asking.begins() {
            return;
        }
        let store = self.store.clone();
        let asked = id.clone();
        request_in(
            &store,
            Request::ArtifactPins { id },
            cx,
            move |this, answer, cx| {
                let now = this.page().and_then(|page| page.read(cx).id().cloned());
                if let Ok(Response::ArtifactPins { pins }) = answer
                    && now == Some(asked)
                    && this.comments.pins != pins
                {
                    this.comments.pins = pins;
                    cx.notify();
                }
                if this.comments.asking.ends() {
                    this.ask_for_pins(cx);
                }
            },
        );
    }

    fn look(&mut self, at: At, to: Option<At>, cx: &mut Context<Self>) {
        self.comments.looks = Some((at, to));
        if self.comments.is_looking {
            return;
        }
        self.look_at_next(cx);
    }

    fn look_at_next(&mut self, cx: &mut Context<Self>) {
        let Some((at, to)) = self.comments.looks.take() else {
            return;
        };
        self.comments.is_looking = true;
        let aways = self.comments.aways;
        self.ask_at(at, to, cx, move |this, spot, cx| {
            this.comments.is_looking = false;
            let is_there = this.comments.is_on && this.comments.aways == aways;
            if is_there && this.comments.spot != spot {
                this.comments.spot = spot;
                cx.notify();
            }
            this.look_at_next(cx);
        });
    }

    fn ask_at(
        &mut self,
        (x, y): At,
        to: Option<At>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<ArtifactSpot>, &mut Context<Self>) + 'static,
    ) {
        let id = self.page().and_then(|page| page.read(cx).id().cloned());
        let Some(id) = id.filter(|_| !self.is_changing()) else {
            then(self, None, cx);
            return;
        };
        let store = self.store.clone();
        let asked = id.clone();
        let request = Request::ArtifactAt { id, x, y, to };
        request_in(&store, request, cx, move |this, answer, cx| {
            let now = this.page().and_then(|page| page.read(cx).id().cloned());
            let spot = match answer {
                Ok(Response::ArtifactSpot { spot }) if now == Some(asked) => spot,
                _ => None,
            };
            then(this, spot, cx);
        });
    }

    fn at(&self, position: Point<Pixels>, cx: &Context<Self>) -> Option<At> {
        let (x, y) = self.page()?.read(cx).page_point(position)?;
        Some((x.into(), y.into()))
    }

    fn pointed(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.comments.draft.is_some() {
            return;
        }
        let Some(here) = self.at(event.position, cx) else {
            return;
        };
        let from = self.comments.pressed.filter(|_| event.dragging());
        match from.and_then(|from| self.at(from, cx)) {
            Some(from) => self.look(from, Some(here), cx),
            None => self.look(here, None, cx),
        }
    }

    fn let_go(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.comments.pressed.take() else {
            return;
        };
        // Who marks a line to its end easily goes over the edge, or ends on a pin.
        let until = self
            .page()
            .map(|page| page.read(cx).nearest(event.position));
        let until = until.unwrap_or(event.position);
        let moved = until - from;
        let is_words = f32::from(moved.x).hypot(f32::from(moved.y)) > TREMBLES;
        let (Some(at), Some(to)) = (self.at(from, cx), self.at(until, cx)) else {
            return;
        };
        let window = window.window_handle();
        self.comments.presses += 1;
        let press = self.comments.presses;
        self.ask_at(at, is_words.then_some(to), cx, move |this, spot, cx| {
            let (Some(spot), Some(version)) = (spot, this.version()) else {
                return;
            };
            // Meanwhile they pressed elsewhere, or stopped commenting.
            if !this.comments.is_on || this.comments.presses != press {
                return;
            }
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                _ = window.update(cx, |_, window, cx| {
                    _ = view.update(cx, |this, cx| {
                        let place = spot.place.clone();
                        this.write(Some(spot), None, version, place, "", window, cx);
                    });
                });
            });
        });
    }

    /// To the words that aren't saved yet, if there are any.
    fn goes_to_unsaved(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_unsaved = self.comments.has_unsaved(cx);
        if let Some(draft) = self.comments.draft.as_ref().filter(|_| is_unsaved) {
            draft.body.update(cx, |body, cx| body.focus(window, cx));
        }
        is_unsaved
    }

    #[allow(clippy::too_many_arguments)]
    fn write(
        &mut self,
        spot: Option<ArtifactSpot>,
        of: Option<ArtifactCommentId>,
        version: u32,
        place: String,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Words that were begun go along to another place, and never away.
        let begun = (self.comments.draft.as_ref()).filter(|draft| draft.of == of && !draft.is_busy);
        if begun.is_none() && self.goes_to_unsaved(window, cx) {
            return;
        }
        let (before, begun) = begun.map_or_else(
            || (words.to_owned(), words.to_owned()),
            |draft| {
                let begun = draft.body.read(cx).value().to_string();
                (draft.before.clone(), begun)
            },
        );
        // (The person may have gone on somewhere else while the engine looked.)
        let has_keys = self.focus.contains_focused(window, cx) || spot.is_none();
        let body = cx.new(|cx| {
            let mut body = TextareaState::new(window, cx).placeholder("What should change?");
            let end = begun.len();
            body.set_value(begun, window, cx);
            body.set_selected_range(end..end, cx);
            if has_keys {
                body.focus(window, cx);
            }
            body
        });
        let sub = cx.subscribe(&body, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.comments.looks_away();
        self.comments.problem = None;
        self.comments.draft = Some(Draft {
            spot,
            of,
            version,
            place,
            body,
            before,
            is_busy: false,
            _sub: sub,
        });
        cx.notify();
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.comments.draft else {
            return;
        };
        let field = draft.body.clone();
        let body = field.read(cx).value().trim().to_owned();
        if body.chars().count() > MOST_CHARACTERS {
            self.comments.problem = Some("A comment holds 2,000 characters at most.".into());
            cx.notify();
            return;
        }
        if body.is_empty() || std::mem::replace(&mut draft.is_busy, true) {
            return;
        }
        let (artifact_id, said) = (self.id.clone(), body.clone());
        let request = match (&draft.of, &draft.spot) {
            (Some(comment_id), _) => Request::EditArtifactComment {
                artifact_id,
                comment_id: comment_id.clone(),
                body,
            },
            (None, Some(spot)) => Request::AddArtifactComment {
                artifact_id,
                version: draft.version,
                anchor: spot.anchor.clone(),
                body,
            },
            (None, None) => return,
        };
        let had: Vec<_> = self.comments.all.iter().map(|had| had.id.clone()).collect();
        self.tell(request, cx, move |this, kept, cx| {
            let draft = &mut this.comments.draft;
            let Some(draft) = draft.as_mut().filter(|draft| draft.body == field) else {
                return;
            };
            draft.is_busy = false;
            let Some(kept) = kept else { return };
            if field.read(cx).value().trim() == said {
                this.comments.draft = None;
                return;
            }
            // What they wrote since stays, and is of the comment there is now.
            if draft.of.is_none()
                && let Response::Artifact { comments, .. } = kept
            {
                let new = |new: &&ArtifactComment| !had.contains(&new.id);
                draft.of = comments.iter().find(new).map(|new| new.id.clone());
            }
            draft.before = said;
        });
    }

    /// The engine is told something about the comments. What it says against that stands in the tray, and what was written stays.
    fn tell(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Option<&Response>, &mut Context<Self>) + 'static,
    ) {
        self.comments.problem = None;
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            then(this, answer.as_ref().ok(), cx);
            match answer {
                Ok(answer) => this.got(Ok(answer), cx),
                Err(err) => this.comments.problem = Some(err.message.into()),
            }
            cx.notify();
        });
        cx.notify();
    }

    fn remove(&mut self, comment_ids: Vec<ArtifactCommentId>, cx: &mut Context<Self>) {
        let request = Request::RemoveArtifactComments {
            artifact_id: self.id.clone(),
            comment_ids: comment_ids.clone(),
        };
        self.tell(request, cx, |this, done, cx| {
            if done.is_some() {
                this.are_gone(comment_ids, cx);
            }
        });
    }

    /// These can be had back for a while, with what was being changed in one of them.
    fn are_gone(&mut self, ids: Vec<ArtifactCommentId>, cx: &mut Context<Self>) {
        let is_gone = |draft: &mut Draft| (draft.of.as_ref()).is_some_and(|id| ids.contains(id));
        let draft = self.comments.draft.take_if(is_gone);
        let _over = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO).await;
            _ = this.update(cx, |this, cx| {
                this.comments.removed = None;
                cx.notify();
            });
        });
        self.comments.removed = Some(Removed { ids, draft, _over });
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // There is one place to write in. What was begun meanwhile comes first.
        let brings_words = self
            .comments
            .removed
            .as_ref()
            .is_some_and(|r| r.draft.is_some());
        if brings_words && self.goes_to_unsaved(window, cx) {
            return;
        }
        let Some(Removed { ids, draft, .. }) = self.comments.removed.take() else {
            return;
        };
        if draft.is_some() {
            self.comments.draft = draft;
        }
        let artifact_id = self.id.clone();
        let request = Request::RestoreArtifactComments {
            artifact_id,
            comment_ids: ids.clone(),
        };
        self.tell(request, cx, |this, back, cx| {
            // The engine may be away for a moment: they can be had back again.
            if back.is_none() && this.comments.removed.is_none() {
                this.are_gone(ids, cx);
            }
        });
    }

    fn send(&mut self, to: Option<ThreadId>, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.comments.is_sending, true) {
            return;
        }
        let request = Request::SendArtifactComments {
            artifact_id: self.id.clone(),
            comment_ids: self.comments.waiting(),
            to,
        };
        let ids = self.comments.waiting();
        self.tell(request, cx, move |this, answer, cx| {
            this.comments.is_sending = false;
            let Some(Response::Artifact { comments, .. }) = answer else {
                return;
            };
            // (The engine says to whom, by the name the person knows.)
            let sent = (comments.iter())
                .filter(|comment| ids.contains(&comment.id))
                .find_map(|comment| comment.sent.as_ref());
            if let Some(sent) = sent {
                let to = crate::command_text::words_on_a_line(&sent.to, 40);
                this.says(format!("Sent {} to {to}.", counted(ids.len())), cx);
            }
            if this.comments.is_on {
                this.comments.is_on = false;
                this.cover_page(cx);
                this.moved();
                this.comments.pressed = None;
            }
        });
    }

    /// The chat that gets them unless the person picks another: the one that made it, or else the coordinator. And all the others.
    fn readers(&self, cx: &Context<Self>) -> (Option<Reader>, Vec<Reader>) {
        let Some(artifact) = &self.artifact else {
            return (None, Vec::new());
        };
        let store = self.store.read(cx);
        let threads = &store.workspace.threads;
        let is_open = |thread: &&loft_protocol::Thread| {
            thread.status != loft_protocol::ThreadStatus::Archived && !thread.is_resolved()
        };
        let named = |thread: &loft_protocol::Thread| {
            let name = match thread.number() {
                Some(number) => format!("t{number}"),
                None if thread.is_coordinator() => "the coordinator".into(),
                None => "the chat".into(),
            };
            (thread.id.clone(), name)
        };
        let here = threads
            .iter()
            .filter(|t| t.project_id == artifact.project_id);
        let mut others: Vec<_> = (here.filter(is_open))
            .filter(|thread| thread.is_coordinator() || thread.number().is_some())
            .collect();
        others.sort_by_key(|thread| thread.number());
        let maker = (threads.iter()).find(|thread| thread.id == artifact.thread_id);
        let first = maker
            .filter(is_open)
            .or_else(|| store.coordinator(&artifact.project_id));
        (first.map(named), others.into_iter().map(named).collect())
    }

    // -- what it looks like -----------------------------------------------------

    /// Over the page, while the person comments or has commented.
    pub(super) fn comment_layer(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let page = self.page()?.read(cx);
        let on_page = |rect: &PageRect| page.on_screen(rect);
        let drafted = self.comments.draft.as_ref().and_then(|d| d.spot.as_ref());
        // (Where the page says why it isn't there it has a button.)
        let is_on = self.comments.is_on && !page.has_note();
        let outlined = drafted.or(self.comments.spot.as_ref().filter(|_| is_on));
        let outlines: Vec<_> = (outlined.iter())
            .flat_map(|spot| spot.rects.iter().take(60))
            .filter_map(on_page)
            .map(|at| {
                div()
                    .absolute()
                    .left(at.origin.x - px(2.))
                    .top(at.origin.y - px(2.))
                    .w(at.size.width + px(4.))
                    .h(at.size.height + px(4.))
                    .rounded(px(4.))
                    .border_2()
                    .border_color(p.accent)
            })
            .collect();
        // Those on the same place stand beside each other.
        let mut stand: Vec<Point<Pixels>> = Vec::new();
        let pins: Vec<_> = (self.comments.all.iter().enumerate())
            .filter_map(|(ix, comment)| {
                let pin = self.comments.pins.iter().find(|pin| pin.id == comment.id)?;
                let at = on_page(pin.rect.as_ref()?)?;
                let id = comment.id.clone();
                let (mut x, y) = (at.origin.x + at.size.width, at.origin.y);
                let hides = |x: Pixels, there: &Point<Pixels>| {
                    (there.x - x).abs() < px(PIN) && (there.y - y).abs() < px(PIN)
                };
                while x > px(PIN) && stand.iter().any(|there| hides(x, there)) {
                    x -= px(PIN);
                }
                stand.push(Point { x, y });
                let pin = div().id(("pin", ix));
                let pin = pin.says(format!("Comment {}", ix + 1));
                #[cfg(all(test, feature = "test-support"))]
                let pin = pin.debug_selector(move || format!("pin {}", ix + 1));
                Some(
                    pin.absolute()
                        .left(x - px(PIN / 2.))
                        .top(y - px(PIN / 2.))
                        .child(number(ix, comment.sent.is_some(), p))
                        .cursor_pointer()
                        // The page under it doesn't learn of the press.
                        .occlude()
                        .claims_press()
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.reopen(&id, window, cx);
                        })),
                )
            })
            .collect();
        if !is_on && pins.is_empty() && outlines.is_empty() {
            return None;
        }
        let layer = div().id("comment-layer").absolute().size_full();
        #[cfg(all(test, feature = "test-support"))]
        let layer = layer.debug_selector(|| "comment layer".into());
        let layer = layer.when(is_on, |d| {
            d.occlude()
                .cursor(gpui_kit::CursorStyle::Crosshair)
                .on_mouse_move(cx.listener(|this, event, _, cx| this.pointed(event, cx)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.comments.pressed = Some(event.position);
                        if !this.focus.contains_focused(window, cx) {
                            window.focus(&this.focus, cx);
                        }
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_up(MouseButton::Left, cx.listener(Self::let_go))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::let_go))
                .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                    this.moved();
                    if let Some(page) = this.page().cloned() {
                        page.update(cx, |page, cx| page.on_scroll(event, window, cx));
                    }
                }))
                .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                    if !*is_over {
                        this.comments.looks_away();
                        cx.notify();
                    }
                }))
        });
        Some(layer.children(outlines).children(pins))
    }

    /// The person looks at one again, to change what it says.
    fn reopen(&mut self, id: &ArtifactCommentId, window: &mut Window, cx: &mut Context<Self>) {
        let comment = self.comments.all.iter().find(|comment| comment.id == *id);
        let Some(comment) = comment.filter(|comment| comment.sent.is_none()) else {
            return;
        };
        let (body, place) = (comment.body.clone(), comment.place.clone());
        let version = comment.version;
        self.write(None, Some(id.clone()), version, place, &body, window, cx);
    }

    pub(super) fn tray(
        &self,
        p: &Palette,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let comments = &self.comments;
        let has_none = comments.all.is_empty() && comments.draft.is_none();
        if has_none && comments.removed.is_none() && !comments.is_on {
            return None;
        }
        let rows: Vec<_> = (comments.all.iter().enumerate())
            .map(|(ix, comment)| self.comment(ix, comment, p, cx))
            .collect();
        let problem = comments.problem.clone();
        Some(
            v_flex()
                .flex_none()
                .border_t_1()
                .border_color(p.border)
                .when(!rows.is_empty(), |d| {
                    d.child(
                        v_flex()
                            .id("comments")
                            .max_h(px(190.))
                            .overflow_y_scroll()
                            .px(px(6.))
                            .py(px(6.))
                            .children(rows),
                    )
                })
                .children(problem.map(|problem| {
                    div()
                        .px(px(12.))
                        .pb(px(8.))
                        .text_sm()
                        .text_color(p.danger)
                        .child(problem)
                }))
                .children(self.caption_of_all(p))
                .children(self.draft(p, cx))
                .children(self.foot(p, cx)),
        )
    }

    fn comment(
        &self,
        ix: usize,
        comment: &ArtifactComment,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (id, removes) = (comment.id.clone(), comment.id.clone());
        let place = crate::command_text::words_on_a_line(&comment.short_place, PLACE_CHARACTERS);
        let said = comment.sent.as_ref().map(|sent| {
            let to = crate::command_text::words_on_a_line(&sent.to, 40);
            format!(" · sent to {to}")
        });
        let is_old = Some(comment.version) != self.version();
        let version = is_old.then(|| format!(" · v{}", comment.version));
        let row = h_flex().id(("comment", ix));
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(move || format!("comment {}", ix + 1));
        let remove = buttons::glyph(("remove-comment", ix));
        let remove = remove.accessibility_label(format!("Remove comment {}", ix + 1));
        #[cfg(all(test, feature = "test-support"))]
        let remove = remove.debug_selector(move || format!("remove comment {}", ix + 1));
        row.px(px(6.))
            .py(px(5.))
            .gap(px(9.))
            .items_start()
            .rounded(px(aere_ink::Corners::Row.radius()))
            .when(comment.sent.is_none(), |d| {
                d.cursor_pointer().hover(|d| d.bg(p.hover))
            })
            .child(number(ix, comment.sent.is_some(), p))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().min_w_0().child(crate::text::rendered(
                        SharedString::from(format!("comment-md-{ix}")),
                        crate::command_text::words(&comment.body),
                        p,
                    )))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(
                                [Some(place), version, said]
                                    .into_iter()
                                    .flatten()
                                    .collect::<String>(),
                            ),
                    ),
            )
            .child(remove.icon(IconName::X).xsmall().on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.remove(vec![removes.clone()], cx);
                },
            )))
            .says(crate::text::plain_summary(&comment.body, 200))
            .on_click(cx.listener(move |this, _, window, cx| this.reopen(&id, window, cx)))
    }

    fn draft(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let draft = self.comments.draft.as_ref()?;
        let is_empty = draft.body.read(cx).value().trim().is_empty();
        let keep = buttons::main("keep-comment").on_row();
        #[cfg(all(test, feature = "test-support"))]
        let keep = keep.debug_selector(|| "keep comment".into());
        let text = Textarea::new(&draft.body).h(px(72.));
        let text = crate::reader::lets_tab_go(div()).child(text);
        #[cfg(all(test, feature = "test-support"))]
        let text = (div().debug_selector(|| "comment text".into())).child(text);
        Some(
            v_flex()
                .flex_none()
                .p(px(12.))
                .gap_2()
                .border_t_1()
                .border_color(p.border)
                .child(div().text_sm().text_color(p.muted_foreground).child(
                    crate::command_text::words_on_a_line(&draft.place, PLACE_CHARACTERS),
                ))
                .child(text)
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            buttons::soft("leave-comment")
                                .on_row()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.comments.draft = None;
                                    this.comments.problem = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            keep.label("Save")
                                .disabled(is_empty || draft.is_busy)
                                .on_click(cx.listener(|this, _, _, cx| this.keep(cx))),
                        ),
                ),
        )
    }

    /// Under the comments: what was removed, or whom those that wait go to.
    /// "2 comments on a4 · “Pricing page” (v2) · 1 sent", or what to do first.
    fn caption_of_all(&self, p: &Palette) -> Option<impl IntoElement + use<>> {
        let artifact = self.artifact.as_ref()?;
        let waiting = self.comments.waiting().len();
        let sent: Vec<_> = (self.comments.all.iter())
            .filter_map(|comment| comment.sent.as_ref())
            .collect();
        let words = if waiting > 0 {
            let unsent = self.comments.all.iter().filter(|of| of.sent.is_none());
            let mut versions: Vec<u32> = unsent.map(|comment| comment.version).collect();
            versions.sort_unstable();
            versions.dedup();
            let on = match versions[..] {
                [] => format!("v{}", artifact.version),
                [only] => format!("v{only}"),
                [first, second] => format!("v{first} and v{second}"),
                [first, .., last] => format!("v{first} to v{last}"),
            };
            let title = super::artifacts::title(artifact);
            let on = format!("{} · “{title}” ({on})", artifact.handle);
            let mut words = format!("{} on {on}", counted(waiting));
            if !sent.is_empty() {
                words += &format!(" · {} sent", sent.len());
            }
            words
        } else if let Some(last) = sent.last() {
            let is_one = sent.iter().all(|sent| sent.to == last.to);
            let to = is_one.then(|| crate::command_text::words_on_a_line(&last.to, 40));
            let to = to.map_or_else(String::new, |to| format!(" to {to}"));
            format!("{} sent{to} · done when it’s updated", counted(sent.len()))
        } else if self.comments.is_on && self.comments.draft.is_none() {
            if self.is_video() {
                "Add a comment on this video.".into()
            } else {
                "Click anything here, or select words, to comment on it.".into()
            }
        } else {
            return None;
        };
        Some(
            crate::reader::line("comments-caption", words)
                .px(px(12.))
                .py(px(7.))
                .text_size(px(12.))
                .text_color(p.muted_foreground),
        )
    }

    fn foot(&self, p: &Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let foot = h_flex()
            .relative()
            .flex_none()
            .px(px(12.))
            .pb(px(10.))
            .gap(px(buttons::GAP))
            .items_center();
        let undo = self.comments.removed.as_ref().map(|_| {
            let undo = buttons::bare("undo-comments").low();
            #[cfg(all(test, feature = "test-support"))]
            let undo = undo.debug_selector(|| "undo comments".into());
            undo.label("Undo")
                .text_color(p.muted_foreground)
                .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx)))
        });
        // One thing after the other: what is being written isn't sent half.
        let waiting = self.comments.waiting();
        if waiting.is_empty() || self.comments.draft.is_some() {
            return undo.map(|undo| foot.justify_end().child(undo));
        }
        let (first, others) = self.readers(cx);
        let words = match &first {
            Some((_, name)) => format!("Send to {name}"),
            None => "Send".into(),
        };
        let first = first.map(|(id, _)| id);
        let send = buttons::main("send-comments").on_row();
        #[cfg(all(test, feature = "test-support"))]
        let send = send.debug_selector(|| "send comments".into());
        let others: Vec<_> = (others.into_iter())
            .filter(|(id, _)| Some(id) != first.as_ref())
            .collect();
        let view = cx.weak_entity();
        let pick = (!others.is_empty()).then(|| {
            buttons::glyph("send-comments-to")
                .accessibility_label("Send to another chat")
                .icon(IconName::ChevronDown)
                .small()
                .dropdown_menu(move |mut menu, _, _| {
                    for (id, name) in &others {
                        let (view, id) = (view.clone(), id.clone());
                        let item = PopupMenuItem::new(format!("Send to {name}"));
                        menu = menu.item(item.on_click(move |_, _, cx| {
                            let to = Some(id.clone());
                            _ = view.update(cx, |view, cx| view.send(to, cx));
                        }));
                    }
                    menu.scrollable(true)
                })
        });
        // What goes to the agent is what the person saw there.
        let id = RequestId(format!("comments {:x}", hash(&waiting)));
        let guard = crate::just_came::guard(&self.store, &id, cx);
        let store = self.store.clone();
        let foot = foot
            .child(guard)
            .child(
                buttons::bare("clear-comments")
                    .on_row()
                    .label("Clear")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove(waiting.clone(), cx);
                    })),
            )
            .children(undo)
            .child(div().flex_1())
            .child(
                send.label(words)
                    .on_click(cx.listener(move |this, event, _, cx| {
                        if !crate::just_came::ignores(&store, &id, event, cx) {
                            this.send(first.clone(), cx);
                        }
                    })),
            )
            .children(pick);
        Some(foot)
    }
}

fn counted(count: usize) -> String {
    match count {
        1 => "1 comment".into(),
        count => format!("{count} comments"),
    }
}

fn hash(ids: &[ArtifactCommentId]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    for id in ids {
        id.0.hash(&mut hasher);
    }
    hasher.finish()
}

fn number(ix: usize, is_sent: bool, p: &Palette) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .size(px(PIN))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .map(|d| match is_sent {
            true => (d.bg(p.background).border_1())
                .border_color(p.border)
                .text_color(p.muted_foreground),
            false => d.bg(p.foreground).text_color(p.background),
        })
        .child(format!("{}", ix + 1))
}
