// Changed for Aere Agents: new here.
//! What a page of Settings is made of: headings over boxes, and in a box one row for each setting, with a line between two. As in today's app.

use super::{SettingsView, selectable};
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, canvas, div, point,
    prelude::FluentBuilder as _, px,
};
use std::cell::Cell;
use std::rc::Rc;

/// Between two parts of a page.
pub(super) const GAP: f32 = 18.;
/// Beside what is in a box.
const INSET: f32 = 13.;

/// The page under construction. What comes after a heading belongs to it.
pub(super) struct Boxes {
    p: Palette,
    light: Option<Light>,
    parts: Vec<Part>,
}

#[derive(Default)]
struct Part {
    title: SharedString,
    note: SharedString,
    beside: Option<AnyElement>,
    rows: Vec<AnyElement>,
    /// Under its box, or in place of one.
    under: Vec<AnyElement>,
}

impl Boxes {
    pub(super) fn new(p: &Palette) -> Self {
        Self {
            p: p.clone(),
            light: None,
            parts: Vec::new(),
        }
    }

    /// Begins a part of the page.
    pub(super) fn part(mut self, title: impl Into<SharedString>) -> Self {
        self.parts.push(Part {
            title: title.into(),
            ..Part::default()
        });
        self
    }

    fn last(&mut self) -> &mut Part {
        if self.parts.is_empty() {
            self.parts.push(Part::default());
        }
        self.parts.last_mut().expect("there is one now")
    }

    /// A line under the heading.
    pub(super) fn note(mut self, words: impl Into<SharedString>) -> Self {
        self.last().note = words.into();
        self
    }

    /// What is done with all of a part, at the end of its heading.
    pub(super) fn beside(mut self, control: impl IntoElement) -> Self {
        self.last().beside = Some(control.into_any_element());
        self
    }

    /// A row in the box.
    pub(super) fn child(mut self, row: impl IntoElement) -> Self {
        // (Below what is no longer in the box, another one begins.)
        if self.last().under.is_empty() {
            self.last().rows.push(row.into_any_element());
        } else {
            self = self.part("").child(row);
        }
        self
    }

    pub(super) fn children<E: IntoElement>(self, rows: impl IntoIterator<Item = E>) -> Self {
        rows.into_iter().fold(self, Self::child)
    }

    /// Something that needs no box.
    pub(super) fn under(mut self, what: impl IntoElement) -> Self {
        self.last().under.push(what.into_any_element());
        self
    }
}

impl IntoElement for Boxes {
    type Element = <gpui_kit::Div as IntoElement>::Element;

    fn into_element(self) -> Self::Element {
        let (p, light) = (self.p, self.light);
        let parts = self.parts.into_iter().enumerate().map(|(ix, part)| {
            let has_heading = !part.title.is_empty() || part.beside.is_some();
            let heading = has_heading.then(|| {
                let title = heading(part.title.clone(), &part.note, part.beside, &p);
                match &light {
                    Some(light) => light.on(&part.title, title),
                    None => title,
                }
            });
            v_flex()
                .id(("part", ix))
                .w_full()
                .flex_none()
                .gap(px(6.))
                .children(heading)
                .when(!part.rows.is_empty(), |d| d.child(sheet(part.rows, &p)))
                .children(part.under)
        });
        v_flex()
            .w_full()
            .gap(px(GAP))
            .children(parts)
            .into_element()
    }
}

/// Over a box.
pub(super) fn heading(
    title: SharedString,
    note: &SharedString,
    beside: Option<AnyElement>,
    p: &Palette,
) -> AnyElement {
    h_flex()
        .w_full()
        .px(px(3.))
        .gap(px(14.))
        .items_end()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .text_color(p.muted_foreground)
                .child(
                    div()
                        .id("heading")
                        .when(!title.is_empty(), |d| d.heads(title.clone(), 2))
                        .when(!note.is_empty(), |d| d.aria_description(note.clone()))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .child(selectable(title)),
                )
                .when(!note.is_empty(), |d| {
                    d.child(div().text_size(px(12.)).child(selectable(note.clone())))
                }),
        )
        .children(beside.map(|beside| div().flex_none().child(beside)))
        .into_any_element()
}

