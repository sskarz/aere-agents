// Changed for Aere Agents: new here.
//! What was made in all projects, in the window's main area: each project's under its name, and those of chats outside projects last. One that
//! is opened there takes the whole page, as "Open Full Page" does from a chat.

use super::artifact::ArtifactView;
use super::artifacts::ArtifactsView;
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Subscription,
    Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::ArtifactId;

/// As wide as the list gets.
const COLUMN: f32 = 1080.;
const PADDING: f32 = 24.;

/// The person goes back to where they came from.
pub(crate) struct Leaves;

/// One that has the whole page.
struct Whole {
    id: ArtifactId,
    view: Entity<ArtifactView>,
    /// It was opened from a chat, so that is where the way back goes.
    is_from_chat: bool,
}

pub(crate) struct Library {
    list: Entity<ArtifactsView>,
    search: Entity<InputState>,
    whole: Option<Whole>,
    /// What had the keys may be gone: they come here, so that Esc leads back.
    focus: FocusHandle,
    takes_keys: bool,
    _subs: [Subscription; 2],
}

impl EventEmitter<Leaves> for Library {}

impl Library {
    pub fn new(store: &Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ArtifactsView::new(store.clone(), None, cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search artifacts"));
        let subs = [
            cx.observe(&list, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |this, search, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let words = search.read(cx).value();
                    this.look_for(&words, cx);
                }
            }),
        ];
        Self {
            list,
            search,
            whole: None,
            focus: cx.focus_handle(),
            takes_keys: true,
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
        is_from_chat: bool,
        cx: &mut Context<Self>,
    ) {
        self.whole = Some(Whole {
            id,
            view,
            is_from_chat,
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
            .h(px(38.))
            .px(px(13.))
            .flex()
            .items_center()
            .gap(px(3.))
            .rounded(px(11.))
            .bg(p.muted)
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
                        .text_size(px(14.5)),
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
            .bg(p.background);
        if let Some(whole) = &self.whole {
            return page.child(self.whole(whole, &p, cx));
        }
        let list = self.list.read(cx);
        let has_any = !list.all().is_empty();
        let finds_none = has_any && list.listed() == 0;
        let is_empty = !has_any && list.is_here();
        let summary = has_any.then(|| {
            div()
                .flex_none()
                .text_size(px(13.))
                .text_color(p.muted_foreground)
                .child(list.summary())
        });
        let filters = has_any.then(|| self.list.update(cx, |list, cx| list.filter_bar(&p, cx)));
        let quiet = |name: &'static str, words: String| {
            let line = div().px(px(PADDING)).pt(px(12.));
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
            .px(px(PADDING))
            .pt(px(10.))
            .pb(px(10.))
            .gap(px(10.))
            .child(
                h_flex()
                    .items_end()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        crate::ink::title(26.)
                            .id("artifacts-heading")
                            .heads("Artifacts", 1)
                            .child("Artifacts"),
                    )
                    .children(summary),
            )
            .when(has_any, |d| d.child(self.search_box(&p, cx)))
            .children(filters);
        let below = if is_empty {
            quiet("no artifacts", "Nothing was made yet.".into()).into_any_element()
        } else if finds_none {
            // (As long as a search may be.)
            let typed: String = self
                .search
                .read(cx)
                .value()
                .trim()
                .chars()
                .take(200)
                .collect();
            let words = super::thread_row::nothing_matches(&typed);
            quiet("no artifact matches", words).into_any_element()
        } else {
            let list = div()
                .flex_1()
                .min_h_0()
                .px(px(PADDING - super::artifacts::MARGIN));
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
