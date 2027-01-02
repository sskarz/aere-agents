// Changed for Aere Agents: new here.
//! The Memory page of a project's settings: its notes, with who saved each and when, and forgetting all of them. A press opens one in place of
//! the list. What the person's chats outside projects remember is the same list, on the AI Agents page.
//!
//! What a note is called and says is mostly an agent's words: shown as text, on its line.

use super::project_card::{block, button, nothing, question, row};
use crate::buttons::{self, Fits as _, Tip as _};
use crate::command_text::words_on_a_line;
use crate::press::ClaimsPress as _;
use crate::project::note_menu::{self, Act, Notice, Offers, Renaming, when};
use crate::project::notebook::Notebook;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{GoneNote, NoteInfo, ProjectId};
use std::collections::HashMap;
use std::rc::Rc;
use web_time::Instant;

const NAME_CHARACTERS: usize = 200;
const LINE_CHARACTERS: usize = 400;
/// More rows than anybody reads at once are shown when they are asked for.
const ROWS: usize = 60;

/// As high as a note is on the AI Agents page, where it stands among other things.
const FORM_HEIGHT: f32 = 460.;

pub(crate) struct MemoryPage {
    store: Entity<AppStore>,
    project: ProjectId,
    notebook: Entity<Notebook>,
    /// What it stands in scrolls with it. `None`: these are the notes of the chats outside projects.
    scroll: Option<ScrollHandle>,
    /// "Forget everything" was pressed, and waits for a yes.
    asks_forget: Option<Instant>,
    shows_gone: bool,
    shows_all: bool,
    /// The person was told that these words of these notes aren't saved.
    told: HashMap<EntityId, String>,
    renaming: Option<Renaming>,
    /// In a card: what was done last.
    notice: Option<Notice>,
    _subs: Vec<Subscription>,
}

