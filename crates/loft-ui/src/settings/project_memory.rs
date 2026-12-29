// Changed for Aere Agents: new here.
//! The Memory page of a project's settings: its notes, with who saved each and when, and forgetting all of them. A press opens one in place of
//! the list.
//!
//! What a note is called and says is mostly an agent's words: shown as text, on its line.

use super::project_card::{block, button, nothing, question, row};
use crate::command_text::words_on_a_line;
use crate::press::ClaimsPress as _;
use crate::project::notebook::Notebook;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{GoneNote, NoteInfo, ProjectId};
use web_time::Instant;

const NAME_CHARACTERS: usize = 200;
const LINE_CHARACTERS: usize = 400;
/// More rows than anybody reads at once are shown when they are asked for.
const ROWS: usize = 60;

pub(crate) struct MemoryPage {
    store: Entity<AppStore>,
    project: ProjectId,
    notebook: Entity<Notebook>,
    /// What it stands in scrolls with it.
    scroll: ScrollHandle,
    /// "Forget everything" was pressed, and waits for a yes.
    asks_forget: Option<Instant>,
    shows_gone: bool,
    shows_all: bool,
    /// The person was told that these words aren't saved.
    told: Option<String>,
    _sub: Subscription,
}

impl MemoryPage {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let notebook = cx.new(|cx| Notebook::new(store.clone(), project.clone(), cx));
        Self {
            _sub: cx.observe(&notebook, |_, _, cx| cx.notify()),
            store,
            project,
            notebook,
            scroll,
            asks_forget: None,
            shows_gone: false,
            shows_all: false,
            told: None,
        }
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.notebook.read(cx).form().is_some()
    }

    pub fn open(&mut self, note: Option<NoteInfo>, window: &mut Window, cx: &mut Context<Self>) {
        self.notebook
            .update(cx, |notebook, cx| notebook.open(note, window, cx));
    }

    /// A note has words that aren't saved, and the person is told now. Not again for the same words.
    pub fn holds(&mut self, words: &'static str, cx: &mut Context<Self>) -> bool {
        let Some(form) = self.notebook.read(cx).unsaved(cx) else {
            return false;
        };
        let written = form.read(cx).written(cx);
        if self.told.as_ref() == Some(&written) {
            return false;
        }
        self.told = Some(written);
        form.update(cx, |form, cx| form.say(words, cx));
        self.notebook
            .update(cx, |notebook, cx| notebook.show(&form, cx));
        true
    }

    fn note(&self, note: &NoteInfo, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = words_on_a_line(&note.name, NAME_CHARACTERS);
        let (notebook, file) = (cx.weak_entity(), note.file.clone());
        let is_unsaved = self.notebook.read(cx).is_unsaved(Some(&file), cx);
        let line = match is_unsaved {
            true => "Not saved yet".to_owned(),
            false => saved_by(note),
        };
        let (opens, menu_note) = (note.clone(), note.clone());
        let selector = format!("memory {name}");
        let remove = {
            let (name, file) = (name.clone(), file.clone());
            Button::new(SharedString::from(format!("forget-{file}")))
                .debug_selector(move || format!("forget {name}"))
                .cursor_pointer()
                .icon(IconName::X)
                .ghost()
                .xsmall()
                .tooltip("Delete this note")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.delete(file.clone(), cx);
                }))
        };
        let rule = if note.is_rule { " · Rule" } else { "" };
        let group = SharedString::from(format!("memory-{file}"));
        let what = words_on_a_line(&note.description, LINE_CHARACTERS);
        h_flex()
            .id(group.clone())
            .debug_selector(move || selector)
            .group(group.clone())
            .w_full()
            .h(px(76.))
            .px(px(13.))
            .gap(px(10.))
            .items_center()
            .cursor_pointer()
            .claims_press()
            .hover(|d| d.bg(p.hover))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{name}{rule}")),
                    )
                    .child(div().truncate().text_size(px(13.)).child(what))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(p.muted_foreground)
                            .child(line),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .invisible()
                    .group_hover(group, |d| d.visible())
                    .claims_press()
                    .child(remove),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Some(opens.clone()), window, cx);
            }))
            .context_menu(move |menu, _, _| {
                let (opens, deletes) = (notebook.clone(), notebook.clone());
                let (note, file) = (menu_note.clone(), menu_note.file.clone());
                menu.item(PopupMenuItem::new("Open").on_click(move |_, window, cx| {
                    let note = Some(note.clone());
                    _ = opens.update(cx, |this, cx| this.open(note, window, cx));
                }))
                .separator()
                .item(PopupMenuItem::new("Delete Note").on_click(move |_, _, cx| {
                    let file = file.clone();
                    _ = deletes.update(cx, |this, cx| this.delete(file, cx));
                }))
            })
            .into_any_element()
    }

    fn delete(&mut self, file: String, cx: &mut Context<Self>) {
        self.notebook
            .update(cx, |notebook, cx| notebook.delete(file, cx));
    }

    fn gone(&self, gone: &GoneNote, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = gone.file.strip_suffix(".md").unwrap_or(&gone.file);
        let name = words_on_a_line(name, NAME_CHARACTERS);
        let one = gone.clone();
        let back = Button::new(SharedString::from(format!("put-back-{}", gone.file)))
            .debug_selector(|| "put back".into())
            .cursor_pointer()
            .small()
            .outline()
            .label("Put Back")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.notebook
                    .update(cx, |notebook, cx| notebook.put_back(&one, cx));
            }));
        row(name, when(gone.version.at_ms), back.into_any_element(), p)
    }

    fn forget(&self, count: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(since) = self.asks_forget else {
            let forget = button("forget-everything", "Forget…")
                .text_color(p.danger)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.asks_forget = Some(cx.background_executor().now());
                    this.scroll.scroll_to_bottom();
                    cx.notify();
                }));
            return row("Forget everything", "", forget.into_any_element(), p);
        };
        let projects = &self.store.read(cx).workspace.projects;
        let name = projects.iter().find(|one| one.id == self.project);
        let name = name.map_or("this project", |one| &one.name);
        let notes = match count {
            1 => "Its 1 note".to_owned(),
            n => format!("Its {n} notes"),
        };
        let words = format!(
            "Forget everything {name} remembers? {notes}, their earlier versions and the index go, and agents start over. This can’t be undone."
        );
        let no = cx.listener(|this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
            this.asks_forget = None;
            cx.notify();
        });
        let yes = cx.listener(|this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
            this.asks_forget = None;
            this.notebook.update(cx, |notebook, cx| notebook.forget(cx));
        });
        question(words, since, "Forget", no, yes, p)
    }
}

