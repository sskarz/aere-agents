// Changed for Aere Agents: new here.
//! The rows of the window's left side, drawn from plain values: a chat, a
//! project, "New chat", what stands on another machine. Whoever puts one
//! there gives it its click and its menu.

use super::*;
use gpui_kit::{Div, Stateful};

/// A row's height, and what is left between two.
pub(super) const ROW: f32 = 32.;
pub(super) const GAP: f32 = 2.;
/// A heading with what is under it.
pub(super) const HEADING: f32 = 26.;
/// Where a row's words begin.
const WORDS: f32 = 34.;
/// The room for the picture before them, up to 22 wide and high.
const PICTURE: f32 = 22.;
const MARGIN: f32 = 6.;

/// `size` as the words are at the usual size of the app's font, larger or
/// smaller with it.
pub(super) fn words(size: f32) -> gpui_kit::Rems {
    gpui_kit::rems(size / 14.)
}

pub(super) struct SideRow {
    /// Its own among all rows of the window.
    pub id: SharedString,
    pub picture: AnyElement,
    pub title: SharedString,
    /// Stands where the title would: a field to rename it, a found message.
    pub instead: Option<AnyElement>,
    /// Beside the title, small ("5m").
    pub detail: Option<SharedString>,
    /// Under the pointer, if not the title with what is beside it.
    pub hint: Option<SharedString>,
    /// How much waits for the person, in red. 0: nothing is said.
    pub needs: usize,
    /// At its right end, for a button.
    pub button: Option<AnyElement>,
    pub is_open: bool,
    /// Not in use now: a machine that is away, what was put away.
    pub is_faded: bool,
    /// How far it is moved in.
    pub inset: f32,
}

impl SideRow {
    pub fn new(
        id: impl Into<SharedString>,
        picture: impl IntoElement,
        title: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            picture: picture.into_any_element(),
            title: title.into(),
            instead: None,
            detail: None,
            hint: None,
            needs: 0,
            button: None,
            is_open: false,
            is_faded: false,
            inset: 0.,
        }
    }
}

/// 99 at most are counted out.
fn count(needs: usize) -> SharedString {
    match needs {
        0..=99 => needs.to_string().into(),
        _ => "99+".into(),
    }
}

/// The same in words, for a screen reader.
pub(crate) fn needs_you(needs: usize) -> String {
    match needs {
        1 => "1 needs you".into(),
        _ => format!("{needs} need you"),
    }
}

/// How much waits for the person.
pub(super) fn badge(needs: usize, p: &Palette) -> Option<Div> {
    (needs > 0).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .h(px(18.))
            .min_w(px(18.))
            .px(px(5.))
            .rounded_full()
            .bg(p.red)
            .text_size(words(10.5))
            .font_weight(FontWeight::BOLD)
            .text_color(p.background)
            .child(count(needs))
    })
}

thread_local! {
    /// Where a row's menu was asked for last.
    static ASKED_AT: std::cell::Cell<Option<gpui_kit::Point<gpui_kit::Pixels>>> = const { std::cell::Cell::new(None) };
}

pub(super) fn side_row(row: SideRow, p: &Palette) -> Stateful<Div> {
    let SideRow {
        id,
        picture,
        title,
        instead,
        detail,
        hint,
        needs,
        button,
        is_open,
        is_faded,
        inset,
    } = row;
    let group = SharedString::from(format!("side-row-{id}"));
    let round = aere_ink::Corners::Row;
    // All of it, for one that is cut off.
    let hint = match &detail {
        _ if instead.is_some() => None,
        _ if hint.is_some() => hint,
        Some(detail) => Some(SharedString::from(format!("{title}\n{detail}"))),
        None => Some(title.clone()),
    };
    let has_button = button.is_some();
    // What stands beside the words is said after them.
    let said = [
        is_open.then(|| "selected".to_owned()),
        (needs > 0).then(|| needs_you(needs)),
    ];
    let said: Vec<String> = said.into_iter().flatten().collect();
    let name = match &detail {
        Some(detail) if !detail.is_empty() => SharedString::from(format!("{title}, {detail}")),
        _ => title.clone(),
    };
    h_flex()
        .id(ElementId::Name(id))
        .map(|d| match instead.is_some() && hint.is_none() {
            // (A field to rename it says what it is.)
            true => d.holds(name),
            false => d.says(name),
        })
        .when(!said.is_empty(), |d| d.aria_value(said.join(", ")))
        .relative()
        .group(group.clone())
        .flex_none()
        .items_center()
        .ml(px(inset))
        .min_h(px(ROW))
        .pl(px(MARGIN))
        .pr(px(8.))
        .rounded(px(round.radius()))
        .cursor_pointer()
        .text_size(words(13.))
        .text_color(if is_faded {
            p.muted_foreground
        } else {
            p.foreground
        })
        .font_weight(if is_open {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .map(|d| match is_open {
            true => d.bg(p.background).child(ink::outline(round, p.foreground)),
            // The same pen, pressed less.
            false => d.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .invisible()
                    .group_hover(group, |d| d.visible())
                    .child(ink::outline(round, p.muted_foreground.opacity(0.6))),
            ),
        })
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(PICTURE))
                .mr(px(WORDS - MARGIN - PICTURE))
                .when(is_faded, |d| d.opacity(0.55))
                .child(picture),
        )
        .child(div().flex_1().min_w_0().map(|d| match instead {
            Some(instead) => d.child(instead),
            None => d.truncate().child(title),
        }))
        .children(detail.filter(|d| !d.is_empty()).map(|detail| {
            div()
                .flex_none()
                .max_w(px(80.))
                .ml(px(6.))
                .truncate()
                .text_size(words(11.))
                .font_weight(FontWeight::NORMAL)
                .text_color(p.muted_foreground)
                .child(detail)
        }))
        .children(badge(needs, p).map(|badge| badge.ml(px(6.))))
        .children(button.map(|button| div().flex_none().ml(px(2.)).mr(px(-2.)).child(button)))
        .when(!has_button, |d| {
            // (A button has words of its own.)
            d.when_some(hint, |d, hint| {
                d.on_mouse_down(gpui_kit::MouseButton::Right, |e, _, _| {
                    ASKED_AT.set(Some(e.position));
                })
                .tooltip(move |window, cx| {
                    // It would stand over the menu that was asked for here.
                    if ASKED_AT.get() == Some(window.mouse_position()) {
                        return cx.new(|_| gpui_kit::EmptyView).into();
                    }
                    #[cfg(all(test, feature = "test-support"))]
                    crate::items::built::one(&"sidebar".to_owned().into(), "hint");
                    gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
                })
            })
        })
}

