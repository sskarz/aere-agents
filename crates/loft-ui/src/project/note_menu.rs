// Changed for Aere Agents: new here.
//! What can be done with a note, wherever it is listed: in the Context tab and in the project's settings.

use super::naming::{NameField, Named};
use crate::command_text::words_on_a_line;
use crate::store::{AppStore, StoreEvent, request_in};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, IntoElement, KeyDownEvent, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, Pixels, PlatformInput, Styled as _, Subscription, Window, canvas,
};
use loft_protocol::{
    ErrorBody, NoteDraft, NoteInfo, NoteSeen, NoteVersion, NotesOverview, ProjectId, Request,
    Response,
};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Open,
    /// An earlier version, by its id.
    PutBack(String),
    Show(PathBuf),
    Rename,
    Delete,
}

pub(crate) type Acts = Rc<dyn Fn(Act, &mut Window, &mut App)>;

/// What a note's menu has to know beside the note.
#[derive(Clone, Default)]
pub(crate) struct Offers {
    earlier: Vec<NoteVersion>,
    /// Its file, if this window's computer has it.
    file: Option<PathBuf>,
}

impl Offers {
    pub fn of(note: &NoteInfo, notes: Option<&NotesOverview>, store: &AppStore) -> Self {
        let folder = notes.and_then(|notes| notes.folder.as_deref());
        Self {
            earlier: notes
                .and_then(|notes| notes.earlier.get(&note.file))
                .cloned()
                .unwrap_or_default(),
            file: folder
                .filter(|_| !store.is_elsewhere())
                .map(|folder| PathBuf::from(folder).join(&note.file)),
        }
    }
}

/// "As saved by t3 (Claude Code), replaced Dec 17, 9:15 AM". Not who replaced it: "before a change by t3" would read as if t3 had written it.
fn said(version: &NoteVersion) -> String {
    let who = match &*version.by {
        "the person" => "you".to_owned(),
        "outside Aere" => "someone outside Aere".into(),
        // (One outside projects.)
        "chat" => "an agent".into(),
        who => words_on_a_line(who, 80),
    };
    format!("As saved by {who}, replaced {}", when(version.at_ms))
}

pub(crate) fn when(at_ms: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(at_ms).unwrap_or_default();
    let at = at.with_timezone(&chrono::Local);
    at.format("%b %-d, %-I:%M %p").to_string()
}

