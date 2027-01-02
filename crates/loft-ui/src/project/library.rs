// Changed for Aere Agents: new here.
//! What was made in all projects, in the window's main area: each project's under its name, and those of chats outside projects last. One that
//! is opened there takes the whole page, as "Open Full Page" does from a chat.

use super::artifact::ArtifactView;
use super::artifacts::{ArtifactsView, title};
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::ArtifactId;

/// As wide as the list gets.
const COLUMN: f32 = 1080.;
const PADDING: f32 = 30.;
/// Below this the search field and filters stack instead of sharing one row.
const STACKED_WIDTH: f32 = 900.;

/// The person goes back to where they came from.
pub(crate) struct Leaves;

/// One that has the whole page.
struct Whole {
    id: ArtifactId,
    view: Entity<ArtifactView>,
    /// It was opened from a chat, so that is where the way back goes.
    is_from_chat: bool,
    _hears: Subscription,
}

pub(crate) struct Library {
    store: Entity<AppStore>,
    list: Entity<ArtifactsView>,
    search: Entity<InputState>,
    whole: Option<Whole>,
    /// What had the keys may be gone: they come here, so that Esc leads back.
    focus: FocusHandle,
    takes_keys: bool,
    /// The one of the list that the arrows are on: its line, and where in that.
    at: Option<(usize, usize)>,
    _subs: [Subscription; 2],
}

impl EventEmitter<Leaves> for Library {}

