// Changed for Aere Agents: new here.
//! Settings' own sidebar, as in today's app: search on top, then the pages in groups, each with its drawing on a tile of its group's colour. While
//! something is looked for, the settings that match stand in place of the pages.

use super::find::{self, Hit};
use super::look::{Found, grounds};
use super::{Section, SettingsView};
use crate::its_window::ItsWindow as _;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use crate::title_bar::MovesWindow as _;
use crate::{
    buttons::{self, Tip as _},
    ink,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement as _, IntoElement as _, KeyDownEvent, ParentElement as _,
    ScrollHandle, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, prelude::FluentBuilder as _, px, rgb, svg,
};
use std::time::Duration;

/// How wide it is.
pub(super) const WIDTH: f32 = 228.;
/// Beside what is in it.
const INSET: f32 = 12.;
/// Room for the window's three buttons.
const TOP: f32 = 44.;
/// How long the arrows stay on a page that begins something before it opens.
const RESTS: Duration = Duration::from_millis(250);

pub(super) struct Side {
    pub(super) search: Entity<InputState>,
    /// The pages and what was found, for the keys.
    tabs: Vec<FocusHandle>,
    hits: Vec<FocusHandle>,
    scroll: ScrollHandle,
    /// The arrows are on a page that opens once they rest.
    pub(super) rests: Option<Task<()>>,
    _typed: Subscription,
}

/// The pages of the sidebar, in its order.
fn tabs() -> Vec<Section> {
    let mut all = Section::all();
    all.retain(|section| section.parent().is_none());
    all
}

/// The drawing of a page on its tile.
pub(super) fn tile(section: Section, p: &Palette) -> AnyElement {
    let (light, night) = match section {
        Section::Agents | Section::Plugins | Section::Machines => (0x2C5C3B, 0x3C6A4C),
        section if section.parent().is_some() => (0x23439B, 0x36569E),
        _ => (0x35332E, 0x57544D),
    };
    let color: Hsla = rgb(if p.dark { night } else { light }).into();
    div()
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(color)
        .child(
            svg()
                .path(section.drawing())
                .size(px(15.))
                .text_color(gpui_kit::white()),
        )
        .into_any_element()
}

/// Its name, underlined in red on the one that is shown.
fn name(words: &'static str, is_on: bool, p: &Palette) -> Div {
    let name = div()
        .relative()
        .min_w_0()
        .mr(px(5.))
        .text_size(px(13.))
        .font_weight(match is_on {
            true => FontWeight::BOLD,
            false => FontWeight::SEMIBOLD,
        })
        .child(div().truncate().child(words))
        .when(is_on, |d| d.child(ink::underline(p)));
    h_flex().min_w_0().child(name)
}

/// What every row of it has.
fn row(
    id: SharedString,
    says: SharedString,
    focus: &FocusHandle,
    is_on: bool,
    p: &Palette,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .says_quietly(says)
        .picked(is_on)
        .track_focus(focus)
        .relative()
        .flex_none()
        .mb(px(1.))
        .px(px(8.))
        .gap(px(9.))
        .items_center()
        .rounded(px(aere_ink::Corners::Row.radius()))
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .cursor_pointer()
        .claims_press()
        .when(is_on, |d| {
            d.bg(p.elevated)
                .child(ink::outline(aere_ink::Corners::Row, p.foreground))
        })
        .when(!is_on, |d| {
            d.hover(|d| d.bg(p.hover))
                .focus_visible(|d| d.border_color(p.foreground))
        })
}

/// Where the arrows lead from the row `at` of `count`.
fn step(key: &str, at: usize, count: usize) -> Option<usize> {
    match key {
        "up" => at.checked_sub(1),
        "down" => Some(at + 1).filter(|to| *to < count),
        _ => None,
    }
}

impl Side {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let typed = cx.subscribe(&search, |this: &mut SettingsView, _, event, cx| {
            if matches!(event, InputEvent::Focus) {
                this.stops_recording(cx);
            }
            if matches!(event, InputEvent::Change) {
                this.found = None;
                this.side.scroll.set_offset(Default::default());
            }
            // (Its frame shows whether it has the keys.)
            cx.notify();
        });
        Self {
            search,
            tabs: tabs()
                .iter()
                .map(|_| cx.focus_handle().tab_stop(true))
                .collect(),
            hits: Vec::new(),
            scroll: ScrollHandle::new(),
            rests: None,
            _typed: typed,
        }
    }

    /// The row of a page has the keys.
    pub(super) fn is_on_a_page(&self, window: &Window) -> bool {
        self.tabs.iter().any(|row| row.is_focused(window))
    }
}