/// The keys of a note's row, over which `at` lies.
pub(crate) fn keys(
    at: Rc<Cell<Bounds<Pixels>>>,
    acts: Acts,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        match event.keystroke.key.as_str() {
            _ if opens_by_key(&event.keystroke, &at, window, cx) => {}
            "down" if event.keystroke.modifiers.secondary(cx) => acts(Act::Open, window, cx),
            "f2" | "enter" => acts(Act::Rename, window, cx),
            "up" => window.focus_prev(cx),
            "down" => window.focus_next(cx),
            "space" => acts(Act::Open, window, cx),
            "backspace" | "delete" => acts(Act::Delete, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

/// Where a row is, for its [`keys`]: it goes into the row.
pub(crate) fn place(at: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement + use<> {
    let at = at.clone();
    canvas(move |bounds, _, _| at.set(bounds), |_, (), _, _| {})
        .absolute()
        .inset_0()
}

/// Whether the key is the one for a menu: then the row's opens, as by a press with the right button.
pub(crate) fn opens_by_key(
    key: &Keystroke,
    at: &Rc<Cell<Bounds<Pixels>>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let is_it = key.key == "menu" || (key.key == "f10" && key.modifiers.shift);
    if is_it {
        let press = MouseDownEvent {
            button: MouseButton::Right,
            position: at.get().center(),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        };
        // (Not in the middle of this key.)
        window.defer(cx, move |window, cx| {
            window.dispatch_event(PlatformInput::MouseDown(press), cx);
        });
    }
    is_it
}

fn item(words: impl Into<gpui_kit::SharedString>, act: Act, acts: &Acts) -> PopupMenuItem {
    let acts = acts.clone();
    PopupMenuItem::new(words).on_click(move |_, window, cx| acts(act.clone(), window, cx))
}

pub(crate) fn menu(
    menu: PopupMenu,
    offers: &Offers,
    acts: &Acts,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let mut menu = menu.item(item("Open", Act::Open, acts)).separator();
    if !offers.earlier.is_empty() {
        let (earlier, acts) = (offers.earlier.clone(), acts.clone());
        let versions = move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            for version in &earlier {
                let back = Act::PutBack(version.id.clone());
                menu = menu.item(item(said(version), back, &acts));
            }
            menu
        };
        menu = menu.submenu("Put Back an Earlier Version", window, cx, versions);
    }
    if let Some(file) = offers.file.clone() {
        menu = menu.item(item(crate::workspace::SHOW_IN, Act::Show(file), acts));
    }
    menu.item(item("Rename…", Act::Rename, acts))
        .separator()
        .item(item("Delete Note", Act::Delete, acts))
}

/// A list of notes, one of which may have its name typed over.
pub(crate) trait Renames: Sized + 'static {
    fn renaming(&mut self) -> &mut Option<Renaming>;
    fn rename(&mut self, file: String, name: String, cx: &mut Context<Self>);
}

pub(crate) struct Renaming {
    pub file: String,
    pub field: Entity<NameField>,
    _over: Subscription,
}

pub(crate) fn rename_in_place<T: Renames>(
    list: &mut T,
    note: &NoteInfo,
    size: f32,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let field = cx.new(|cx| NameField::new(note.name.clone(), size, window, cx));
    let over = cx.subscribe(&field, |list, _, Named(name), cx| {
        if let Some(it) = list.renaming().take()
            && let Some(name) = name.clone()
        {
            list.rename(it.file, name, cx);
        }
        cx.notify();
    });
    *list.renaming() = Some(Renaming {
        file: note.file.clone(),
        field,
        _over: over,
    });
    cx.notify();
}

/// Another name for a note, over what it says now: an agent may have changed it since the list came.
pub(crate) fn send_rename<T: 'static>(
    store: &Entity<AppStore>,
    project: &ProjectId,
    file: String,
    name: String,
    cx: &mut Context<T>,
    done: fn(&mut T, Result<Response, ErrorBody>, &mut Context<T>),
) {
    let (there, project_id) = (store.clone(), project.clone());
    let read = Request::ReadNote {
        project_id: project_id.clone(),
        file,
    };
    request_in(store, read, cx, move |this, answer, cx| {
        let (note, text, body) = match answer {
            Ok(Response::Note {
                note, text, body, ..
            }) => (note, text, body),
            answer => return done(this, answer, cx),
        };
        let save = Request::SaveNote {
            project_id,
            draft: NoteDraft {
                name,
                description: note.description,
                is_rule: note.is_rule,
                body,
            },
            over: Some(NoteSeen {
                file: note.file,
                text,
            }),
        };
        request_in(&there, save, cx, move |this, answer, cx| {
            done(this, answer, cx);
        });
    });
}

/// A note says again what it said earlier.
#[derive(Clone, Debug)]
pub struct PutBack {
    project: ProjectId,
    file: String,
    /// What it said before that.
    before: String,
}

pub(crate) fn send_put_back<T: 'static>(
    store: &Entity<AppStore>,
    project: &ProjectId,
    file: String,
    version: String,
    cx: &mut Context<T>,
    done: fn(&mut T, Result<Response, ErrorBody>, &mut Context<T>),
) {
    let (there, project) = (store.clone(), project.clone());
    let request = Request::RestoreNote {
        project_id: project.clone(),
        file: file.clone(),
        version: version.clone(),
    };
    request_in(store, request, cx, move |this, answer, cx| {
        if answer.is_ok() {
            // What it said until now is the newest of its versions.
            there.update(cx, |store, cx| {
                let project_id = project.clone();
                let list = Request::ListNotes { project_id };
                store.request_result(list, cx, move |_, answer, cx| {
                    let Ok(Response::Notes { notes }) = answer else {
                        return;
                    };
                    let newest = notes.earlier.get(&file).and_then(|all| all.first());
                    if let Some(newest) = newest.filter(|newest| newest.id != version) {
                        cx.emit(StoreEvent::NotePutBack(PutBack {
                            project,
                            before: newest.id.clone(),
                            file,
                        }));
                    }
                });
            });
        }
        done(this, answer, cx);
    });
}

