// Changed for Aere Agents: new here.
//! The Context tab of a project's page: what its agents know and have to work with. So far the notes, the newest first, which its agents and the
//! person keep for later chats; a press opens one (`project/notes.rs`).
//!
//! What a note is called and says is mostly an agent's words: shown as text, on its line.

use super::notes::{NoteEvent, NoteForm};
use super::{Asking, went_away};
use crate::press::ClaimsPress as _;
use crate::store::{AppStore, StoreEvent, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex, v_virtual_list};
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px, size,
};
use loft_protocol::{ErrorBody, GoneNote, NoteInfo, NotesOverview, ProjectId, Request, Response};
use std::collections::HashMap;
use std::rc::Rc;

const HEAD_HEIGHT: f32 = 44.;
const NOTE_HEIGHT: f32 = 54.;
const GONE_HEIGHT: f32 = 42.;
/// What a note is called, at the longest.
const NAME_CHARACTERS: usize = 200;

/// By what the list is in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Order {
    Name,
    #[default]
    Edited,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    /// "Name" and "Edited", and what makes a new note.
    Head,
    /// One that was begun and has no name yet.
    New,
    Note(NoteInfo),
    /// So many were deleted. Press it for them.
    Gone(usize),
    GoneNote(GoneNote),
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Self::Head => HEAD_HEIGHT,
            Self::New | Self::Note(_) | Self::GoneNote(_) => NOTE_HEIGHT,
            Self::Gone(_) => GONE_HEIGHT,
        }
    }
}

fn rows(notes: &NotesOverview, order: Order, has_new: bool, shows_gone: bool) -> Vec<Row> {
    let mut listed: Vec<&NoteInfo> = notes.notes.iter().collect();
    match order {
        Order::Name => listed.sort_by_cached_key(|note| note.name.to_lowercase()),
        Order::Edited => listed.sort_by_key(|note| std::cmp::Reverse(note.at_ms)),
    }
    let mut rows = vec![Row::Head];
    rows.extend(has_new.then_some(Row::New));
    rows.extend(listed.into_iter().cloned().map(Row::Note));
    if !notes.gone.is_empty() {
        rows.push(Row::Gone(notes.gone.len()));
        if shows_gone {
            rows.extend(notes.gone.iter().cloned().map(Row::GoneNote));
        }
    }
    rows
}

pub(crate) struct ContextView {
    store: Entity<AppStore>,
    project: ProjectId,
    /// `None` until the engine said.
    notes: Option<NotesOverview>,
    asking: Asking,
    /// The engine was there when it was looked at last.
    was_connected: bool,
    problem: Option<SharedString>,
    rows: Vec<Row>,
    sizes: Rc<Vec<Size<Pixels>>>,
    order: Order,
    shows_gone: bool,
    /// The pointer is over the list: every row keeps its place, so that a press gets the one it was meant for.
    /// It is there while the list is drawn: gone from the screen, the list hears nothing of the pointer.
    pointer: WeakEntity<bool>,
    /// The note that has the list's place, and those that were left with something not saved. A new one has no file.
    open: Option<Option<String>>,
    forms: HashMap<Option<String>, (Entity<NoteForm>, Subscription)>,
    _subs: [Subscription; 2],
}