impl MemoryPage {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::with(store.clone(), project, Some(scroll), cx);
        // (The window's own notices are behind the card.)
        let says = cx.subscribe(&store, |this, store, event, cx| {
            if let Some(notice) = this.notice_of(event, &store, cx) {
                crate::reader::notes(notice.said.clone());
                this.notice = Some(notice);
                cx.notify();
            }
        });
        this._subs.push(says);
        this
    }

    fn notice_of(&self, event: &StoreEvent, store: &Entity<AppStore>, cx: &App) -> Option<Notice> {
        match event {
            StoreEvent::NoteGone(note) if note.project == self.project => {
                Some(note.notice(store.read(cx)))
            }
            StoreEvent::NotePutBack(note) if note.is_of(&self.project) => Some(note.notice()),
            _ => None,
        }
    }

    /// What was done last, with Undo.
    fn done(&self, notice: &Notice, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let selector = notice.selector;
        let undo = buttons::bare("undo-note")
            .low()
            .debug_selector(move || selector.into())
            .label("Undo")
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(notice) = this.notice.take() {
                    notice.undo(&this.store.clone(), cx);
                }
                cx.notify();
            }));
        h_flex()
            .w_full()
            .px(px(4.))
            .gap(px(8.))
            .text_sm()
            .text_color(p.muted_foreground)
            .child(div().min_w_0().truncate().child(notice.said.clone()))
            .child(undo)
            .into_any_element()
    }

    /// Of the chats outside projects. `project`: their entry.
    pub fn of_chats(
        store: Entity<AppStore>,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::with(store.clone(), project, None, cx);
        // (Settings are a window of their own: what is said about a note is said there.)
        let says = cx.subscribe_in(&store, window, |this, store, event, window, cx| {
            if let Some(notice) = this.notice_of(event, store, cx) {
                notice.show(store, window, cx);
            }
        });
        this._subs.push(says);
        this
    }

    fn with(
        store: Entity<AppStore>,
        project: ProjectId,
        scroll: Option<ScrollHandle>,
        cx: &mut Context<Self>,
    ) -> Self {
        let notebook = cx.new(|cx| Notebook::new(store.clone(), project.clone(), cx));
        Self {
            _subs: vec![cx.observe(&notebook, |_, _, cx| cx.notify())],
            store,
            project,
            notebook,
            scroll,
            asks_forget: None,
            shows_gone: false,
            shows_all: false,
            told: HashMap::new(),
            renaming: None,
            notice: None,
        }
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.notebook.read(cx).form().is_some()
    }

    /// How many there are, once that is known.
    pub fn count(&self, cx: &App) -> Option<usize> {
        let notes = self.notebook.read(cx).notes.as_ref();
        notes.map(|notes| notes.notes.len())
    }

    /// Another page, or another note: what was asked isn't any more.
    pub fn asks_nothing(&mut self) {
        (self.asks_forget, self.notice) = (None, None);
    }

    /// The keys go into the note that is open, once its words are there.
    pub fn write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = self.notebook.read(cx).form().cloned() {
            form.update(cx, |form, cx| form.focus(window, cx));
        }
    }

    /// The list is back. What was written waits.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.notebook.read(cx).form().cloned() {
            form.update(cx, |form, cx| form.leave(cx));
        }
    }

    pub fn open(&mut self, note: Option<NoteInfo>, window: &mut Window, cx: &mut Context<Self>) {
        self.asks_nothing();
        self.notebook
            .update(cx, |notebook, cx| notebook.open(note, window, cx));
    }

    /// The person knows that what is written in the open note isn't saved.
    pub fn was_told(&self, cx: &App) -> bool {
        let form = self.notebook.read(cx).form();
        form.is_some_and(|form| {
            self.told.get(&form.entity_id()) == Some(&form.read(cx).written(cx))
        })
    }

    /// A note has words that aren't saved, and the person is told now. Not again for the same words.
    pub fn holds(&mut self, words: &'static str, cx: &mut Context<Self>) -> bool {
        for form in self.notebook.read(cx).unsaved(cx) {
            let written = form.read(cx).written(cx);
            if self.told.get(&form.entity_id()) == Some(&written) {
                continue;
            }
            self.told.insert(form.entity_id(), written);
            form.update(cx, |form, cx| form.say(words, cx));
            self.notebook
                .update(cx, |notebook, cx| notebook.show(&form, cx));
            return true;
        }
        false
    }

    fn note(&self, note: &NoteInfo, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = crate::text::plain_summary(&note.name, NAME_CHARACTERS);
        let (page, file) = (cx.weak_entity(), note.file.clone());
        let is_unsaved = self.notebook.read(cx).is_unsaved(Some(&file), cx);
        let line = match is_unsaved {
            true => "Not saved yet".to_owned(),
            false => saved_by(note),
        };
        let (opens, menu_note) = (note.clone(), note.clone());
        let notes = self.notebook.read(cx).notes.as_ref();
        let offers = Offers::of(note, notes, self.store.read(cx));
        let acts: note_menu::Acts = Rc::new(move |act, window, cx| {
            _ = page.update(cx, |this, cx| this.act(act, &menu_note, window, cx));
        });
        let renaming = self.renaming.as_ref().filter(|it| it.file == note.file);
        let field = renaming.map(|it| it.field.clone());
        let is_renaming = field.is_some();
        let selector = format!("memory {name}");
        let at = Rc::default();
        let place = note_menu::place(&at);
        // (While it is renamed they are the name's.)
        let keys = (!is_renaming).then(|| note_menu::keys(at, acts.clone()));
        let remove = {
            let (name, note) = (name.clone(), note.clone());
            buttons::glyph(SharedString::from(format!("forget-{file}")))
                .debug_selector(move || format!("forget {name}"))
                .icon(IconName::X)
                .xsmall()
                .tab_stop(false)
                .tip("Delete this note")
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.delete(&note, cx);
                }))
        };
        let rule = if note.is_rule { " · Rule" } else { "" };
        let group = SharedString::from(format!("memory-{file}"));
        let what = crate::text::plain_summary(&note.description, LINE_CHARACTERS);
        let summary = div().truncate().text_size(px(13.)).child(what.clone());
        #[cfg(all(test, feature = "test-support"))]
        let summary = {
            let what = what.clone();
            summary.debug_selector(move || format!("memory summary {what}"))
        };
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
            // (As the sheet it is on, whose corners cut nothing off.)
            .rounded(px(11.))
            .hover(|d| d.bg(p.hover))
            .tab_index(0)
            .focus_visible(|d| d.bg(p.hover))
            .when_some(keys, |d, keys| d.on_key_down(keys))
            .child(place)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .map(|d| match field {
                                Some(field) => d.child(field),
                                None => d.child(format!("{name}{rule}")),
                            }),
                    )
                    .child(summary)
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
                    // (A finger hovers over nothing.)
                    .when(!crate::host::IS_WEB, |d| {
                        crate::reader::under_pointer(d, group)
                    })
                    .claims_press()
                    .child(remove),
            )
            .says(name)
            .when(!what.is_empty(), |d| d.aria_description(what))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Some(opens.clone()), window, cx);
            }))
            .context_menu(move |menu, window, cx| note_menu::menu(menu, &offers, &acts, window, cx))
            .into_any_element()
    }

    fn act(&mut self, act: Act, note: &NoteInfo, window: &mut Window, cx: &mut Context<Self>) {
        let file = note.file.clone();
        match act {
            Act::Open => self.open(Some(note.clone()), window, cx),
            Act::PutBack(version) => {
                (self.notebook).update(cx, |notebook, cx| notebook.put_back(file, version, cx))
            }
            Act::Show(file) => cx.reveal_path(&file),
            // (Its form has what was begun in it, and its name too.)
            Act::Rename if self.notebook.read(cx).is_unsaved(Some(&file), cx) => {
                self.open(Some(note.clone()), window, cx);
            }
            Act::Rename => note_menu::rename_in_place(self, note, 15., window, cx),
            Act::Delete => self.delete(note, cx),
        }
    }

    fn delete(&mut self, note: &NoteInfo, cx: &mut Context<Self>) {
        self.notebook
            .update(cx, |notebook, cx| notebook.delete(note, cx));
    }

    fn gone(&self, gone: &GoneNote, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = gone.file.strip_suffix(".md").unwrap_or(&gone.file);
        let name = words_on_a_line(name, NAME_CHARACTERS);
        let (file, id) = (gone.file.clone(), gone.version.id.clone());
        let back = buttons::flat(SharedString::from(format!("put-back-{}", gone.file)), cx)
            .debug_selector(|| "put back".into())
            .label("Put Back")
            .on_click(cx.listener(move |this, _, _, cx| {
                this.notebook.update(cx, |notebook, cx| {
                    notebook.put_back(file.clone(), id.clone(), cx)
                });
            }));
        let row = row(name, when(gone.version.at_ms), back.into_any_element(), p);
        // (One can have been deleted twice.)
        let id = SharedString::from(format!("gone {} {:?}", gone.file, gone.version.id));
        div().id(id).child(row).into_any_element()
    }

    fn forget(&self, count: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_chats = self.scroll.is_none();
        let Some(since) = self.asks_forget else {
            let forget = button("forget-everything", "Forget…", cx)
                .text_color(p.danger)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.asks_forget = Some(cx.background_executor().now());
                    if let Some(scroll) = &this.scroll {
                        scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }));
            if is_chats {
                let forget = forget.label("Forget Everything…").into_any_element();
                return ends(new_note(cx), Some(forget));
            }
            return row("Forget everything", "", forget.into_any_element(), p);
        };
        let projects = &self.store.read(cx).workspace.projects;
        let name = projects.iter().find(|one| one.id == self.project);
        let name = name.map_or("this project", |one| &one.name);
        let notes = match count {
            1 => "1 note".to_owned(),
            n => format!("{n} notes"),
        };
        let words = match is_chats {
            true => format!(
                "Forget everything? The {notes} and their earlier versions go, for every agent. This can’t be undone."
            ),
            false => format!(
                "Forget everything {name} remembers? Its {notes}, their earlier versions and the index go, and agents start over. This can’t be undone."
            ),
        };
        let no = cx.listener(|this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
            this.asks_forget = None;
            cx.notify();
        });
        let yes = cx.listener(|this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
            this.asks_nothing();
            this.notebook.update(cx, |notebook, cx| notebook.forget(cx));
        });
        question(words, since, "Forget", no, yes, p)
    }
}

