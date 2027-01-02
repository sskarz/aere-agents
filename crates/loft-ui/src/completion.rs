// Changed for Aere Agents.
//! Composer completions: a `/` alone in the box lists the agent's slash commands,
//! `@` anywhere fuzzy-finds files in the thread's workspace and, after
//! them, other threads by title (picked, one becomes a chip: see
//! `thread_ref`). ↑/↓ move, Enter or Tab insert, Esc dismisses.

use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{SlashCommandInfo, ThreadId};
use std::ops::Range;

pub const MAX_ITEMS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Slash,
    File,
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub thread_id: ThreadId,
    pub kind: Kind,
    /// Byte range of the token being completed (`/co`, `@src/ma`).
    pub token: Range<usize>,
    pub items: Vec<String>,
    /// For slash commands: what each item does (same order as `items`).
    pub info: Vec<SlashCommandInfo>,
    /// For `@`: other threads whose title matches, listed after `items`
    /// (`selected` runs on through them).
    pub threads: Vec<crate::thread_ref::Found>,
    /// The row the keys are on. None in the list of commands until ↑ or ↓ was pressed: Return sends then.
    pub selected: Option<usize>,
    /// What stands over the rows, and before which.
    pub headings: Vec<(usize, String)>,
    /// The list scrolls; the chosen row is kept in view.
    pub scroll: gpui_kit::ScrollHandle,
}

impl Completion {
    /// Text that replaces the token.
    pub fn insertion(&self) -> Option<String> {
        let selected = self.selected?;
        let item = self.items.get(selected)?;
        Some(match self.kind {
            Kind::Slash => match self.info.get(selected).filter(|i| !i.insert.is_empty()) {
                Some(info) => format!("{} ", info.insert),
                None => format!("/{item} "),
            },
            Kind::File => format!("@{item} "),
        })
    }

    /// The thread chosen, when the chosen row is one.
    pub fn picked_thread(&self) -> Option<&crate::thread_ref::ThreadRef> {
        let ix = self.selected?.checked_sub(self.items.len())?;
        self.threads.get(ix).map(|found| &found.thread)
    }

    /// How many rows can be chosen.
    pub fn rows(&self) -> usize {
        self.items.len() + self.threads.len()
    }

    pub fn move_by(&mut self, delta: isize) {
        let n = self.rows() as isize;
        if n == 0 {
            return;
        }
        self.selected = match self.kind {
            Kind::Slash => aere_box::commands::moved(self.selected, self.rows(), delta > 0),
            Kind::File => {
                let selected = self.selected.unwrap_or(0) as isize;
                Some((selected + delta).rem_euclid(n) as usize)
            }
        };
        self.scroll_to_selected();
    }

    /// Keep the chosen row in view (the headings are the list's children
    /// too).
    pub fn scroll_to_selected(&self) {
        let Some(selected) = self.selected else {
            return;
        };
        let headings = self.headings.iter().filter(|(ix, _)| *ix <= selected);
        self.scroll.scroll_to_item(selected + headings.count());
    }
}

/// What the cursor is in the middle of typing, if it's completable.
pub fn trigger(text: &str, cursor: usize) -> Option<(Kind, Range<usize>, String)> {
    let cursor = cursor.min(text.len());
    let before = text.get(..cursor)?;
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let token = &before[start..];
    if let Some(name) = aere_box::commands::being_typed(text) {
        return Some((Kind::Slash, 0..text.len(), name.to_owned()));
    }
    if let Some(query) = token.strip_prefix('@') {
        return Some((Kind::File, start..cursor, query.to_owned()));
    }
    None
}

/// The commands whose name starts with `query`, in the agent's order.
pub fn match_commands(commands: &[SlashCommandInfo], query: &str) -> Vec<SlashCommandInfo> {
    let query_ascii = query.is_ascii();
    let q_bytes = query.as_bytes();
    let mut q_lower = (!query_ascii).then(|| query.to_lowercase());
    commands
        .iter()
        .filter(|c| {
            if query_ascii && c.name.is_ascii() {
                return c
                    .name
                    .as_bytes()
                    .get(..q_bytes.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(q_bytes));
            }
            let q = q_lower.get_or_insert_with(|| query.to_lowercase());
            c.name.to_lowercase().starts_with(q.as_str())
        })
        .cloned()
        .collect()
}

/// Commands as names only (agents that don't describe them).
pub fn bare_commands(names: &[String]) -> Vec<SlashCommandInfo> {
    names
        .iter()
        .map(|name| SlashCommandInfo {
            name: name.clone(),
            ..Default::default()
        })
        .collect()
}

/// A heading in a menu: small capitals.
fn heading(text: &str, p: &Palette) -> AnyElement {
    div()
        .h(px(24.))
        .flex_none()
        .px(px(10.))
        .pt(px(8.))
        .text_size(px(10.))
        .line_height(px(13.))
        .font_weight(gpui_kit::FontWeight::BOLD)
        .text_color(p.muted_foreground)
        .child(text.to_uppercase())
        .into_any_element()
}

/// A row in a menu: a title, and what it does under it.
fn row(
    ix: usize,
    is_on: bool,
    title: String,
    detail: String,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (hover, has_detail) = (p.hover, !detail.is_empty());
    v_flex()
        .id(SharedString::from(format!("completion-{ix}")))
        .flex_none()
        .h(px(if has_detail { 38. } else { 26. }))
        .mx(px(3.))
        .my(px(1.))
        .px(px(7.))
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .when(is_on, |d| d.bg(p.selected))
        .when(!is_on, |d| d.hover(move |d| d.bg(hover)))
        .child(
            div()
                .truncate()
                .text_size(px(12.5))
                .line_height(px(16.))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(title),
        )
        .when(has_detail, |d| {
            d.child(
                div()
                    .truncate()
                    .text_size(px(10.5))
                    .line_height(px(14.))
                    .text_color(p.muted_foreground)
                    .child(detail),
            )
        })
}