impl ContextView {
    pub fn new(store: Entity<AppStore>, project: ProjectId, cx: &mut Context<Self>) -> Self {
        let subs = [
            cx.subscribe(&store, |this, _, event, cx| {
                if let StoreEvent::NotesChanged { project_id } = event
                    && *project_id == this.project
                {
                    this.ask(cx);
                }
            }),
            // What changed while the engine was away wasn't told.
            cx.observe(&store, |this, store, cx| {
                let is_connected = store.read(cx).client().is_some();
                if is_connected && !this.was_connected {
                    this.ask(cx);
                }
                this.was_connected = is_connected;
            }),
        ];
        let mut this = Self {
            was_connected: store.read(cx).client().is_some(),
            store,
            project,
            notes: None,
            asking: Asking::default(),
            problem: None,
            rows: Vec::new(),
            sizes: Rc::default(),
            order: Order::default(),
            shows_gone: false,
            pointer: WeakEntity::new_invalid(),
            open: None,
            forms: HashMap::new(),
            _subs: subs,
        };
        this.ask(cx);
        this
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.asking.begins() {
            let project_id = self.project.clone();
            let store = self.store.clone();
            request_in(
                &store,
                Request::ListNotes { project_id },
                cx,
                |this, answer, cx| {
                    this.got(answer, cx);
                    if this.asking.ends() {
                        this.ask(cx);
                    }
                },
            );
        }
    }

    pub(super) fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::Notes { notes }) => {
                self.notes = Some(notes);
                self.problem = None;
                self.list(cx);
                self.tell_forms(cx);
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    fn list(&mut self, cx: &gpui_kit::App) {
        let Some(notes) = &self.notes else { return };
        // (While it is open the list isn't there.)
        let has_new = self.forms.contains_key(&None);
        let mut new = rows(notes, self.order, has_new, self.shows_gone);
        if self
            .pointer
            .upgrade()
            .is_some_and(|is_over| *is_over.read(cx))
        {
            let file = |row: &Row| match row {
                Row::Note(note) => Some(note.file.clone()),
                _ => None,
            };
            let places: HashMap<_, _> = (self.rows.iter().filter_map(file)).zip(0..).collect();
            let notes = new.iter().position(|row| file(row).is_some());
            let count = new.iter().filter(|row| file(row).is_some()).count();
            if let Some(from) = notes {
                // Those that came meanwhile stand under the others.
                new[from..from + count].sort_by_key(|row| {
                    let place = file(row).and_then(|file| places.get(&file).copied());
                    place.unwrap_or(usize::MAX)
                });
            }
        }
        self.rows = new;
        let sizes = self.rows.iter().map(|row| size(px(0.), px(row.height())));
        self.sizes = Rc::new(sizes.collect());
    }
}

impl ContextView {
    /// The notes that are open, or were left with something not saved, hear what became of them.
    fn tell_forms(&mut self, cx: &mut Context<Self>) {
        let Some(notes) = &self.notes else { return };
        for (file, (form, _)) in &self.forms {
            let Some(file) = file else { continue };
            let there = notes.notes.iter().find(|note| note.file == *file);
            let there = there.cloned();
            form.update(cx, |form, cx| form.hears(there, cx));
        }
    }

    fn open(&mut self, note: Option<NoteInfo>, window: &mut Window, cx: &mut Context<Self>) {
        let file = note.as_ref().map(|note| note.file.clone());
        if !self.forms.contains_key(&file) {
            let (store, project) = (self.store.clone(), self.project.clone());
            let form = cx.new(|cx| NoteForm::new(store, project, note, window, cx));
            let sub = cx.subscribe(&form, |this, form, event, cx| this.heard(&form, event, cx));
            self.forms.insert(file.clone(), (form, sub));
        }
        self.forms[&file]
            .0
            .update(cx, |form, cx| form.focus(window, cx));
        self.open = Some(file);
        cx.notify();
    }

    fn heard(&mut self, form: &Entity<NoteForm>, event: &NoteEvent, cx: &mut Context<Self>) {
        let Some(key) = (self.forms.iter())
            .find(|(_, (there, _))| there == form)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        let is_open = self.open.as_ref() == Some(&key);
        match event {
            NoteEvent::Left { is_saved } => {
                if *is_saved {
                    self.forms.remove(&key);
                }
                if is_open {
                    self.open = None;
                }
            }
            NoteEvent::Named { file } => {
                let file = Some(file.clone());
                if let Some(form) = self.forms.remove(&key) {
                    self.forms.insert(file.clone(), form);
                }
                if is_open {
                    self.open = Some(file);
                }
            }
        }
        self.list(cx);
        cx.notify();
    }