fn sheet(rows: Vec<AnyElement>, p: &Palette) -> AnyElement {
    let rows = rows.into_iter().enumerate().map(|(ix, row)| {
        div()
            .id(("row", ix))
            .w_full()
            .min_w_0()
            .px(px(INSET))
            .when(ix > 0, |d| d.border_t_1().border_color(p.border))
            .child(row)
    });
    v_flex()
        .w_full()
        .rounded(px(12.))
        .border_1()
        .border_color(p.border)
        .bg(p.elevated)
        .overflow_hidden()
        .children(rows)
        .into_any_element()
}

/// Behind the sidebar, and behind a page: a page is darker than the boxes on it, and the sidebar than the page.
pub(super) fn grounds(p: &Palette) -> (Hsla, Hsla) {
    match p.dark {
        true => (p.sidebar, p.background),
        false => (p.muted, p.sidebar),
    }
}

/// What a setting is called, and a line about it.
fn words(label: &str, note: &str, p: &Palette) -> gpui_kit::Div {
    v_flex()
        .min_w_0()
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(selectable(label.to_owned())),
        )
        .when(!note.is_empty(), |d| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted_foreground)
                    .child(selectable(note.to_owned())),
            )
        })
}

/// What is in it is about this, for a screen reader: a pop-up only says what is picked. Tab brings it into sight. Two in one place have
/// different labels; in a box each row is a place of its own.
pub(super) fn called(label: &str, note: &str) -> gpui_kit::Stateful<gpui_kit::Div> {
    // (Not the note: one that changes would take the keys from what sets it.)
    let id = SharedString::from(format!("setting {label}"));
    let row = crate::reader::press::follows_tab(div().id(id)).holds(label.to_owned());
    row.when(!note.is_empty(), |d| d.aria_description(note.to_owned()))
}

