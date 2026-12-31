// Changed for Aere Agents: new here.
//! A project's notes as the engine has them, and those of them that are open. It asks again when they change, never twice at a time.

use super::notes::{NoteEvent, NoteForm};
use super::{Asking, note_menu, went_away};
use crate::store::{AppStore, StoreEvent, request_in};
use gpui_kit::{App, AppContext as _, Context, Entity, SharedString, Subscription, Window};
use loft_protocol::{ErrorBody, NoteInfo, NotesOverview, ProjectId, Request, Response};
use std::collections::HashMap;

pub(crate) struct Notebook {
    store: Entity<AppStore>,
    project: ProjectId,
    /// `None` until the engine said.
    pub notes: Option<NotesOverview>,
    pub problem: Option<SharedString>,
    asking: Asking,
    was_connected: bool,
    /// The note that has the list's place, and those that were left with something not saved. A new one has no file.
    open: Option<Option<String>>,
    forms: HashMap<Option<String>, (Entity<NoteForm>, Subscription)>,
    _subs: [Subscription; 2],
}

impl Notebook {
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
            problem: None,
            asking: Asking::default(),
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
            let request = Request::ListNotes { project_id };
            request_in(&store, request, cx, |this, answer, cx| {
                this.got(answer, cx);
                if this.asking.ends() {
                    this.ask(cx);
                }
            });
        }
    }

    fn got(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        match answer {
            Ok(Response::Notes { notes }) => {
                for (file, (form, _)) in &self.forms {
                    let Some(file) = file else { continue };
                    let there = notes.notes.iter().find(|note| note.file == *file);
                    form.update(cx, |form, cx| form.hears(there.cloned(), cx));
                }
                self.notes = Some(notes);
                self.problem = None;
            }
            Ok(_) => {}
            // It asks again by itself when the engine is back.
            Err(err) if went_away(&self.store, &err, cx) => {}
            Err(err) => self.problem = Some(err.message.into()),
        }
        cx.notify();
    }

    /// The one that is open.
    pub fn form(&self) -> Option<&Entity<NoteForm>> {
        let (form, _) = self.forms.get(self.open.as_ref()?)?;
        Some(form)
    }

    /// There are words in it that aren't saved. `None`: in a new one.
    pub fn is_unsaved(&self, file: Option<&str>, cx: &App) -> bool {
        let form = self.forms.get(&file.map(str::to_owned));
        form.is_some_and(|(form, _)| form.read(cx).is_changed(cx))
    }

    /// Those with words that aren't saved, the open one first.
    pub fn unsaved(&self, cx: &App) -> Vec<Entity<NoteForm>> {
        let is_open = |file: &&Option<String>| self.open.as_ref() == Some(*file);
        let mut files: Vec<_> = self.forms.keys().collect();
        files.sort_by_key(|file| (!is_open(file), (*file).clone()));
        let forms = files.into_iter().map(|file| &self.forms[file].0);
        let forms = forms.filter(|form| form.read(cx).is_changed(cx));
        forms.cloned().collect()
    }

    /// Those of them that have no row of their own: new ones, and what was deleted under the person's words.
    pub fn unlisted(&self, cx: &App) -> Vec<Entity<NoteForm>> {
        let notes = self.notes.as_ref().map_or(&[][..], |all| &all.notes);
        let is_listed = |form: &Entity<NoteForm>| {
            let mut forms = self.forms.iter();
            let file = forms.find(|(_, (there, _))| there == form);
            file.is_some_and(|(file, _)| notes.iter().any(|note| Some(&note.file) == file.as_ref()))
        };
        let forms = self.unsaved(cx).into_iter();
        forms.filter(|form| !is_listed(form)).collect()
    }

    pub fn show(&mut self, form: &Entity<NoteForm>, cx: &mut Context<Self>) {
        let mut forms = self.forms.iter();
        let file = forms.find(|(_, (there, _))| there == form);
        if let Some((file, _)) = file {
            self.open = Some(file.clone());
            cx.notify();
        }
    }

    pub fn open(&mut self, note: Option<NoteInfo>, window: &mut Window, cx: &mut Context<Self>) {
        let file = note.as_ref().map(|note| note.file.clone());
        if !self.forms.contains_key(&file) {
            let (store, project) = (self.store.clone(), self.project.clone());
            let form = cx.new(|cx| NoteForm::new(store, project, note, window, cx));
            let sub = cx.subscribe(&form, |this, form, event, cx| this.heard(&form, event, cx));
            self.forms.insert(file.clone(), (form, sub));
        }
        let (form, _) = &self.forms[&file];
        form.update(cx, |form, cx| form.focus(window, cx));
        self.open = Some(file);
        cx.notify();
    }

    fn heard(&mut self, form: &Entity<NoteForm>, event: &NoteEvent, cx: &mut Context<Self>) {
        let mut forms = self.forms.iter();
        let Some(key) = forms.find(|(_, (there, _))| there == form) else {
            return;
        };
        let key = key.0.clone();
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
        cx.notify();
    }

    pub fn delete(&mut self, note: &NoteInfo, cx: &mut Context<Self>) {
        let (store, project) = (self.store.clone(), self.project.clone());
        let (file, name) = (note.file.clone(), note.name.clone());
        let key = Some(file.clone());
        note_menu::send_delete(&store, &project, file, name, cx, |this, answer, cx| {
            this.changed(answer, cx, move |this, cx| {
                // What was written in it and not saved waits for it to be put back.
                if !this.is_unsaved(key.as_deref(), cx) {
                    this.forms.remove(&key);
                }
            });
        });
    }

    pub fn put_back(&mut self, file: String, version: String, cx: &mut Context<Self>) {
        let (store, project) = (self.store.clone(), self.project.clone());
        note_menu::send_put_back(&store, &project, file, version, cx, |this, answer, cx| {
            this.changed(answer, cx, |_, _| {});
        });
    }

    pub fn rename(&mut self, file: String, name: String, cx: &mut Context<Self>) {
        let (store, project) = (self.store.clone(), self.project.clone());
        note_menu::send_rename(&store, &project, file, name, cx, |this, answer, cx| {
            this.changed(answer, cx, |_, _| {});
        });
    }

    /// All of them, for good.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        let request = Request::ForgetNotes {
            project_id: self.project.clone(),
        };
        self.change(request, cx, |this, cx| {
            this.forms
                .retain(|_, (form, _)| form.read(cx).is_changed(cx));
        });
    }

    fn change(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            this.changed(answer, cx, then);
        });
    }

    fn changed(
        &mut self,
        answer: Result<Response, ErrorBody>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        match answer {
            // (The event brings the list too. This is for the one that asked, right away.)
            Ok(answer) => {
                then(self, cx);
                match answer {
                    Response::Notes { .. } => self.got(Ok(answer), cx),
                    _ => self.ask(cx),
                }
            }
            Err(err) => {
                (self.store).update(cx, |store, cx| store.fail(err.message, cx));
            }
        }
    }
}