fn new_note(cx: &mut Context<MemoryPage>) -> AnyElement {
    button("new-chat-note", "New Note…", cx)
        .on_click(cx.listener(|this, _, window, cx| this.open(None, window, cx)))
        .into_any_element()
}

/// The last row of the chats' notes: what adds to them, and what takes them all.
fn ends(adds: AnyElement, forgets: Option<AnyElement>) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(42.))
        .px(px(13.))
        .py(px(8.))
        .justify_between()
        .child(adds)
        .children(forgets)
        .into_any_element()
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

impl note_menu::Renames for MemoryPage {
    fn renaming(&mut self) -> &mut Option<Renaming> {
        &mut self.renaming
    }

    fn rename(&mut self, file: String, name: String, cx: &mut Context<Self>) {
        (self.notebook).update(cx, |notebook, cx| notebook.rename(file, name, cx));
    }
}

impl Render for MemoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let notebook = self.notebook.read(cx);
        if let Some(form) = notebook.form() {
            let form = form.clone();
            let sheet = div()
                .size_full()
                .when(self.scroll.is_none(), |d| d.h(px(FORM_HEIGHT)))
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
        let begun = notebook.unlisted(cx);
        let all = notebook.notes.clone();
        let done = (self.notice.clone()).map(|notice| self.done(&notice, &p, cx));
        let place = place.children(done);
        let Some(all) = all else {
            return place.into_any_element();
        };
        let mut rows = Vec::new();
        for (ix, form) in begun.into_iter().enumerate() {
            let name = words_on_a_line(&form.read(cx).name(cx), NAME_CHARACTERS);
            let name = if name.is_empty() {
                "New note".to_owned()
            } else {
                name
            };
            let go_on = button("go-on-with-note", "Go On", cx).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.asks_nothing();
                    form.update(cx, |form, cx| form.focus(window, cx));
                    this.notebook
                        .update(cx, |notebook, cx| notebook.show(&form, cx));
                },
            ));
            let go_on = div().id(("unlisted", ix)).child(go_on);
            // (Two can be called the same.)
            let row = row(name, "Not saved yet", go_on.into_any_element(), &p);
            rows.push(div().id(("begun", ix)).child(row).into_any_element());
        }
        let most = if self.shows_all { usize::MAX } else { ROWS };
        rows.extend((all.notes.iter().take(most)).map(|note| self.note(note, &p, cx)));
        if all.notes.len() > most {
            let more =
                button("all-notes", "Show All", cx).on_click(cx.listener(|this, _, _, cx| {
                    this.shows_all = true;
                    cx.notify();
                }));
            let rest = all.notes.len() - most;
            rows.push(row(format!("{rest} more"), "", more.into_any_element(), &p));
        }
        if rows.is_empty() {
            let words = match self.scroll {
                Some(_) => "No notes yet.",
                None => "Nothing yet.",
            };
            rows.push(nothing(words, &p));
        }
        let mut last = Vec::new();
        // (Undo is on the notice of each. All of them are one of Aere Agents' extras.)
        if !all.gone.is_empty() && crate::theme::extras(cx) {
            let label = if self.shows_gone { "Hide" } else { "Show" };
            let shows =
                button("deleted-notes", label, cx).on_click(cx.listener(|this, _, _, cx| {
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
        } else if self.scroll.is_none() {
            last.push(ends(new_note(cx), None));
        }
        place
            .child(block("", rows, &p))
            .when(!last.is_empty(), |d| d.child(block("", last, &p)))
            .into_any_element()
    }
}