impl SettingsView {
    /// The page's row in the sidebar has the keys, not the search: nothing is typed by mistake.
    pub(crate) fn focuses_section(&self, window: &mut Window, cx: &mut App) {
        let shown = self.section.parent().unwrap_or(self.section);
        let at = tabs().iter().position(|section| *section == shown);
        let focus = at.and_then(|at| self.side.tabs.get(at));
        focus.unwrap_or(&self.focus).clone().focus(window, cx);
    }

    pub(super) fn focuses_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mobile_nav_open = true;
        self.side.search.update(cx, |it, cx| it.focus(window, cx));
        cx.notify();
    }

    pub(super) fn clears_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.found = None;
        self.side
            .search
            .update(cx, |it, cx| it.set_value("", window, cx));
        cx.notify();
    }

    /// The arrows came to this page. One that begins something waits until they stay: they may only be on their way past it.
    fn steps_to(
        &mut self,
        at: usize,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !section.begins_something() {
            return self.goes(section, window, cx);
        }
        self.side.rests = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RESTS).await;
            let rested = this.update_here(cx, |this, window, cx| {
                let has_keys = this.side.tabs[at].is_focused(window);
                if has_keys {
                    this.goes(section, window, cx);
                }
                has_keys
            });
            tracing::debug!(page = section.label(), ?rested, "the arrows rest");
        }));
    }

    fn hits(&self, cx: &App) -> Vec<Hit> {
        find::hits(&self.side.search.read(cx).value(), |key| key.is_shown(cx))
    }

    /// The setting's page, at the setting.
    pub(super) fn goes_to_setting(
        &mut self,
        hit: Hit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.goes(hit.section, window, cx);
        if hit.section == Section::Agents {
            self.shows_agent(hit.label, cx);
        }
        self.found = Some(Found::new(hit.section, hit.label));
    }

    /// One of its rows has the keys.
    #[cfg(test)]
    pub(crate) fn is_in_sidebar(&self, window: &Window) -> bool {
        let mut rows = self.side.tabs.iter().chain(&self.side.hits);
        rows.any(|row| row.is_focused(window))
    }

    pub(crate) fn goes_to_findable(
        &mut self,
        it: &find::Findable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (label, section) = (it.label, it.section);
        self.goes_to_setting(Hit { label, section }, window, cx);
    }

    fn search_field(&self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let search = &self.side.search;
        let is_typing = search.focus_handle(cx).is_focused(window);
        let is_empty = search.read(cx).value().is_empty();
        let clear = buttons::glyph("settings-search-clear")
            .debug_selector(|| "settings search clear".into())
            .icon(IconName::X)
            .xsmall()
            .tip("Clear")
            .on_click(cx.listener(|this, _, window, cx| {
                this.clears_search(window, cx);
                this.focuses_search(window, cx);
            }));
        h_flex()
            .debug_selector(|| "settings search".into())
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                cx.stop_propagation();
                if this.hits(cx).is_empty() {
                    this.focuses_section(window, cx);
                } else if let Some(first) = this.side.hits.first() {
                    first.clone().focus(window, cx);
                }
            }))
            // (Also while it has the keys already.)
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.stops_recording(cx)))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(first) = this.hits(cx).first() {
                    this.goes_to_setting(*first, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if !this.side.search.read(cx).value().is_empty() {
                    cx.stop_propagation();
                    this.clears_search(window, cx);
                }
            }))
            .flex_none()
            .h(px(30.))
            .mx(px(INSET))
            .pl(px(9.))
            .pr(px(5.))
            .items_center()
            .rounded(px(8.))
            .bg(p.elevated)
            .border_1()
            .border_color(if is_typing { p.foreground } else { p.border })
            .child(
                svg()
                    .path("settings/magnifier.svg")
                    .size(px(14.))
                    .flex_none()
                    .text_color(p.foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(search).appearance(false).small()),
            )
            .when(!is_empty, |d| d.child(clear))
            .into_any_element()
    }

    fn tab(&self, at: usize, section: Section, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_on = self.section.parent().unwrap_or(self.section) == section;
        let label = section.label();
        let begins_group = matches!(section, Section::General | Section::Agents | Section::More);
        let row = row(label.into(), label.into(), &self.side.tabs[at], is_on, p)
            .debug_selector(move || format!("settings section {label}"))
            .when(begins_group, |d| d.mt(px(10.)))
            .on_click(cx.listener(move |this, _, window, cx| {
                // (The page that is shown goes back to its beginning.)
                if let Some((page, _)) = this.plugins.as_ref().filter(|_| is_on) {
                    page.clone().update(cx, |page, cx| page.starts_over(cx));
                }
                this.goes(section, window, cx);
                this.side.tabs[at].clone().focus(window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let all = tabs();
                if let Some(to) = step(&event.keystroke.key, at, all.len()) {
                    cx.stop_propagation();
                    this.side.tabs[to].clone().focus(window, cx);
                    this.steps_to(to, all[to], window, cx);
                }
            }));
        if section == Section::About {
            return row
                .h(px(50.))
                .child(crate::brand::app_icon(px(36.)))
                .child(
                    v_flex().child(name(crate::brand::NAME, is_on, p)).child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.muted_foreground)
                            .child(format!("Version {}", crate::brand::VERSION)),
                    ),
                )
                .into_any_element();
        }
        row.h(px(32.))
            .child(tile(section, p))
            .child(name(label, is_on, p))
            .into_any_element()
    }

    fn hit(&self, at: usize, hit: Hit, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_on = (self.found.as_ref())
            .is_some_and(|it| it.label == hit.label && it.section == hit.section);
        let id = format!("{} {}", hit.section.label(), hit.label);
        let says = format!("{}, in {}", hit.label, hit.section.label());
        row(id.into(), says.into(), &self.side.hits[at], is_on, p)
            .debug_selector(move || format!("settings hit {}", hit.label))
            .py(px(5.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(name(hit.label, is_on, p))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.muted_foreground)
                            .child(hit.section.label()),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.goes_to_setting(hit, window, cx);
                if let Some(row) = this.side.hits.get(at) {
                    row.clone().focus(window, cx);
                }
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if let Some(to) = step(key, at, this.side.hits.len()) {
                    this.side.hits[to].clone().focus(window, cx);
                } else if key == "up" {
                    this.focuses_search(window, cx);
                } else {
                    return;
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    /// `is_whole`: it has the window to itself, as on a phone.
    pub(super) fn sidebar(
        &mut self,
        is_whole: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let hits = self.hits(cx);
        self.side
            .hits
            .resize_with(hits.len(), || cx.focus_handle().tab_stop(true));
        let is_searching = !self.side.search.read(cx).value().trim().is_empty();
        let rows: Vec<AnyElement> = match is_searching {
            true => (hits.into_iter().enumerate())
                .map(|(at, hit)| self.hit(at, hit, p, cx))
                .collect(),
            false => (tabs().into_iter().enumerate())
                .map(|(at, section)| self.tab(at, section, p, cx))
                .collect(),
        };
        let nothing = (is_searching && rows.is_empty()).then(|| {
            div()
                .debug_selector(|| "settings nothing found".into())
                .px(px(8.))
                .text_size(px(12.))
                .text_color(p.muted_foreground)
                .child(crate::reader::text("No setting matches that."))
        });
        let list = v_flex()
            .id("settings-sections")
            .track_scroll(&self.side.scroll)
            .flex_1()
            .min_h_0()
            .mt(px(12.))
            .px(px(INSET))
            .pb(px(INSET))
            .overflow_y_scroll()
            .children(rows)
            .children(nothing);
        // Over the main window it brings its own way out.
        let is_over = crate::host::IS_WEB;
        let sign_out = h_flex()
            .id("settings-sign-out")
            .m(px(INSET))
            .px(px(8.))
            .h(px(32.))
            .flex_none()
            .gap(px(9.))
            .items_center()
            .rounded(px(9.))
            .text_size(px(13.))
            .text_color(p.muted_foreground)
            .cursor_pointer()
            .claims_press()
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .says("Sign out of this browser")
            .child(Icon::new(IconName::LogOut).small())
            .child("Sign out of this browser")
            .on_click(|_, _, _| crate::host::sign_out());
        let back = h_flex()
            .id("settings-close")
            .ml(px(INSET))
            .px(px(8.))
            .h(px(28.))
            .gap(px(6.))
            .items_center()
            .rounded(px(7.))
            .text_size(px(13.))
            .text_color(p.muted_foreground)
            .cursor_pointer()
            .claims_press()
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .says("Back")
            .child(Icon::new(IconName::ArrowLeft).small())
            .child("Back")
            .on_click(cx.listener(|this, _, window, cx| this.closes(window, cx)));
        let top = h_flex().h(px(TOP)).flex_none().items_center();
        let top = match is_over {
            true => top.child(back).into_any_element(),
            false => top
                .id("settings-titlebar-nav")
                .on_click(crate::workspace::titlebar_double_click)
                .moves_window()
                .into_any_element(),
        };
        v_flex()
            .h_full()
            .flex_none()
            .bg(grounds(p).0)
            .when(is_whole, |d| d.w_full())
            .when(!is_whole, |d| {
                d.w(px(WIDTH)).border_r_1().border_color(p.border)
            })
            .child(top)
            .child(self.search_field(p, window, cx))
            .child(list)
            .when(is_over, |d| d.child(sign_out))
    }
}