impl Library {
    pub fn new(store: &Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ArtifactsView::new(store.clone(), None, cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search artifacts"));
        let subs = [
            cx.observe(&list, |this, _, cx| {
                this.follow_pointed(cx);
                cx.notify();
            }),
            cx.subscribe(&search, |this, search, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let words = search.read(cx).value();
                    this.look_for(&words, cx);
                }
            }),
        ];
        Self {
            store: store.clone(),
            list,
            search,
            whole: None,
            focus: cx.focus_handle(),
            takes_keys: true,
            at: None,
            _subs: subs,
        }
    }

    fn look_for(&mut self, words: &str, cx: &mut Context<Self>) {
        let query = super::search::Query::new(words);
        self.list.update(cx, |list, cx| list.look_for(&query, cx));
        cx.notify();
    }

    /// The one that has the whole page.
    pub fn shown(&self) -> Option<(&ArtifactId, &Entity<ArtifactView>)> {
        self.whole.as_ref().map(|whole| (&whole.id, &whole.view))
    }

    pub fn open(
        &mut self,
        id: ArtifactId,
        view: Entity<ArtifactView>,
        (is_from_chat, hears): (bool, Subscription),
        cx: &mut Context<Self>,
    ) {
        self.whole = Some(Whole {
            id,
            view,
            is_from_chat,
            _hears: hears,
        });
        self.takes_keys = true;
        cx.notify();
    }

    /// The list again. What had the page, if anything did.
    pub fn show_list(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(ArtifactId, Entity<ArtifactView>)> {
        self.takes_keys = true;
        cx.notify();
        self.whole.take().map(|whole| (whole.id, whole.view))
    }

    pub fn comes_from_chat(&self) -> bool {
        self.whole.as_ref().is_some_and(|whole| whole.is_from_chat)
    }

    /// Whether there is a step back that stays on this page.
    pub fn has_list_behind(&self) -> bool {
        self.whole.as_ref().is_some_and(|whole| !whole.is_from_chat)
    }

    /// The page is in the window, or another one is.
    pub fn is_seen(&mut self, is_seen: bool, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| list.is_seen(is_seen, cx));
    }

    /// The arrows go to the one there, or to the nearest: a line may be a project's name, or shorter.
    fn point_at(&mut self, line: usize, column: usize, step: isize, cx: &mut Context<Self>) {
        let lines = self.list.read(cx).lines();
        let mut to = line;
        while lines.get(to).is_some_and(Vec::is_empty) {
            match to.checked_add_signed(step) {
                Some(next) => to = next,
                None => return,
            }
        }
        let Some(ids) = lines.get(to) else {
            return;
        };
        let column = column.min(ids.len() - 1);
        self.at = Some((to, column));
        let (id, keys) = (ids[column].clone(), self.focus.clone());
        self.list.update(cx, |list, cx| {
            list.reveal(to);
            list.point(Some(id), &keys, cx);
        });
        cx.notify();
    }

    /// Up, down, left and right go through the list, Return opens one, ⌫ deletes it.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let is_plain = !event.keystroke.modifiers.modified();
        if self.whole.is_some() || !is_plain {
            return;
        }
        if !self.focus.is_focused(window) {
            let search = self.search.read(cx).focus_handle(cx);
            if key == "down" && search.is_focused(window) {
                cx.stop_propagation();
                window.focus(&self.focus, cx);
                self.point_at(0, 0, 1, cx);
            }
            return;
        }
        let Some((line, column)) = self.at else {
            if key == "down" {
                cx.stop_propagation();
                self.point_at(0, 0, 1, cx);
            }
            return;
        };
        let lines = self.list.read(cx).lines();
        let pointed = lines.get(line).and_then(|ids| ids.get(column)).cloned();
        match key {
            "up" if lines.iter().take(line).all(Vec::is_empty) => {
                (self.search).update(cx, |search, cx| search.focus(window, cx));
            }
            "up" => self.point_at(line - 1, column, -1, cx),
            "down" => self.point_at(line + 1, column, 1, cx),
            "left" => self.point_at(line, column.saturating_sub(1), 1, cx),
            "right" => self.point_at(line, column + 1, 1, cx),
            // (Held down, they do it once.)
            "enter" if !event.is_held => {
                if let Some(artifact_id) = pointed {
                    let store = self.store.clone();
                    store.update(cx, |_, cx| {
                        cx.emit(StoreEvent::OpenArtifact { artifact_id });
                    });
                }
            }
            "backspace" | "delete" if !event.is_held => {
                let all = self.list.read(cx).all().iter();
                let of = all.into_iter().find(|of| Some(&of.id) == pointed.as_ref());
                if let Some((id, title)) = of.map(|of| (of.id.clone(), title(of))) {
                    super::made::delete(&self.store, id, title, cx);
                }
            }
            "enter" | "backspace" | "delete" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Another list: what stands where the arrows were may be another one now.
    fn follow_pointed(&mut self, cx: &mut Context<Self>) {
        let Some((line, column)) = self.at else {
            return;
        };
        let list = self.list.read(cx);
        let lines = list.lines();
        let place = list.pointed().and_then(|id| {
            lines.iter().enumerate().find_map(|(line, ids)| {
                let column = ids.iter().position(|of| of == id)?;
                Some((line, column))
            })
        });
        if place.is_some() {
            self.at = place;
        } else if lines.iter().all(Vec::is_empty) {
            self.at = None;
        } else {
            let last = lines.len() - 1;
            self.point_at(line.min(last), column, if line > last { -1 } else { 1 }, cx);
        }
    }

    fn whole(&self, whole: &Whole, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let words = if whole.is_from_chat {
            "Back"
        } else {
            "Artifacts"
        };
        let back = buttons::bare("back-to-artifacts");
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "back to artifacts".into());
        let back = back
            .low()
            .icon(IconName::ArrowLeft)
            .label(words)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Leaves)));
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .px(px(8.))
                    .py(px(4.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(back),
            )
            .child(div().flex_1().min_h_0().child(whole.view.clone()))
            .into_any_element()
    }

    fn search_box(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let place = div().id("artifacts-search");
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "search artifacts".into());
        place
            .w_full()
            .h(px(36.))
            .px(px(11.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(8.))
            .border(px(1.4))
            .border_color(p.foreground.opacity(0.35))
            .bg(p.background)
            .overflow_hidden()
            .child(
                Icon::new(IconName::Search)
                    .size(px(16.))
                    .flex_none()
                    .text_color(p.muted_foreground),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search)
                        .appearance(false)
                        .cleanable(true)
                        .text_size(px(13.5)),
                ),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.search.read(cx).value().is_empty() {
                    return;
                }
                cx.stop_propagation();
                this.search
                    .update(cx, |search, cx| search.set_value("", window, cx));
                this.look_for("", cx);
            }))
            .into_any_element()
    }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        if std::mem::take(&mut self.takes_keys) {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let page = v_flex()
            .size_full()
            .key_context(super::KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key));
        if let Some(whole) = &self.whole {
            return page.child(self.whole(whole, &p, cx));
        }
        let is_narrow = crate::theme::is_narrow(window);
        let is_stacked = is_narrow || f32::from(window.viewport_size().width) < STACKED_WIDTH;
        let pad = if is_narrow {
            super::artifacts::MARGIN
        } else {
            PADDING
        };
        let list = self.list.read(cx);
        let has_any = !list.all().is_empty();
        let is_empty = !has_any && list.is_here();
        let summary_words = list.summary();
        let summary = has_any.then(|| {
            div()
                .flex_none()
                .font_family(p.mono.clone())
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted_foreground)
                .child(summary_words)
        });
        let controls = has_any.then(|| {
            let search = self.search_box(&p, cx);
            let filters = self.list.update(cx, |list, cx| list.filter_bar(&p, cx));
            match is_stacked {
                true => v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(search)
                    .child(filters)
                    .into_any_element(),
                false => h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(div().w(px(240.)).flex_none().child(search))
                    .child(div().flex_1().min_w_0().child(filters))
                    .into_any_element(),
            }
        });
        let none = self.list.update(cx, |list, cx| list.finds_none(&p, cx));
        let quiet = |name: &'static str, words: String| {
            let line = div().px(px(pad)).pt(px(12.));
            #[cfg(all(test, feature = "test-support"))]
            let line = line.debug_selector(move || name.into());
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = name;
            line.text_sm()
                .text_color(p.muted_foreground)
                .child(crate::reader::line(name, words))
        };
        let top = v_flex()
            .flex_none()
            .px(px(pad))
            .pt(px(if is_narrow { 12. } else { 20. }))
            .pb(px(12.))
            .gap(px(12.))
            .child(
                h_flex()
                    .items_baseline()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        crate::ink::title(if is_narrow { 26. } else { 28. })
                            .id("artifacts-heading")
                            .heads("Artifacts", 1)
                            .text_color(p.foreground)
                            .child("Artifacts"),
                    )
                    .children(summary),
            )
            .children(controls);
        let below = if is_empty {
            quiet("no artifacts", "Nothing was made yet.".into()).into_any_element()
        } else if let Some(none) = none {
            let place = div().px(px(pad)).pt(px(12.));
            place.child(none).into_any_element()
        } else {
            // (The grid has its own inner margin; this keeps its edge on the header's and controls'.)
            let inset = (pad - super::artifacts::MARGIN).max(0.);
            let list = div().flex_1().min_h_0().px(px(inset));
            list.child(self.list.clone()).into_any_element()
        };
        page.items_center().child(
            v_flex()
                .size_full()
                .max_w(px(COLUMN))
                .child(top)
                .child(below),
        )
    }
}
