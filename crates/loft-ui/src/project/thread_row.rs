// Changed for Aere Agents: new here.
//! What stands in the Threads tab's list, drawn: a thread's row with its mark, its words and what hangs under it, and the lines between the groups.
//! `threads.rs` has the list, `list.rs` what a row says.

use super::artifacts::kind_icon;
use super::list::{Group, Line, Pull, Row, ago};
use super::search::Query;
use super::threads::{ListEvent, Target, ThreadsView};
use crate::buttons;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::StoreEvent;
use crate::theme::Palette;
use crate::workspace::DraggedThread;
use crate::workspace::thread_safety;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, FontWeight, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, LineFragment, ObjectFit, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, StyledText,
    UnderlineStyle, Window, div, img, prelude::FluentBuilder as _, px, rgb,
};
use loft_protocol::{ArtifactId, PullRequestState};

/// The panel's own margin: where its words begin and end.
pub(super) const PADDING: f32 = 20.;
/// The box of a row stands in from the edges by this.
const INSET: f32 = 8.;
const TOP: f32 = 11.;
const BOTTOM: f32 = 13.;
const MARK: f32 = 18.;
/// Where a row's words begin.
const TEXT_X: f32 = 52.;
const TITLE_HEIGHT: f32 = 22.;
const STATUS_LINE: f32 = 20.;
const STATUS_SIZE: f32 = 14.;
const STATUS_LINES: usize = 2;
const LEAF_HEIGHT: f32 = 20.;
const LEAF_GAP: f32 = 9.;
const PICTURE: (f32, f32) = (128., 84.);
const PICTURE_GAP: f32 = 10.;
/// So many pictures hang under a thread.
const MOST_PICTURES: usize = 3;
/// Under a red row, before the next.
const RED_GAP: f32 = 4.;
pub(super) const HEADING_HEIGHT: f32 = 50.;
const MORE_HEIGHT: f32 = 40.;
const EMPTY_HEIGHT: f32 = 150.;
const NOTHING_HEIGHT: f32 = 96.;

/// The colours of the list that the palette hasn't.
pub(super) struct Colors {
    pub tint: Hsla,
    pub faint: Hsla,
    pub review: Hsla,
    pub unread: Hsla,
}

impl Colors {
    pub fn of(p: &Palette) -> Self {
        let pick = |light: u32, dark: u32| Hsla::from(rgb(if p.dark { dark } else { light }));
        Self {
            tint: pick(0xfbece8, 0x3a2422),
            faint: pick(0xbdb9af, 0x4d4b46),
            review: pick(0x2c7a45, 0x6cc488),
            unread: pick(0x23439b, 0x9db5ff),
        }
    }
}

fn pull_color(state: Option<PullRequestState>, p: &Palette) -> Hsla {
    let pick = |light: u32, dark: u32| Hsla::from(rgb(if p.dark { dark } else { light }));
    match state {
        Some(PullRequestState::Open) => pick(0x2d7a46, 0x6bc58a),
        Some(PullRequestState::Merged) => pick(0x7547c2, 0xb392f0),
        Some(PullRequestState::Closed) => p.red,
        Some(PullRequestState::Draft) | None => p.muted_foreground,
    }
}

/// How a row lies in the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shape {
    pub height: f32,
    status_lines: usize,
    /// Those of its artifacts that are pictured under it.
    pictures: Vec<ArtifactId>,
}

/// How wide a row's second line may be.
fn status_width(width: f32) -> f32 {
    let room = if width < 400. { 0. } else { 20. };
    (width - (TEXT_X - 2.) - PADDING - room).max(40.)
}

/// So many pictures fit beside each other, one at least.
fn pictures_across(width: f32) -> usize {
    let room = width - TEXT_X - PADDING;
    (((room + PICTURE_GAP) / (PICTURE.0 + PICTURE_GAP)).floor() as usize).max(1)
}

impl Shape {
    pub fn plain(height: f32) -> Self {
        Self {
            height,
            ..Self::default()
        }
    }