/// A setting, with what sets it at its end.
pub(super) fn row(label: &str, note: &str, control: AnyElement, p: &Palette) -> AnyElement {
    called(label, note)
        .flex()
        .w_full()
        .min_h(px(42.))
        .py(px(8.))
        .gap(px(14.))
        .items_center()
        .child(words(label, note, p).flex_1())
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// The same with a picture before the words.
pub(super) fn pictured(
    picture: impl IntoElement,
    label: &str,
    note: &str,
    control: Option<AnyElement>,
    p: &Palette,
) -> AnyElement {
    called(label, note)
        .flex()
        .w_full()
        .min_h(px(48.))
        .py(px(8.))
        .gap(px(12.))
        .items_center()
        .child(div().flex_none().w(px(28.)).child(picture))
        .child(words(label, note, p).flex_1())
        .children(control.map(|control| div().flex_none().child(control)))
        .into_any_element()
}

/// The same with the control under the words: on a phone there is no room beside them.
pub(super) fn stacked(label: &str, note: &str, control: AnyElement, p: &Palette) -> AnyElement {
    called(label, note)
        .flex()
        .flex_col()
        .w_full()
        .py(px(10.))
        .gap(px(8.))
        .child(words(label, note, p))
        .child(div().w_full().min_w_0().child(control))
        .into_any_element()
}

/// "None yet."
pub(super) fn quiet(words: impl Into<SharedString>, p: &Palette) -> AnyElement {
    let words: SharedString = words.into();
    h_flex()
        .id(words.clone())
        .reads(words.clone())
        .min_h(px(42.))
        .py(px(8.))
        .items_center()
        .text_size(px(12.))
        .text_color(p.muted_foreground)
        .child(selectable(words))
        .into_any_element()
}

/// The setting that was looked for lies on this. The page scrolls to it once it is there: some come only with the engine's answer.
#[derive(Clone)]
pub(super) struct Light {
    label: &'static str,
    went: Rc<Cell<Option<Pixels>>>,
    scroll: ScrollHandle,
    color: gpui_kit::Hsla,
}

impl Light {
    /// `row`, lit up if it is the one.
    pub(super) fn on(&self, label: &str, row: AnyElement) -> AnyElement {
        if label != self.label {
            return row;
        }
        let (went, scroll) = (self.went.clone(), self.scroll.clone());
        let looks = canvas(
            move |row, window, cx| {
                // What comes a moment later can push it away again: the page follows, until the person scrolls.
                if let Some(to) = went.get() {
                    let is_theirs = scroll.offset().y != to;
                    let seen = scroll.bounds();
                    let is_seen = row.top() >= seen.top() && row.bottom() <= seen.bottom();
                    if is_theirs || is_seen {
                        return;
                    }
                }
                // (Once all of it is laid out: how far the page goes is known only then.)
                window.defer(cx, move |window, _| {
                    let seen = scroll.bounds();
                    // In the middle of the page, as far as that goes.
                    let to = seen.origin.y + (seen.size.height - row.size.height) / 2.;
                    let y = scroll.offset().y + to - row.origin.y;
                    let y = y.clamp(-scroll.max_offset().y.max(px(0.)), px(0.));
                    went.set(Some(y));
                    if scroll.offset().y != y {
                        scroll.set_offset(point(px(0.), y));
                        window.refresh();
                    }
                });
            },
            |_, _, _, _| {},
        );
        div()
            .debug_selector(|| "found setting".into())
            .relative()
            .mx(px(-INSET))
            .px(px(INSET))
            .rounded(px(11.))
            .bg(self.color)
            .child(looks.absolute().top_0().left_0().size_full())
            .child(row)
            .into_any_element()
    }
}

/// The setting search went to, until the person goes on.
pub(super) struct Found {
    pub(super) section: super::Section,
    pub(super) label: &'static str,
    went: Rc<Cell<Option<Pixels>>>,
}

impl Found {
    pub(super) fn new(section: super::Section, label: &'static str) -> Self {
        let went = Rc::default();
        Self {
            section,
            label,
            went,
        }
    }
}

impl SettingsView {
    fn light(&self, p: &Palette) -> Option<Light> {
        let found = self.found.as_ref().filter(|it| it.section == self.section);
        // (What the engine still has to say comes above it and would push it out of sight.)
        let is_whole = match self.section {
            super::Section::Usage => !self.usage.is_adding_up(),
            super::Section::Web => self.web.is_answered(),
            _ => true,
        };
        let found = found.filter(|_| is_whole);
        found.map(|found| Light {
            label: found.label,
            went: found.went.clone(),
            scroll: self.scroll.clone(),
            color: p.hover,
        })
    }

    /// A page without anything on it yet.
    pub(super) fn boxes(&self, p: &Palette) -> Boxes {
        Boxes {
            light: self.light(p),
            ..Boxes::new(p)
        }
    }

    pub(super) fn lit(&self, label: &str, row: AnyElement, p: &Palette) -> AnyElement {
        match self.light(p) {
            Some(light) => light.on(label, row),
            None => row,
        }
    }

    /// One whose control needs room: on a phone it is under the words.
    pub(super) fn setting_row(
        &self,
        label: &str,
        note: &str,
        control: AnyElement,
        p: &Palette,
    ) -> AnyElement {
        let row = match self.narrow {
            true => stacked(label, note, control, p),
            false => row(label, note, control, p),
        };
        self.lit(label, row, p)
    }

    /// One whose control is small, such as a switch.
    pub(super) fn toggle_row(
        &self,
        label: &str,
        note: &str,
        control: AnyElement,
        p: &Palette,
    ) -> AnyElement {
        self.lit(label, row(label, note, control, p), p)
    }
}
