// Changed for Aere Agents: new here.
//! One of a project's notes, as the person reads and writes it: what it is called, when agents should read it, and what it says. It takes the
//! place of the list in the Context tab. What isn't saved stays until it is, also when the list is back; what an agent saved meanwhile is never
//! written over unseen.

use crate::buttons::{self, Fits as _, Tip as _};
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::InteractiveElement as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, FontWeight, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    ErrorBody, ErrorCode, NoteDraft, NoteInfo, NoteSeen, NoteVersion, ProjectId, Request, Response,
};

const GONE: &str = "This note was deleted meanwhile. Save again to keep yours.";
const RULE: &str = "This is my rule: agents follow it, and only I can remove it";

pub(crate) enum NoteEvent {
    /// The list is back. What was written is saved, or there was nothing to save.
    Left { is_saved: bool },
    /// It has this file now, and stays open.
    Named { file: String },
}

impl gpui_kit::EventEmitter<NoteEvent> for NoteForm {}

/// What the engine has of it.
struct There {
    note: NoteInfo,
    text: String,
    body: String,
    versions: Vec<NoteVersion>,
}

/// Whether an open note is being read as rendered Markdown or edited as raw source.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    View,
    Edit,
}

pub(crate) struct NoteForm {
    store: Entity<AppStore>,
    project: ProjectId,
    /// Its file, unless it is a new one.
    file: Option<String>,
    there: Option<There>,
    mode: Mode,
    /// Cached rendered Markdown for View mode, rebuilt when the body changes.
    preview: Option<(String, Entity<TextViewState>)>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    body: Entity<TextareaState>,
    is_rule: bool,
    /// What the fields said when they were filled.
    filled: NoteDraft,
    /// The fields get what the engine has, the next time it is drawn.
    fills: bool,
    /// The same for its description alone.
    fills_line: bool,
    /// It has the keys when it was opened before its words were there: they get them when they come, unless the person went on to something else.
    waits: FocusHandle,
    is_busy: bool,
    problem: Option<SharedString>,
    /// Somebody else saved it since the person opened it.
    is_other: bool,
    /// It was deleted since then.
    is_gone: bool,
    _subs: [Subscription; 3],
}