    pub fn of(row: &Row, shelf: f32, pictures: &[ArtifactId], width: f32, window: &Window) -> Self {
        match row {
            Row::Shelf => Self::plain(shelf),
            Row::Heading { .. } | Row::Matches(_) => Self::plain(HEADING_HEIGHT),
            Row::More { .. } => Self::plain(MORE_HEIGHT),
            Row::Empty => Self::plain(EMPTY_HEIGHT),
            Row::NoMatch(_) | Row::NoFiltered => Self::plain(NOTHING_HEIGHT),
            // (It has the height of the one that stood there: `ThreadsView::measure`.)
            Row::Gone => Self::default(),
            Row::Thread(line) => {
                let fit = pictures_across(width).min(MOST_PICTURES);
                let pictures = pictures.iter().take(fit).cloned().collect();
                Self::thread(line, pictures, status_lines(&line.status, width, window))
            }
        }
    }

    pub fn pictures(&self) -> &[ArtifactId] {
        &self.pictures
    }

    fn thread(line: &Line, pictures: Vec<ArtifactId>, status_lines: usize) -> Self {
        let mut height = TOP + TITLE_HEIGHT + 1. + status_lines as f32 * STATUS_LINE + BOTTOM;
        let leaves = line.pulls.len()
            + usize::from(line.branch.is_some())
            + usize::from(line.artifacts > pictures.len())
            + line.alerts.len();
        height += leaves as f32 * (LEAF_GAP + LEAF_HEIGHT);
        if !pictures.is_empty() {
            height += LEAF_GAP + PICTURE.1;
        }
        if line.group == Group::NeedsYou {
            height += RED_GAP;
        }
        Self {
            height,
            status_lines,
            pictures,
        }
    }
}

/// One line or two.
fn status_lines(text: &str, width: f32, window: &Window) -> usize {
    let width = px(status_width(width) - 4.);
    let font = window.text_style().font();
    let mut wrapper = window.text_system().line_wrapper(font, px(STATUS_SIZE));
    let fragments = [LineFragment::text(text)];
    let more = wrapper.wrap_line(&fragments, width, Default::default());
    1 + more.take(STATUS_LINES - 1).count()
}

/// `text` with what is looked for underlined in red.
pub(super) fn marked(text: &str, query: &Query, p: &Palette) -> StyledText {
    let style = HighlightStyle {
        underline: Some(UnderlineStyle {
            thickness: px(2.),
            color: Some(p.red),
            wavy: false,
        }),
        ..Default::default()
    };
    let marks = query.marks(text).into_iter().map(|at| (at, style));
    StyledText::new(text.to_owned()).with_highlights(marks)
}

pub(crate) fn heading_words(words: String, red: bool, p: &Palette) -> gpui_kit::Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(14.))
        .line_height(px(18.))
        .text_color(if red { p.red } else { p.muted_foreground })
        .when(red, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(words)
}

/// After a heading's words: whether what is under them is folded.
pub(crate) fn chevron(is_folded: bool, color: Hsla) -> AnyElement {
    let piece = match is_folded {
        true => &aere_ink::FOLDED,
        false => &aere_ink::UNFOLDED,
    };
    crate::ink::mark(piece, color)
}

/// A thin line, straight across or straight down.
fn stroke(x: f32, y: f32, width: f32, height: f32, color: Hsla) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(width))
        .h(px(height))
        .bg(color)
}

/// The line down from a row's mark, with a turn to each of what hangs under it.
fn branches(stops: &[f32], colors: &Colors) -> Vec<AnyElement> {
    const THICK: f32 = 1.4;
    const TURN: f32 = 7.;
    let Some((last, others)) = stops.split_last() else {
        return Vec::new();
    };
    let x = PADDING + MARK / 2. - THICK / 2.;
    let end = TEXT_X - 8.;
    let top = TOP + 2. + MARK + 6.;
    let faint = colors.faint;
    let mut lines = vec![
        stroke(x, top, THICK, last - TURN - top, faint).into_any_element(),
        div()
            .absolute()
            .left(px(x))
            .top(px(last - TURN))
            .child(crate::ink::mark(&aere_ink::TURN, faint))
            .into_any_element(),
        stroke(x + TURN, last - 0.7, end - x - TURN, THICK, faint).into_any_element(),
    ];
    lines.extend(
        others
            .iter()
            .map(|y| stroke(x, y - 0.7, end - x, THICK, faint).into_any_element()),
    );
    lines
}