    fn delete(&mut self, file: String, cx: &mut Context<Self>) {
        let request = Request::DeleteNote {
            project_id: self.project.clone(),
            file: file.clone(),
        };
        let key = Some(file);
        self.change(request, cx, move |this, cx| {
            // What was written in it and not saved waits for it to be put back.
            let is_changed = |(form, _): &(Entity<NoteForm>, _)| form.read(cx).is_changed(cx);
            if !this.forms.get(&key).is_some_and(is_changed) {
                this.forms.remove(&key);
            }
        });
    }

    fn put_back(&mut self, gone: &GoneNote, cx: &mut Context<Self>) {
        let request = Request::RestoreNote {
            project_id: self.project.clone(),
            file: gone.file.clone(),
            version: gone.version.id.clone(),
        };
        self.change(request, cx, |_, _| {});
    }

    fn change(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| match answer {
            // (The event brings the list too. This is for the one that asked, right away.)
            Ok(answer) => {
                then(this, cx);
                this.got(Ok(answer), cx);
            }
            Err(err) => this
                .store
                .update(cx, |store, cx| store.fail(err.message, cx)),
        });
    }

    fn row(&self, ix: usize, touch: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        match &self.rows[ix] {
            Row::Head => self.head(p, cx),
            Row::New => (self.line(
                "new".into(),
                IconName::FileText,
                "New note",
                "Not saved yet",
                p,
            ))
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .on_click(cx.listener(|this, _, window, cx| this.open(None, window, cx)))
            .into_any_element(),
            Row::Note(note) => self.note(note, touch, p, cx),
            Row::Gone(count) => {
                let line = h_flex().id("gone");
                #[cfg(all(test, feature = "test-support"))]
                let line = line.debug_selector(|| "deleted notes".into());
                line.h(px(34.))
                    .mt(px(8.))
                    .px(px(9.))
                    .gap_1()
                    .items_center()
                    .rounded(px(aere_ink::Corners::Row.radius()))
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .child(format!("{count} deleted"))
                    .child(crate::items::chevron(self.shows_gone))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shows_gone = !this.shows_gone;
                        this.list(cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::GoneNote(gone) => self.gone(gone, p, cx),
        }
    }

    fn head(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let by = |id: &'static str, words: &'static str, order: Order| {
            let is_on = self.order == order;
            h_flex()
                .id(id)
                .gap_1()
                .items_center()
                .cursor_pointer()
                .when(is_on, |d| d.text_color(p.foreground))
                .hover(|d| d.text_color(p.foreground))
                .child(words)
                .when(is_on, |d| d.child(Icon::new(IconName::ArrowDown).xsmall()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.order = order;
                    // (No row keeps its place now.)
                    this.rows.clear();
                    this.list(cx);
                    cx.notify();
                }))
        };
        let add = Button::new("new-note");
        #[cfg(all(test, feature = "test-support"))]
        let add = add.debug_selector(|| "new note".into());
        h_flex()
            .size_full()
            .px(px(9.))
            .gap(px(12.))
            .items_center()
            .text_sm()
            .text_color(p.muted_foreground)
            .child(by("by-name", "Name", Order::Name))
            .child(div().flex_1())
            .child(by("by-edited", "Edited", Order::Edited))
            .child(
                add.cursor_pointer()
                    .icon(IconName::Plus)
                    .ghost()
                    .xsmall()
                    .tooltip("New note")
                    .on_click(cx.listener(|this, _, window, cx| this.open(None, window, cx))),
            )
            .into_any_element()
    }

    /// The first line, the one under it, and what stands at its end.
    fn line(
        &self,
        id: SharedString,
        icon: IconName,
        name: &str,
        under: impl IntoElement,
        p: &Palette,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let row = h_flex().id(id);
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let name = name.to_owned();
            row.debug_selector(move || format!("note {name}"))
        };
        row.group("note")
            .size_full()
            .px(px(9.))
            .gap(px(11.))
            .items_center()
            .rounded(px(aere_ink::Corners::Row.radius()))
            .child(div().flex_none().child(Icon::new(icon).size(px(18.))))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .child(crate::command_text::words_on_a_line(name, NAME_CHARACTERS)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(under),
                    ),
            )
    }

    fn note(
        &self,
        note: &NoteInfo,
        touch: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let file = note.file.clone();
        let under = match self.forms.contains_key(&Some(file.clone())) {
            true => "Not saved yet",
            false if note.is_rule => "Your rule",
            false => "Note",
        };
        let id = SharedString::from(format!("note-{file}"));
        let remove = Button::new(SharedString::from(format!("delete-note-{file}")));
        #[cfg(all(test, feature = "test-support"))]
        let remove = {
            let name = note.name.clone();
            remove.debug_selector(move || format!("delete note {name}"))
        };
        let remove = remove
            .cursor_pointer()
            .icon(IconName::Trash)
            .ghost()
            .xsmall()
            .tooltip("Delete")
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.delete(file.clone(), cx);
            }));
        let when = note.at_ms.map(crate::settings::web::ago);
        let opens = note.clone();
        self.line(id, IconName::FileText, &note.name, under, p)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .children(when),
            )
            .child(
                div()
                    .id("tools")
                    .flex_none()
                    .when(!touch, |d| {
                        d.invisible().group_hover("note", |d| d.visible())
                    })
                    .claims_press()
                    .child(remove),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(Some(opens.clone()), window, cx);
            }))
            .into_any_element()
    }

    fn gone(&self, gone: &GoneNote, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let id = SharedString::from(format!("gone-{}", gone.file));
        let name = gone.file.strip_suffix(".md").unwrap_or(&gone.file);
        let back = Button::new(SharedString::from(format!("put-back-{}", gone.file)));
        #[cfg(all(test, feature = "test-support"))]
        let back = back.debug_selector(|| "put back".into());
        let gone_note = gone.clone();
        let when = crate::settings::web::ago(gone.version.at_ms);
        self.line(id, IconName::FileText, name, when, p)
            .text_color(p.muted_foreground)
            .child(
                back.cursor_pointer()
                    .label("Put Back")
                    .ghost()
                    .small()
                    .on_click(cx.listener(move |this, _, _, cx| this.put_back(&gone_note, cx))),
            )
            .into_any_element()
    }
}