impl NoteForm {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        note: Option<NoteInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let description =
            cx.new(|cx| InputState::new(window, cx).placeholder("In one line (optional)"));
        let body =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("What agents should know"));
        let changed = |_: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        };
        let subs = [
            cx.subscribe(&name, move |this, _, event, cx| changed(this, event, cx)),
            cx.subscribe(&description, move |this, _, event, cx| {
                changed(this, event, cx)
            }),
            cx.subscribe(&body, move |this, _, event, cx| changed(this, event, cx)),
        ];
        let mode = if note.is_some() {
            Mode::View
        } else {
            Mode::Edit
        };
        let mut this = Self {
            store,
            project,
            file: note.map(|note| note.file),
            there: None,
            mode,
            preview: None,
            name,
            description,
            body,
            is_rule: false,
            filled: NoteDraft::default(),
            fills: false,
            fills_line: false,
            waits: cx.focus_handle(),
            is_busy: false,
            problem: None,
            is_other: false,
            is_gone: false,
            _subs: subs,
        };
        this.read(cx);
        this
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (self.mode, &self.file) {
            (Mode::View, _) => self.waits.focus(window, cx),
            (Mode::Edit, Some(_)) if self.there.is_none() => self.waits.focus(window, cx),
            (Mode::Edit, Some(_)) => self.body.update(cx, |body, cx| body.focus(window, cx)),
            (Mode::Edit, None) => self.name.update(cx, |name, cx| name.focus(window, cx)),
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Mode::Edit;
        self.focus(window, cx);
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_gone {
            self.gives_up(cx);
        } else if self.file.is_some() && self.there.is_some() {
            let had_other = self.is_other;
            self.fills = true;
            self.mode = Mode::View;
            self.fill(window, cx);
            self.waits.focus(window, cx);
            if had_other {
                // Reload the newer saved note instead of showing the stale snapshot.
                self.settle(false, cx);
            } else {
                self.problem = None;
                cx.notify();
            }
        } else {
            self.gives_up(cx);
        }
    }

    fn ensure_preview(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(String, Entity<TextViewState>)> {
        let body = self.there.as_ref()?.body.as_str();
        if body.trim().is_empty() {
            return None;
        }
        let stale = self.preview.as_ref().is_none_or(|(text, _)| text != body);
        if stale {
            let text = body.to_owned();
            let md = cx.new(|cx| TextViewState::markdown(&text, cx).selectable(true));
            self.preview = Some((text, md));
        }
        self.preview.clone()
    }

    fn draft(&self, cx: &App) -> NoteDraft {
        NoteDraft {
            name: self.name.read(cx).value().to_string(),
            description: self.description.read(cx).value().to_string(),
            is_rule: self.is_rule,
            body: self.body.read(cx).value().to_string(),
        }
    }

    pub fn is_changed(&self, cx: &App) -> bool {
        self.draft(cx) != self.filled
    }

    /// What is written in it, to tell it from what is written there later.
    pub fn written(&self, cx: &App) -> String {
        let draft = self.draft(cx);
        let rule = if draft.is_rule { "rule" } else { "" };
        [&draft.name, &draft.description, rule, &draft.body].join("\n")
    }

    pub fn name(&self, cx: &App) -> String {
        self.name.read(cx).value().to_string()
    }

    pub fn say(&mut self, words: &'static str, cx: &mut Context<Self>) {
        if self.is_changed(cx) {
            self.mode = Mode::Edit;
        }
        self.problem = Some(words.into());
        cx.notify();
    }

    /// The list came again, with this in it or not.
    pub fn hears(&mut self, note: Option<NoteInfo>, cx: &mut Context<Self>) {
        let is_newer = match (&note, &self.there) {
            (Some(note), Some(there)) => *note != there.note,
            // The engine was away when it was asked for.
            (Some(_), None) => true,
            (None, _) => false,
        };
        self.is_gone = note.is_none() && self.there.is_some();
        if is_newer && !self.is_busy {
            self.read(cx);
        }
    }

    /// What the engine has now goes into the fields.
    fn shows(&mut self, there: There) {
        self.there = Some(there);
        self.fills = true;
        self.is_other = false;
    }

    /// It was read again. What the person has before them doesn't change under their eyes, whether they wrote in it or not: they may be about
    /// to make it their rule. They are told.
    fn take(&mut self, there: There) {
        let Some(old) = &self.there else {
            self.shows(there);
            return;
        };
        if old.text != there.text {
            let who = there.note.by.as_deref().map(by);
            let who = who.unwrap_or_else(|| "Somebody".into());
            self.problem = Some(format!("{who} saved it meanwhile").into());
            self.is_other = true;
        } else {
            self.there = Some(there);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let project_id = self.project.clone();
        self.ask(
            Request::ReadNote { project_id, file },
            cx,
            |this, there, _| this.take(there),
        );
    }

    fn ask(
        &mut self,
        request: Request,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, There, &mut Context<Self>) + 'static,
    ) {
        self.is_busy = true;
        self.problem = None;
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            this.is_busy = false;
            match answer {
                Ok(Response::Note {
                    note,
                    text,
                    body,
                    versions,
                }) => {
                    let there = There {
                        note,
                        text,
                        body,
                        versions,
                    };
                    then(this, there, cx);
                }
                Ok(_) => {}
                Err(err) => this.failed(err, cx),
            }
            cx.notify();
        });
        cx.notify();
    }

    fn failed(&mut self, err: ErrorBody, cx: &mut Context<Self>) {
        self.problem = Some(err.message.into());
        // It may be too long, or have a name that another one has. Or somebody else saved it, which its words tell.
        let (Some(_), Some(file)) = (&self.there, &self.file) else {
            return;
        };
        if err.code != ErrorCode::Conflict {
            return;
        }
        let request = Request::ReadNote {
            project_id: self.project.clone(),
            file: file.clone(),
        };
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            if let (Ok(Response::Note { text, .. }), Some(there)) = (answer, &this.there) {
                this.is_other = !this.is_busy && text != there.text;
                cx.notify();
            }
        });
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        // The person hears of that before theirs is written down: maybe it shouldn't be there any more. Then it is a new one.
        if std::mem::take(&mut self.is_gone) {
            self.there = None;
            self.file = None;
            self.is_other = false;
            self.say(GONE, cx);
            return;
        }
        let over = self.there.as_ref().map(|there| NoteSeen {
            file: there.note.file.clone(),
            text: there.text.clone(),
        });
        let sent = self.draft(cx);
        let request = Request::SaveNote {
            project_id: self.project.clone(),
            draft: sent.clone(),
            over,
        };
        self.is_other = false;
        self.ask(request, cx, |this, there, cx| {
            if this.draft(cx) == sent {
                cx.emit(NoteEvent::Left { is_saved: true });
                return;
            }
            // More was written meanwhile, which isn't saved yet. (A line that came from the text is another one now.)
            this.fills_line = there.note.description != sent.description
                && this.draft(cx).description == sent.description;
            let file = there.note.file.clone();
            if this.file.as_ref() != Some(&file) {
                cx.emit(NoteEvent::Named { file: file.clone() });
            }
            this.file = Some(file);
            this.there = Some(there);
            this.is_gone = false;
            this.filled = sent;
        });
    }

    /// The person saw that somebody else saved it. Theirs goes over that, or goes.
    fn settle(&mut self, keeps_mine: bool, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        let Some(file) = self.file.clone() else {
            return;
        };
        let project_id = self.project.clone();
        // Keep `is_other` intact until the read succeeds so a failed reload preserves "Show the New One".
        let had = self.draft(cx);
        self.ask(
            Request::ReadNote { project_id, file },
            cx,
            move |this, there, cx| {
                if keeps_mine {
                    this.there = Some(there);
                    this.is_gone = false;
                    this.save(cx);
                } else if this.draft(cx) == had {
                    this.shows(there);
                } else {
                    this.take(there);
                }
            },
        );
    }

    fn put_back(&mut self, version: String, cx: &mut Context<Self>) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let request = Request::RestoreNote {
            project_id: self.project.clone(),
            file,
            version,
        };
        self.ask(request, cx, |this, there, cx| {
            // (They may have written in it since.)
            if this.is_changed(cx) {
                this.take(there);
            } else {
                this.shows(there);
            }
        });
    }

    /// What was written in it goes.
    fn gives_up(&mut self, cx: &mut Context<Self>) {
        cx.emit(NoteEvent::Left { is_saved: true });
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        let is_saved = !self.is_changed(cx);
        cx.emit(NoteEvent::Left { is_saved });
    }

    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(there) = &self.there else {
            return;
        };
        if std::mem::take(&mut self.fills_line) && !self.fills {
            let line = there.note.description.clone();
            (self.description).update(cx, |field, cx| field.set_value(line, window, cx));
            self.filled.description = self.draft(cx).description;
            return;
        }
        if !std::mem::take(&mut self.fills) {
            return;
        }
        let (note, body) = (there.note.clone(), there.body.clone());
        self.is_rule = note.is_rule;
        let (name, description) = (note.name, note.description);
        (self.name).update(cx, |field, cx| field.set_value(name, window, cx));
        (self.description).update(cx, |field, cx| field.set_value(description, window, cx));
        (self.body).update(cx, |field, cx| field.set_value(body, window, cx));
        // As the fields have it: they may write a line's end their own way.
        self.filled = self.draft(cx);
        if self.mode == Mode::Edit && self.waits.is_focused(window) {
            self.body.update(cx, |body, cx| body.focus(window, cx));
        }
    }

    fn versions(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let versions = self.there.as_ref()?.versions.clone();
        if versions.is_empty() {
            return None;
        }
        let form = cx.weak_entity();
        let button = buttons::glyph("note-versions")
            .icon(IconName::Clock)
            .small()
            // One that is put back takes the place of what is there.
            .disabled(self.is_busy || self.is_changed(cx))
            .tip("Earlier versions");
        Some(button.dropdown_menu(move |mut menu, _, _| {
            for version in &versions {
                let when = crate::settings::web::ago(version.at_ms);
                let (form, id) = (form.clone(), version.id.clone());
                let item = PopupMenuItem::new(format!("{} · {when}", by(&version.by)));
                menu = menu.item(item.on_click(move |_, _, cx| {
                    let id = id.clone();
                    _ = form.update(cx, |form, cx| form.put_back(id, cx));
                }));
            }
            menu
        }))
    }
}