/// What was done with a note, and the way back.
#[derive(Clone)]
pub(crate) struct Notice {
    pub said: String,
    /// Which change it was.
    what: String,
    pub selector: &'static str,
    back: Request,
}

impl Notice {
    pub fn undo(&self, store: &Entity<AppStore>, cx: &mut App) {
        let request = self.back.clone();
        store.update(cx, |store, cx| {
            store.request_result(request, cx, |store, answer, cx| {
                if let Err(err) = answer {
                    store.fail(err.message, cx);
                }
            });
        });
    }

    /// Over the window. Not where a card is open: that covers it, and says this itself.
    pub fn show(self, store: &Entity<AppStore>, window: &mut Window, cx: &mut App) {
        if window.has_active_dialog(cx) {
            return;
        }
        let (said, what, selector) = (self.said.clone(), self.what.clone(), self.selector);
        let store = store.clone();
        let undo = move |cx: &mut App| self.undo(&store, cx);
        super::shared::says_with_undo(said, what, selector, undo, window, cx);
    }
}

impl PutBack {
    pub fn is_of(&self, project: &ProjectId) -> bool {
        self.project == *project
    }

    pub(crate) fn notice(&self) -> Notice {
        Notice {
            said: "Put back an earlier version".into(),
            what: format!("{} {}", self.project, self.file),
            selector: "undo put back",
            back: Request::RestoreNote {
                project_id: self.project.clone(),
                file: self.file.clone(),
                version: self.before.clone(),
            },
        }
    }
}

/// A note went, and what it said last is kept.
#[derive(Clone, Debug)]
pub struct Gone {
    pub project: ProjectId,
    file: String,
    name: String,
    /// What it said.
    last: String,
}

/// At once: the notice of it has Undo.
pub(crate) fn send_delete<T: 'static>(
    store: &Entity<AppStore>,
    project: &ProjectId,
    file: String,
    name: String,
    cx: &mut Context<T>,
    done: impl FnOnce(&mut T, Result<Response, ErrorBody>, &mut Context<T>) + 'static,
) {
    let (there, project) = (store.clone(), project.clone());
    let request = Request::DeleteNote {
        project_id: project.clone(),
        file: file.clone(),
    };
    request_in(store, request, cx, move |this, answer, cx| {
        if let Ok(Response::Notes { notes }) = &answer
            && let Some(gone) = notes.gone.iter().find(|gone| gone.file == file)
        {
            let gone = Gone {
                project,
                name,
                last: gone.version.id.clone(),
                file,
            };
            there.update(cx, |_, cx| cx.emit(StoreEvent::NoteGone(gone)));
        }
        done(this, answer, cx);
    });
}

impl Gone {
    pub(crate) fn notice(&self, store: &AppStore) -> Notice {
        let project = store.project(&self.project);
        let place = match project.filter(|project| !store.is_chats(project)) {
            Some(project) => project.name.clone(),
            None => "memory".into(),
        };
        let name = words_on_a_line(&self.name, 80);
        Notice {
            said: format!("Deleted \u{201C}{name}\u{201D} from {place}"),
            what: format!("gone {} {}", self.project, self.file),
            selector: "undo delete note",
            back: Request::RestoreNote {
                project_id: self.project.clone(),
                file: self.file.clone(),
                version: self.last.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_says_who_wrote_it_and_when_it_went() {
        let by = |by: &str| {
            said(&NoteVersion {
                id: "1".into(),
                at_ms: 1_797_500_000_000,
                by: by.into(),
            })
        };
        assert!(by("the person").starts_with("As saved by you, replaced Dec "));
        assert!(by("t3 (Codex)").starts_with("As saved by t3 (Codex), replaced "));
        assert!(by("outside Aere").starts_with("As saved by someone outside Aere, "));
        assert!(!by("t3\nyou").contains('\n'));
    }
}