impl Render for ContextView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let place = div().size_full().bg(p.background);
        if let Some(form) = (self.open.as_ref()).and_then(|file| self.forms.get(file)) {
            return place.child(form.0.clone());
        }
        if let Some(problem) = &self.problem {
            let problem = div().text_sm().text_color(p.danger).child(problem.clone());
            return place.px(px(20.)).py(px(14.)).child(problem);
        }
        if self.notes.is_none() {
            return place;
        }
        // The list comes back, if it does, in order.
        let pointer = window.use_keyed_state("pointer", cx, |_, _| false);
        if pointer.downgrade() != self.pointer {
            self.pointer = pointer.downgrade();
            self.list(cx);
        }
        let list = div()
            .id("project-context-list")
            .size_full()
            .on_hover(cx.listener(|this, is_over: &bool, _, cx| {
                _ = (this.pointer).update(cx, |pointer, _| *pointer = *is_over);
                if !is_over {
                    this.list(cx);
                    cx.notify();
                }
            }));
        place.child(
            list.px(px(11.)).child(
                v_virtual_list(
                    cx.entity(),
                    "project-context",
                    self.sizes.clone(),
                    |this, range, window, cx| {
                        let p = Palette::of(cx);
                        let touch = window.last_input_was_touch();
                        range
                            .filter(|ix| *ix < this.rows.len())
                            .map(|ix| this.row(ix, touch, &p, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .size_full(),
            ),
        )
    }
}