/// How a thread stands.
fn mark(line: &Line, colors: &Colors, p: &Palette) -> AnyElement {
    use crate::ink::mark;
    let both = |under: AnyElement, check: Hsla| {
        div()
            .relative()
            .size(px(MARK))
            .child(under)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .child(mark(&aere_ink::CHECK, check)),
            )
            .into_any_element()
    };
    match line.group {
        Group::NeedsYou => crate::ink::needs_you(p),
        Group::Working => crate::workspace::sidebar::working(p),
        Group::Review => both(mark(&aere_ink::RING, colors.review), colors.review),
        Group::Idle => mark(&aere_ink::DOTS, p.muted_foreground),
        Group::Resolved => {
            let filled = div()
                .absolute()
                .top(px(1.))
                .left(px(1.))
                .size(px(MARK - 2.))
                .rounded_full()
                .bg(p.muted_foreground);
            both(filled.into_any_element(), p.background)
        }
    }
}

/// Put on the clipboard, and said.
pub(crate) fn copy(text: String, store: &gpui_kit::Entity<crate::store::AppStore>, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    store.update(cx, |_, cx| {
        cx.emit(StoreEvent::Notify {
            message: format!("Copied {text}"),
            error: false,
        });
    });
}

/// A name on one line, whatever it holds.
/// A name is as long as this where it stands by itself.
const NAME_CHARACTERS: usize = 200;

pub(crate) fn one_line(words: &str) -> String {
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    crate::command_text::words_on_a_line(&words, NAME_CHARACTERS)
}

const EMPTY: &str = "Threads the coordinator starts show up here.";

fn empty_words() -> gpui_kit::Div {
    let words = div();
    #[cfg(all(test, feature = "test-support"))]
    let words = words.debug_selector(|| EMPTY.into());
    words
}

/// A search that finds nothing.
pub(super) fn nothing_matches(query: &str) -> String {
    format!("Nothing matches “{query}”.")
}