/// Who saved it, as the person reads it.
fn by(who: &str) -> String {
    match who {
        "the person" => "You".into(),
        who => crate::command_text::words_on_a_line(who, 80),
    }
}

impl Render for NoteForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fill(window, cx);
        let p = Palette::of(cx);
        let is_changed = self.is_changed(cx);
        // Nothing can be written before what it says is there.
        let is_here = self.file.is_none() || self.there.is_some();
        let saved = self.there.as_ref().map(|there| {
            let who = there.note.by.as_deref().map(by);
            let when = there.note.at_ms.map(crate::settings::web::ago);
            let parts = [who, when].into_iter().flatten();
            parts.collect::<Vec<_>>().join(" · ")
        });
        let named = |name: &'static str, button: Button| {
            #[cfg(all(test, feature = "test-support"))]
            let button = gpui_kit::InteractiveElement::debug_selector(button, move || name.into());
            #[cfg(not(all(test, feature = "test-support")))]
            let _ = name;
            button.cursor_pointer().small()
        };
        let title = if self.file.is_none() {
            "New note"
        } else {
            "Note"
        };
        let is_viewing = is_here && self.mode == Mode::View;
        let edit_button = is_viewing.then(|| {
            named("edit note", buttons::soft("edit-note").on_row())
                .label("Edit")
                .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx)))
        });
        let top = h_flex()
            .h(px(44.))
            .flex_none()
            .gap(px(6.))
            .items_center()
            .child(
                named("leave note", buttons::glyph("leave-note"))
                    .accessibility_label("Back")
                    .icon(IconName::ArrowLeft)
                    .on_click(cx.listener(|this, _, _, cx| this.leave(cx))),
            )
            .child(
                div()
                    .id("title")
                    .heads(title, 2)
                    .flex_none()
                    .text_size(px(15.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_right()
                    .text_color(p.muted_foreground)
                    .children(saved),
            )
            .children(self.versions(cx))
            .children(edit_button);
        let problem = self.problem.clone().map(|problem| {
            v_flex()
                .flex_none()
                .gap_2()
                .py_2()
                .text_sm()
                .child(div().text_color(p.danger).child(problem))
                .when(self.is_other, |d| {
                    d.child(
                        h_flex()
                            .gap_2()
                            .children(is_changed.then(|| {
                                named("keep mine", buttons::soft("keep-mine").on_row())
                                    .label("Save Mine")
                                    .on_click(cx.listener(|this, _, _, cx| this.settle(true, cx)))
                            }))
                            .child(
                                named("take theirs", buttons::soft("take-theirs").on_row())
                                    .label("Show the New One")
                                    .on_click(cx.listener(|this, _, _, cx| this.settle(false, cx))),
                            ),
                    )
                })
        });
        let rule = h_flex()
            .min_h(px(40.))
            .flex_none()
            .gap(px(9.))
            .items_center()
            .text_sm()
            .child(
                Switch::new("note-rule")
                    .accessibility_label(RULE)
                    .cursor_pointer()
                    .small()
                    .checked(self.is_rule)
                    .on_click(cx.listener(|this, is_on: &bool, _, cx| {
                        this.is_rule = *is_on;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_w_0().child(RULE));
        let ends = h_flex()
            .h(px(48.))
            .flex_none()
            .gap(px(buttons::GAP))
            .items_center()
            .justify_end()
            .child(
                named("cancel note", buttons::soft("cancel-note").on_row())
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
            )
            .child(
                named("save note", buttons::main("save-note").on_row())
                    .label("Save")
                    .disabled(!is_changed || self.is_busy)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            );
        let preview = is_viewing.then(|| self.ensure_preview(cx)).flatten();
        let view_body = is_viewing.then(|| {
            let note = self.there.as_ref().map(|there| &there.note);
            let name = note
                .map(|note| crate::text::plain_summary(&note.name, 200))
                .unwrap_or_default();
            let is_rule = note.is_some_and(|note| note.is_rule);
            let desc = note
                .map(|note| crate::text::plain_summary(&note.description, 400))
                .unwrap_or_default();
            let first_line = self
                .there
                .as_ref()
                .map(|there| crate::text::plain_summary(&there.body, 400))
                .unwrap_or_default();
            let show_desc = !desc.is_empty() && !first_line.starts_with(&desc);
            let content = match preview {
                Some((raw, md)) => {
                    let said = crate::reader::words(
                        "note-body-said",
                        None,
                        &raw,
                        std::sync::Arc::new(|url, _, cx| crate::file_links::open_outside(url, cx)),
                    );
                    let md_inner =
                        crate::items::code_blocks(crate::text::view(&md).selectable(true), &p);
                    let md_content = div().w_full().min_w_0().child(md_inner);
                    #[cfg(all(test, feature = "test-support"))]
                    let md_content = {
                        let summary = crate::text::plain_summary(&raw, 400);
                        gpui_kit::InteractiveElement::debug_selector(md_content, move || {
                            format!("note body {summary}")
                        })
                    };
                    let md_box = div()
                        .relative()
                        .w_full()
                        .min_w_0()
                        .text_sm()
                        .children(said)
                        .child(md_content);
                    #[cfg(all(test, feature = "test-support"))]
                    let md_box = gpui_kit::InteractiveElement::debug_selector(md_box, || {
                        "note markdown".into()
                    });
                    md_box
                }
                None => div()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child("No content yet."),
            };
            let body = v_flex()
                .id("note-view-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pt(px(6.))
                .pb(px(14.))
                .gap(px(10.))
                .when(!name.is_empty() || is_rule, |d| {
                    d.child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .when(!name.is_empty(), |d| {
                                d.child(
                                    crate::ink::title(20.)
                                        .id("note-view-title")
                                        .heads(name.clone(), 3)
                                        .child(name),
                                )
                            })
                            .when(is_rule, |d| {
                                d.child(
                                    div()
                                        .px(px(7.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(p.muted)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.muted_foreground)
                                        .child("Rule"),
                                )
                            }),
                    )
                })
                .when(show_desc, |d| {
                    d.child(div().text_sm().text_color(p.muted_foreground).child(desc))
                })
                .child(content);
            #[cfg(all(test, feature = "test-support"))]
            let body =
                gpui_kit::InteractiveElement::debug_selector(body, || "what a note says".into());
            body
        });
        let says = div().flex_1().min_h_0();
        #[cfg(all(test, feature = "test-support"))]
        let says = gpui_kit::InteractiveElement::debug_selector(says, || "what a note says".into());
        v_flex()
            .key_context(super::KEY_CONTEXT)
            .when(!is_here || is_viewing, |d| d.track_focus(&self.waits))
            // (Return is a new line in the note, and is done with the other fields.)
            .capture_action(cx.listener(|this, enter: &Enter, window, cx| {
                if this.mode != Mode::Edit {
                    return;
                }
                let has_keys = |field: &Entity<InputState>| {
                    gpui_kit::Focusable::focus_handle(field.read(cx), cx).is_focused(window)
                };
                if enter.secondary || has_keys(&this.name) || has_keys(&this.description) {
                    cx.stop_propagation();
                    if this.is_changed(cx) && !this.is_other {
                        this.save(cx);
                    }
                }
            }))
            .size_full()
            .px(px(14.))
            .child(top)
            .children(problem)
            .children(view_body)
            .when(is_here && self.mode == Mode::Edit, |d| {
                d.child(Input::new(&self.name))
                    .child(Input::new(&self.description).mt(px(6.)))
                    .child(
                        says.pt(px(6.))
                            .child(Textarea::new(&self.body).h(gpui_kit::relative(1.))),
                    )
                    .child(rule)
                    .child(ends)
            })
    }
}