/// "Saved by t3 (Claude Code) · Dec 17, 9:15 AM", "Your rule · Dec 17, 9:15 AM".
fn saved_by(note: &NoteInfo) -> String {
    let who = match note.by.as_deref() {
        None => "Changed outside Aere".to_owned(),
        Some("the person") if note.is_rule => "Your rule".into(),
        Some("the person") => "Saved by you".into(),
        Some(who) => format!("Saved by {}", words_on_a_line(who, 80)),
    };
    match note.at_ms {
        Some(at) => format!("{who} · {}", when(at)),
        None => who,
    }
}

fn when(at_ms: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(at_ms).unwrap_or_default();
    let at = at.with_timezone(&chrono::Local);
    at.format("%b %-d, %-I:%M %p").to_string()
}

impl Render for MemoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let notebook = self.notebook.read(cx);
        if let Some(form) = notebook.form() {
            let form = form.clone();
            let sheet = div()
                .size_full()
                .rounded(px(12.))
                .border_1()
                .border_color(p.border)
                .bg(p.elevated)
                .overflow_hidden();
            return sheet.child(form).into_any_element();
        }
        let place = v_flex().w_full().gap(px(18.));
        let place = place.children(
            notebook
                .problem
                .clone()
                .map(|problem| div().text_size(px(13.)).text_color(p.danger).child(problem)),
        );
        let begun = notebook.is_unsaved(None, cx);
        let Some(all) = notebook.notes.clone() else {
            return place.into_any_element();
        };
        let mut rows = Vec::new();
        if begun {
            let go_on =
                button("go-on-with-note", "Go On").on_click(cx.listener(|this, _, window, cx| {
                    this.open(None, window, cx);
                }));
            rows.push(row(
                "New note",
                "Not saved yet",
                go_on.into_any_element(),
                &p,
            ));
        }
        let most = if self.shows_all { usize::MAX } else { ROWS };
        rows.extend((all.notes.iter().take(most)).map(|note| self.note(note, &p, cx)));
        if all.notes.len() > most {
            let more = button("all-notes", "Show All").on_click(cx.listener(|this, _, _, cx| {
                this.shows_all = true;
                cx.notify();
            }));
            let rest = all.notes.len() - most;
            rows.push(row(format!("{rest} more"), "", more.into_any_element(), &p));
        }
        if rows.is_empty() {
            rows.push(nothing("No notes yet.", &p));
        }
        let mut last = Vec::new();
        if !all.gone.is_empty() {
            let label = if self.shows_gone { "Hide" } else { "Show" };
            let shows = button("deleted-notes", label).on_click(cx.listener(|this, _, _, cx| {
                this.shows_gone = !this.shows_gone;
                cx.notify();
            }));
            let count = all.gone.len();
            last.push(row(
                format!("{count} deleted"),
                "",
                shows.into_any_element(),
                &p,
            ));
            if self.shows_gone {
                last.extend(all.gone.iter().map(|gone| self.gone(gone, &p, cx)));
            }
        }
        if !all.notes.is_empty() || !all.gone.is_empty() {
            last.push(self.forget(all.notes.len(), &p, cx));
        }
        place
            .child(block("", rows, &p))
            .when(!last.is_empty(), |d| d.child(block("", last, &p)))
            .into_any_element()
    }
}