/// What the pointer says after a moment over something. It would cover a menu that is open there.
pub(crate) fn tip(
    words: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui_kit::AnyView {
    let words = words.into();
    move |window, cx| {
        let keys = window.context_stack();
        if keys.iter().any(|context| context.contains("PopupMenu")) {
            return cx.new(|_| gpui_kit::EmptyView).into();
        }
        gpui_kit::component::tooltip::Tooltip::new(words.clone()).build(window, cx)
    }
}

/// A button of words, as this list has them where it is empty.
pub(super) fn words_button(
    id: &'static str,
    words: &'static str,
) -> gpui_kit::component::button::Button {
    let button = buttons::Fits::on_row(buttons::soft(id));
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(move || words.into());
    button.label(words)
}

impl ThreadsView {
    pub(super) fn row(
        &mut self,
        ix: usize,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &self.rows[ix] {
            Row::Gone => div().into_any_element(),
            Row::Shelf => self.shelf_row(p, window, cx),
            Row::Heading {
                group,
                count,
                is_folded,
            } => {
                let (group, red) = (*group, *group == Group::NeedsYou);
                let color = if red { p.red } else { p.muted_foreground };
                let heading = div().id(SharedString::from(format!("group-{}", group.name())));
                #[cfg(all(test, feature = "test-support"))]
                let heading = {
                    let words = format!("heading {} · {count}", group.name());
                    heading.debug_selector(move || words)
                };
                heading
                    .size_full()
                    .pt(px(21.))
                    .px(px(PADDING))
                    .flex()
                    .items_start()
                    .gap(px(4.))
                    .cursor_pointer()
                    .unfolds(format!("{}, {count}", group.name()), !*is_folded)
                    .child(heading_words(format!("{} · {count}", group.name()), red, p))
                    .child(div().pt(px(3.5)).child(chevron(*is_folded, color)))
                    .on_click(cx.listener(move |this, e, window, cx| {
                        this.takes_keys(e, window, cx);
                        this.fold(group, cx)
                    }))
                    .into_any_element()
            }
            Row::Matches(count) => {
                let matches = if *count == 1 { "match" } else { "matches" };
                let words = format!("Threads · {count} {matches}");
                let heading = div().id("matches").heads(words.clone(), 2);
                #[cfg(all(test, feature = "test-support"))]
                let heading = {
                    let words = format!("heading {words}");
                    heading.debug_selector(move || words)
                };
                heading
                    .size_full()
                    .pt(px(21.))
                    .px(px(PADDING))
                    .child(heading_words(words, false, p))
                    .into_any_element()
            }
            Row::More { group, hidden } => {
                let group = *group;
                let more = div().id(SharedString::from(format!("more-{}", group.name())));
                #[cfg(all(test, feature = "test-support"))]
                let more = {
                    let words = format!("more {} · {hidden}", group.name());
                    more.debug_selector(move || words)
                };
                let more = more
                    .h(px(32.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(9.))
                    .text_size(px(14.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .says(format!("Show {hidden} more {}", group.name()))
                    .child(div().font_weight(FontWeight::MEDIUM).child("Show more"))
                    .child(
                        div()
                            .text_color(p.muted_foreground)
                            .child(format!("· {hidden}")),
                    )
                    .on_click(cx.listener(move |this, e, window, cx| {
                        this.takes_keys(e, window, cx);
                        this.show_whole(group, cx)
                    }));
                div()
                    .size_full()
                    .pt(px(4.))
                    .flex()
                    .justify_center()
                    .items_start()
                    .child(more)
                    .into_any_element()
            }
            Row::Empty => div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(18.))
                .text_size(px(13.))
                .text_color(p.muted_foreground)
                .child(crate::ink::mark(&aere_ink::TRAIL, p.muted_foreground))
                .child(
                    empty_words()
                        .absolute()
                        .top(px(52.))
                        .left(px(24.))
                        .right(px(24.))
                        .text_center()
                        .child(EMPTY),
                )
                .child(div().absolute().top(px(96.)).child(
                    words_button("empty-new-thread", "New thread").on_click(
                        cx.listener(|this, _, window, cx| this.ask_for_a_thread(window, cx)),
                    ),
                ))
                .into_any_element(),
            Row::NoMatch(_) | Row::NoFiltered => {
                let words = match &self.rows[ix] {
                    Row::NoMatch(query) => nothing_matches(query),
                    _ => "No threads match this filter.".into(),
                };
                let is_search = matches!(self.rows[ix], Row::NoMatch(_));
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt(px(20.))
                    .px(px(14.))
                    .text_size(px(13.))
                    .child({
                        let line = div()
                            .max_w_full()
                            .truncate()
                            .h(px(18.))
                            .line_height(px(18.));
                        #[cfg(all(test, feature = "test-support"))]
                        let line = {
                            let words = words.clone();
                            line.debug_selector(move || words)
                        };
                        line.text_color(p.muted_foreground).child(words)
                    })
                    .child(div().absolute().top(px(48.)).child(
                        words_button("nothing-clear", "Clear").on_click(cx.listener(
                            move |this, _, window, cx| match is_search {
                                true => this.clear_search(window, cx),
                                false => this.set_filter(Default::default(), cx),
                            },
                        )),
                    ))
                    .into_any_element()
            }
            Row::Thread(line) => self.thread(line, &self.shapes[ix], p, window, cx),
        }
    }

    /// The box around what the keyboard is on.
    pub(super) fn focus_mark(
        &self,
        target: &Target,
        p: &Palette,
        window: &Window,
    ) -> Option<AnyElement> {
        let is_there = self.pointed.as_ref() == Some(target) && self.keys.is_focused(window);
        is_there.then(|| {
            let mark = div();
            #[cfg(all(test, feature = "test-support"))]
            let mark = {
                let on = target.name();
                mark.debug_selector(move || format!("focus on {on}"))
            };
            mark.absolute()
                .top(px(1.5))
                .bottom(px(1.5))
                .left(px(1.5))
                .right(px(1.5))
                .child(crate::ink::outline(aere_ink::Corners::Row, p.red))
                .into_any_element()
        })
    }

    fn thread(
        &self,
        line: &Line,
        shape: &Shape,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(all(test, feature = "test-support"))]
        crate::items::built::one(&line.id, "line");
        let id = line.id.clone();
        let colors = Colors::of(p);
        let asks = line.group == Group::NeedsYou;
        let title = div()
            .flex_initial()
            .min_w_0()
            .truncate()
            .text_size(px(15.))
            .line_height(px(20.))
            .font_weight(match line.group {
                Group::Resolved => FontWeight::MEDIUM,
                _ => FontWeight::SEMIBOLD,
            })
            .child(marked(
                &line.shown_title(&self.look.query),
                &self.look.query,
                p,
            ));
        let end = div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(20.))
            .when(line.unread, |d| {
                let dot = div();
                #[cfg(all(test, feature = "test-support"))]
                let dot = {
                    let title = line.title.clone();
                    dot.debug_selector(move || format!("new {title}"))
                };
                d.child(dot.size(px(8.)).mr(px(7.)).rounded_full().bg(colors.unread))
            })
            .child(crate::brand::agent_logo(&line.harness, px(14.), p))
            .child(
                div()
                    .ml(px(5.))
                    .text_size(px(13.))
                    .line_height(px(17.))
                    .text_color(p.muted_foreground)
                    .child(ago(line.since_ms, chrono::Local::now())),
            );
        let status = div();
        #[cfg(all(test, feature = "test-support"))]
        let status = {
            let words = line.status.clone();
            status.debug_selector(move || format!("status {words}"))
        };
        let status_height = shape.status_lines as f32 * STATUS_LINE;
        let status = status
            .absolute()
            .left(px(TEXT_X))
            .top(px(TOP + TITLE_HEIGHT + 1.))
            .w(px(status_width(self.width.get()) - 2.))
            .h(px(status_height))
            .overflow_hidden()
            .text_size(px(STATUS_SIZE))
            .line_height(px(STATUS_LINE))
            .line_clamp(shape.status_lines.max(1))
            .text_ellipsis()
            .text_color(if asks { p.red } else { p.muted_foreground })
            .child(marked(&line.status, &self.look.query, p));

        // What hangs under it.
        let mut y = TOP + TITLE_HEIGHT + 1. + status_height;
        let mut stops = Vec::new();
        let mut hanging = Vec::new();
        for leaf in self.leaves(line, shape, p, cx) {
            y += LEAF_GAP;
            stops.push(y + LEAF_HEIGHT / 2.);
            hanging.push(
                div()
                    .absolute()
                    .left(px(TEXT_X))
                    .right(px(PADDING))
                    .top(px(y))
                    .h(px(LEAF_HEIGHT))
                    .flex()
                    .child(leaf)
                    .into_any_element(),
            );
            y += LEAF_HEIGHT;
        }
        if !shape.pictures.is_empty() {
            stops.push(y + LEAF_GAP + PICTURE.1 / 2.);
            let pictures = shape.pictures.iter();
            hanging.push(
                div()
                    .absolute()
                    .left(px(TEXT_X))
                    .top(px(y + LEAF_GAP))
                    .flex()
                    .gap(px(PICTURE_GAP))
                    .children(pictures.filter_map(|id| self.small_picture(id, p, cx)))
                    .into_any_element(),
            );
        }

        let row = div().id(SharedString::from(format!("project-thread-{id}")));
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let title = line.title.clone();
            row.debug_selector(move || format!("project thread {title}"))
        };
        let under = div()
            .absolute()
            .top_0()
            .left(px(INSET))
            .right(px(INSET))
            .bottom(px(if asks { RED_GAP } else { 0. }))
            .rounded(px(12.))
            .when(asks, |d| d.bg(colors.tint))
            .when(!asks, |d| {
                d.group_hover("project-thread", |d| d.bg(p.hover))
            });
        let alerts: String = line
            .alerts
            .iter()
            .map(|alert| format!("\n{}", alert.words()))
            .collect();
        let words = match line.status.is_empty() {
            true => format!("{}{alerts}", line.title),
            false => format!("{}\n{}{alerts}", line.title, line.status),
        };
        let said = words.replace('\n', ", ");
        let line_around = self.focus_mark(&Target::Thread(id.clone()), p, window);
        let has_keys = line_around.is_some();
        let row = row
            .group("project-thread")
            .relative()
            .size_full()
            .cursor_pointer()
            .child(under)
            .children(branches(&stops, &colors))
            .child(
                div()
                    .absolute()
                    .left(px(PADDING))
                    .top(px(TOP + 2.))
                    .size(px(MARK))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark(line, &colors, p)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(TEXT_X))
                    .right(px(PADDING))
                    .top(px(TOP + 1.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(title)
                    .child(end),
            )
            .child(status)
            .children(hanging)
            .children(line_around)
            .says_quietly(said.clone())
            .has_mark(has_keys, said)
            .tooltip(tip(words))
            .on_drag(
                DraggedThread {
                    id: id.clone(),
                    title: line.title.clone(),
                },
                |d, _, _, cx| cx.new(|_| d.clone()),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |this, e: &gpui_kit::ClickEvent, _, cx| {
                    let beside = e.modifiers().secondary(cx);
                    this.open(id.clone(), beside, cx);
                }
            }));
        let store = self.store.read(cx);
        let Some(thread) = store.workspace.thread(&id) else {
            return row.into_any_element();
        };
        let view = cx.weak_entity();
        let rename = move |id, _: &mut Window, cx: &mut App| {
            _ = view.update(cx, |_, cx| cx.emit(ListEvent::Rename(id)));
        };
        row.context_menu(super::thread_panel::menu(
            thread,
            &self.store,
            false,
            rename,
        ))
        .into_any_element()
    }

    /// Its warnings, pull requests, its branch, and how much it made.
    fn leaves(
        &self,
        line: &Line,
        shape: &Shape,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut leaves = Vec::new();
        for (at, alert) in line.alerts.iter().enumerate() {
            leaves.push(self.alert(line, at, alert, p, cx));
        }
        for pull in &line.pulls {
            leaves.push(self.pull(pull, p));
        }
        if let Some(branch) = line.branch.clone() {
            let mark = crate::ink::mark(&aere_ink::BRANCH, p.muted_foreground);
            let store = self.store.clone();
            let words = div().min_w_0().truncate().child(branch.clone());
            leaves.push(
                leaf("branch", mark, words.into_any_element(), &branch, p)
                    .tooltip(tip(format!("Copy {branch}")))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        copy(branch.clone(), &store, cx);
                    })
                    .into_any_element(),
            );
        }
        if line.artifacts > shape.pictures.len() {
            let words = match line.artifacts {
                1 => "1 artifact".to_owned(),
                count => format!("{count} artifacts"),
            };
            let mark = Icon::new(IconName::FileText)
                .size(px(14.))
                .text_color(p.muted_foreground);
            let (id, number) = (line.id.clone(), line.number.clone());
            let name = number.unwrap_or_else(|| line.title.clone());
            let says = match line.artifacts {
                1 => "Show its artifact".to_owned(),
                _ => format!("Show its {words}"),
            };
            leaves.push(
                leaf(
                    "artifacts",
                    mark.into_any_element(),
                    words.clone().into_any_element(),
                    &words,
                    p,
                )
                .tooltip(tip(says))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.show_made_by(id.clone(), name.clone(), window, cx);
                }))
                .into_any_element(),
            );
        }
        leaves
    }

    /// One warning or merge line under a row. A conflict asks the thread to fix it when pressed.
    fn alert(
        &self,
        line: &Line,
        at: usize,
        alert: &thread_safety::Alert,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let words = alert.words();
        let is_conflict = alert.is_conflict();
        let is_clean_merge = alert.is_clean_merge();
        let color = if is_conflict {
            p.red
        } else if is_clean_merge {
            p.accent
        } else {
            p.warning
        };
        let icon = if is_clean_merge {
            IconName::Check
        } else {
            IconName::TriangleAlert
        };
        let mark = Icon::new(icon).size(px(14.)).text_color(color);
        let id = SharedString::from(format!("alert-{}-{at}", line.id.0));
        let text = div()
            .min_w_0()
            .truncate()
            .text_color(if is_conflict {
                p.foreground
            } else {
                p.muted_foreground
            })
            .child(words.clone())
            .into_any_element();
        if let thread_safety::Alert::Conflicts {
            label,
            branch,
            base,
            files,
        } = alert
            && !branch.is_empty()
        {
            let (store, thread_id) = (self.store.clone(), line.id.clone());
            let (branch, base, files, label) =
                (branch.clone(), base.clone(), files.clone(), label.clone());
            let says = format!("{words}. Ask {label} to Fix Conflicts");
            let tip_words = says.clone();
            let item = leaf(id, mark.into_any_element(), text, &says, p)
                .text_color(p.foreground)
                .tooltip(tip(tip_words))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    let text = thread_safety::fix_request(&branch, &base, &files);
                    let thread_id = thread_id.clone();
                    store.update(cx, |store, cx| {
                        thread_safety::ask_to_fix(store, &thread_id, text.clone(), cx)
                    });
                }));
            #[cfg(all(test, feature = "test-support"))]
            let item = item.debug_selector(|| "ask fix conflicts".into());
            return item.into_any_element();
        }
        alert_line(id, mark.into_any_element(), text, &words, p).into_any_element()
    }

    fn pull(&self, pull: &Pull, p: &Palette) -> AnyElement {
        let name = format!("#{}", pull.number);
        let words = div()
            .flex()
            .min_w_0()
            .child(div().font_weight(FontWeight::MEDIUM).child(name.clone()))
            .children(pull.state.map(|state| {
                div()
                    .ml(px(8.))
                    .text_color(p.muted_foreground)
                    .child(crate::pull_request::state_label(state))
            }));
        let color = pull_color(pull.state, p);
        let mark = crate::ink::mark(&aere_ink::PULL, color);
        let store = self.store.clone();
        let url = pull.url.clone();
        let says = match &url {
            Some(url) => format!("Open {url}"),
            None => format!("Copy {name}"),
        };
        let id = SharedString::from(format!("pull-{}", pull.number));
        leaf(id, mark, words.into_any_element(), &name, p)
            .tooltip(tip(says))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                match &url {
                    Some(url) => crate::file_links::open_outside(url, cx),
                    None => copy(name.clone(), &store, cx),
                }
            })
            .into_any_element()
    }

    /// An artifact's picture under the thread that made it.
    fn small_picture(
        &self,
        id: &ArtifactId,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let made = self.made.read(cx);
        let artifact = made.all().iter().find(|a| a.id == *id)?;
        let title = super::artifacts::title(artifact);
        let picture = made.picture(id);
        let kind = artifact.kind;
        let tile = div().id(SharedString::from(format!("small-{id}")));
        #[cfg(all(test, feature = "test-support"))]
        let tile = {
            let title = title.clone();
            tile.debug_selector(move || format!("small {title}"))
        };
        let store = self.store.clone();
        let artifact_id = id.clone();
        let items = super::made::menu(id, None, title.clone(), &store);
        Some(
            tile.w(px(PICTURE.0))
                .h(px(PICTURE.1))
                .flex_none()
                .rounded(px(11.))
                .border_1()
                .border_color(p.border)
                .hover(|d| d.border_color(p.muted_foreground))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .bg(p.muted)
                .text_color(p.muted_foreground)
                .map(|d| match picture {
                    Some(picture) => d.child(img(picture).size_full().object_fit(ObjectFit::Cover)),
                    None => d.child(Icon::new(kind_icon(kind)).size(px(20.))),
                })
                .says(format!("Open {title}"))
                .tooltip(tip(format!("Open {title}")))
                .claims_press()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let artifact_id = artifact_id.clone();
                    store.update(cx, |_, cx| {
                        cx.emit(StoreEvent::OpenArtifact { artifact_id })
                    });
                })
                // (Not the thread's: the innermost one opens.)
                .context_menu(items)
                .into_any_element(),
        )
    }
}