/// The popover above the composer.
pub fn popover(
    c: &Completion,
    p: &Palette,
    on_pick: impl Fn(usize, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let mut list = v_flex()
        .id("completion-list")
        .max_h(px(380.))
        .overflow_y_scroll()
        .track_scroll(&c.scroll)
        .holds("Suggestions")
        .py(px(4.));
    for ix in 0..c.rows() {
        let headings = c.headings.iter().filter(|(before, _)| *before == ix);
        list = list.children(headings.map(|(_, text)| heading(text, p)));
        let (title, detail) = match (c.items.get(ix), c.kind) {
            (Some(item), Kind::Slash) => {
                let info = c.info.get(ix);
                let title = match info.filter(|i| !i.insert.is_empty()) {
                    Some(i) => crate::command_text::line(&i.insert, 80),
                    None => format!("/{item}"),
                };
                let said = info.map(|i| match i.description.is_empty() {
                    true => i.argument_hint.clone(),
                    false => i.description.clone(),
                });
                (
                    title,
                    crate::command_text::line(&said.unwrap_or_default(), 200),
                )
            }
            (Some(item), Kind::File) => match item.rsplit_once('/') {
                Some((folder, name)) => (name.to_owned(), folder.to_owned()),
                None => (item.clone(), String::new()),
            },
            (None, _) => {
                let found = &c.threads[ix - c.items.len()];
                (found.thread.title.clone(), found.project.clone())
            }
        };
        let on_pick = on_pick.clone();
        let is_on = c.selected == Some(ix);
        list = list.child(
            row(ix, is_on, title.clone(), detail.clone(), p)
                .says_quietly(title.clone())
                .aria_selected(is_on)
                .has_mark(is_on, title)
                .when(!detail.is_empty(), |d| d.aria_description(detail))
                .on_click(move |_, window, cx| on_pick(ix, window, cx)),
        );
    }
    div()
        .relative()
        .w_full()
        .max_w(px(320.))
        .mb(px(6.))
        .child(crate::ink::sheet(p.foreground, p))
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers() {
        assert_eq!(trigger("/com", 4).map(|t| t.2), Some("com".into()));
        assert!(trigger("say /com", 8).is_none(), "slash only at the start");
        assert!(trigger("/com now", 4).is_none(), "it stands alone");
        let (kind, range, q) = trigger("look at @src/ma please", 15).unwrap();
        assert_eq!((kind, range, q.as_str()), (Kind::File, 8..15, "src/ma"));
        assert!(trigger("plain words", 11).is_none());
        assert_eq!(
            trigger("日本 @x", "日本 @x".len()).map(|t| t.2),
            Some("x".into())
        );
    }

    #[test]
    fn threads_are_chosen_after_the_files() {
        use crate::thread_ref::{Found, ThreadRef};
        let thread = ThreadRef::new(ThreadId("t-1".into()), "Fix login");
        let mut c = Completion {
            thread_id: ThreadId("here".into()),
            kind: Kind::File,
            token: 0..4,
            items: vec!["src/login.rs".into()],
            info: Vec::new(),
            threads: vec![Found {
                thread: thread.clone(),
                project: "Shop".into(),
            }],
            selected: Some(0),
            headings: vec![(1, "Threads".into())],
            scroll: Default::default(),
        };
        assert_eq!(c.rows(), 2);
        assert_eq!(c.insertion().as_deref(), Some("@src/login.rs "));
        assert_eq!(c.picked_thread(), None);
        // ↓ goes on from the last file to the first thread: a chip, not text.
        c.move_by(1);
        assert_eq!(c.picked_thread(), Some(&thread));
        assert_eq!(c.insertion(), None);
        // And round to the files again.
        c.move_by(1);
        assert_eq!(c.selected, Some(0));
    }

    #[test]
    fn no_command_is_chosen_until_a_key_says_so() {
        let mut c = Completion {
            thread_id: ThreadId("here".into()),
            kind: Kind::Slash,
            token: 0..1,
            items: vec!["compact".into(), "review".into()],
            info: Vec::new(),
            threads: Vec::new(),
            selected: None,
            headings: Vec::new(),
            scroll: Default::default(),
        };
        assert_eq!(c.insertion(), None);
        c.move_by(1);
        assert_eq!(c.insertion().as_deref(), Some("/compact "));
        c.move_by(1);
        c.move_by(1);
        assert_eq!(c.selected, Some(1), "it stops at the last");
    }

    #[test]
    fn commands_go_by_how_their_names_begin() {
        let mut cmds =
            bare_commands(&["review", "Compact", "context", "pr-comments"].map(String::from));
        cmds[0].description = "Look it over".into();
        let names = |q: &str| -> Vec<String> {
            let found = match_commands(&cmds, q);
            found.into_iter().map(|c| c.name).collect()
        };
        assert_eq!(names("co"), ["Compact", "context"]);
        assert_eq!(names("").len(), 4);
        assert_eq!(names("over"), [""; 0]);

        // Unicode names that lowercase to ASCII (Kelvin sign U+212A → 'k') still match
        // ASCII queries in the agent's original order.
        let unicode_cmds = bare_commands(&["\u{212A}ey", "keep", "Other"].map(String::from));
        let found: Vec<String> = match_commands(&unicode_cmds, "k")
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(found, ["\u{212A}ey", "keep"]);
    }
}