/// What stands over a part of the list.
pub(super) fn heading(text: &str, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(SharedString::from(format!("heading {text}")))
        .role(gpui_kit::Role::Group)
        .flex_none()
        .h(px(HEADING))
        .pl(px(4.))
        .items_center()
        .text_size(words(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(p.muted_foreground)
        .child(
            (div().id("words"))
                .heads(text.to_owned(), 2)
                .child(spaced(&text.to_uppercase())),
        )
}

/// Capitals set a little apart: GPUI has no letter spacing, so a hair space
/// goes between them.
pub(crate) fn spaced(text: &str) -> SharedString {
    let mut spaced = String::with_capacity(text.len() * 4);
    for (at, letter) in text.chars().enumerate() {
        if at > 0 {
            spaced.push('\u{200a}');
        }
        spaced.push(letter);
    }
    spaced.into()
}

/// The rows under a heading.
pub(super) fn rows() -> Div {
    v_flex().gap(px(GAP))
}

/// A quiet line in place of rows that aren't there.
pub(super) fn nothing(text: &'static str, p: &Palette) -> AnyElement {
    div()
        .id(text)
        .reads(text)
        .h(px(22.))
        .pl(px(4.))
        .text_size(words(11.5))
        .text_color(p.muted_foreground)
        .child(text)
        .into_any_element()
}

/// "Show 12 more", with its chevron up once they are there.
pub(super) fn more_row(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    is_open: bool,
    needs: usize,
    inset: f32,
    p: &Palette,
) -> Stateful<Div> {
    let chevron = if is_open {
        &aere_ink::CHEVRON_UP
    } else {
        &aere_ink::CHEVRON_DOWN
    };
    let picture = ink::mark(chevron, p.muted_foreground);
    side_row(
        SideRow {
            needs,
            inset,
            ..SideRow::new(id, picture, title)
        },
        p,
    )
    .text_color(p.muted_foreground)
}

/// How long ago: "now", "5m", "3h", then "Tue", "12 Dec" and, from a year on, "Dec 2025".
pub(super) fn ago(at_ms: i64, now_ms: i64) -> String {
    ago_in(&chrono::Local, at_ms, now_ms)
}

fn ago_in<Tz: chrono::TimeZone>(zone: &Tz, at_ms: i64, now_ms: i64) -> String
where
    Tz::Offset: std::fmt::Display,
{
    const DAY: i64 = 86_400;
    let seconds = now_ms.saturating_sub(at_ms) / 1000;
    let form = match seconds {
        ..60 => return "now".into(),
        60..3600 => return format!("{}m", seconds / 60),
        3600..DAY => return format!("{}h", seconds / 3600),
        _ if seconds < 6 * DAY => "%a",
        _ if seconds < 365 * DAY => "%-d %b",
        _ => "%b %Y",
    };
    chrono::DateTime::from_timestamp_millis(at_ms)
        .map(|at| at.with_timezone(zone).format(form).to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_long_ago_is_said_shortly() {
        // Thursday, 24 December 2026, noon in London.
        const NOW: i64 = 1_798_113_600_000;
        const MINUTE: i64 = 60_000;
        const DAY: i64 = 24 * 60 * MINUTE;
        for (before, said) in [
            (0, "now"),
            (-MINUTE, "now"),
            (MINUTE - 1, "now"),
            (MINUTE, "1m"),
            (59 * MINUTE, "59m"),
            (60 * MINUTE, "1h"),
            (DAY - 1, "23h"),
            (DAY, "Wed"),
            (6 * DAY - 1, "Fri"),
            (6 * DAY, "18 Dec"),
            (364 * DAY, "25 Dec"),
            (365 * DAY, "Dec 2025"),
            (NOW, "Jan 1970"),
        ] {
            assert_eq!(ago_in(&chrono::Utc, NOW - before, NOW), said, "{before}");
        }
        // The day is the one where the person is.
        let east = chrono::FixedOffset::east_opt(14 * 3600).unwrap();
        assert_eq!(ago_in(&east, NOW - DAY, NOW), "Thu");
        // A time no calendar has says nothing, and doesn't panic.
        assert_eq!(ago_in(&chrono::Utc, i64::MIN, NOW), "");
    }

    #[test]
    fn a_long_count_is_cut() {
        assert_eq!([1, 99, 100, 5000].map(count), ["1", "99", "99+", "99+"]);
    }
}