/// A quiet line under a row that takes no press.
fn alert_line(
    id: impl Into<gpui_kit::ElementId>,
    mark: AnyElement,
    words: AnyElement,
    name: &str,
    _p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let line = div().id(id).says(name.to_owned());
    #[cfg(all(test, feature = "test-support"))]
    let line = {
        let name = name.to_owned();
        line.debug_selector(move || format!("alert {name}"))
    };
    line.flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(14.))
        .line_height(px(18.))
        .child(div().flex_none().child(mark))
        .child(div().min_w_0().flex().overflow_hidden().child(words))
}

/// A line under a row: its mark, and words that are underlined under the pointer.
pub(crate) fn leaf(
    id: impl Into<gpui_kit::ElementId>,
    mark: AnyElement,
    words: AnyElement,
    name: &str,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let leaf = div().id(id).says(name.to_owned());
    #[cfg(all(test, feature = "test-support"))]
    let leaf = {
        let name = name.to_owned();
        leaf.debug_selector(move || format!("leaf {name}"))
    };
    #[cfg(not(all(test, feature = "test-support")))]
    let _ = name;
    leaf.flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(14.))
        .line_height(px(18.))
        .text_color(p.foreground)
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(div().flex_none().child(mark))
        .child(div().min_w_0().flex().overflow_hidden().child(words))
        .claims_press()
}

/// How long until one of the times shown reads otherwise.
pub(super) fn time_stands_for(
    changed: impl Iterator<Item = i64>,
    now_ms: i64,
) -> Option<std::time::Duration> {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let next = changed.filter_map(|at| {
        let age = now_ms.saturating_sub(at);
        match age {
            // (A clock elsewhere may be ahead.)
            ..0 => Some(MINUTE),
            0..HOUR => Some(MINUTE - age % MINUTE),
            HOUR..DAY => Some(HOUR - age % HOUR),
            // A weekday or a date stays until the next one: once an hour is enough to see it.
            _ if age < 7 * DAY => Some(HOUR),
            _ => None,
        }
    });
    next.min()
        .map(|ms| std::time::Duration::from_millis(ms.max(1_000) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::ThreadId;
    use std::time::Duration;

    fn line(more: impl FnOnce(&mut Line)) -> Line {
        let mut line = Line {
            id: ThreadId("a".into()),
            number: None,
            title: "a".into(),
            harness: "fake".into(),
            group: Group::Idle,
            status: "Draft".into(),
            unread: false,
            changed_at_ms: 0,
            since_ms: 0,
            pulls: Vec::new(),
            branch: None,
            artifacts: 0,
            alerts: Vec::new(),
        };
        more(&mut line);
        line
    }

    #[test]
    fn a_row_is_as_high_as_what_it_says() {
        let height = |line: &Line, pictures: usize, lines| {
            let pictures = vec![ArtifactId("a".into()); pictures];
            Shape::thread(line, pictures, lines).height
        };
        assert_eq!(height(&line(|_| {}), 0, 1), 67.);
        assert_eq!(height(&line(|_| {}), 0, 2), 87.);
        // The room under a red one is its own.
        assert_eq!(height(&line(|l| l.group = Group::NeedsYou), 0, 1), 71.);
        assert_eq!(height(&line(|l| l.branch = Some("b".into())), 0, 1), 96.);
        // Two of two are pictured: nothing has to be counted.
        assert_eq!(height(&line(|l| l.artifacts = 2), 2, 1), 67. + 93.);
        assert_eq!(height(&line(|l| l.artifacts = 3), 2, 1), 67. + 93. + 29.);
    }

    #[test]
    fn a_narrow_panel_has_one_picture_at_least() {
        assert_eq!(pictures_across(100.), 1);
        assert_eq!(pictures_across(320.), 1);
        assert_eq!(pictures_across(420.), 2);
        assert_eq!(pictures_across(488.), 3);
    }

    #[test]
    fn times_are_written_again_when_they_read_otherwise() {
        let stands = |ages: &[i64]| {
            let now = 1_000_000_000_000;
            time_stands_for(ages.iter().map(|age| now - age * 1_000), now)
        };
        assert_eq!(stands(&[]), None);
        assert_eq!(stands(&[30]), Some(Duration::from_secs(30)));
        assert_eq!(stands(&[3_600 * 2 + 60]), Some(Duration::from_secs(3_540)));
        assert_eq!(stands(&[3_600 * 2 + 60, 119]), Some(Duration::from_secs(1)));
        // A weekday becomes a date.
        assert_eq!(stands(&[2 * 86_400]), Some(Duration::from_secs(3_600)));
        // Nothing runs for what is old.
        assert_eq!(stands(&[86_400 * 40]), None);
        assert_eq!(stands(&[-500]), Some(Duration::from_secs(60)));
    }
}
