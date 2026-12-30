// Changed for Aere Agents: new here.
//! What a project's agents made and know, in the whole window: its notes, its artifacts, and one of those beside the chat with the person's
//! comments. A stand-in answers for the engine.

use super::*;
use loft_protocol::{
    ArtifactCommentId, ArtifactId, ErrorBody, ErrorCode, NoteSeen, PageAction, PageId, PageInput,
    ProjectContext, ProjectSkill, Response, WorkFolder,
};
use std::{cell::RefCell, rc::Rc};

#[path = "card_tests.rs"]
mod card_tests;
#[path = "changes_tests.rs"]
mod changes_tests;
#[path = "design_tests.rs"]
mod design_tests;
#[path = "given_tests.rs"]
mod given_tests;
#[path = "market_tests.rs"]
mod market_tests;
#[path = "models_tests.rs"]
mod models_tests;
#[path = "shared_tests.rs"]
mod shared_tests;
#[path = "tools_tests.rs"]
mod tools_tests;

/// How the store knows the workspace it follows.
const WORKSPACE: u64 = 9;
const MADE: &str = "0c1d2e3f-0000-4000-8000-00000000000";

/// What the engine keeps, as much of it as the window asks for.
#[derive(Default)]
struct Kept {
    /// What a design's canvas has picked, and in hand.
    canvas: Vec<loft_protocol::CanvasSaid>,
    stops_checks: bool,
    /// Files and what they say, the one saved last at the end.
    notes: Vec<(String, String)>,
    gone: Vec<(String, String)>,
    /// Titles, versions.
    artifacts: Vec<(String, u32)>,
    /// What they are, where that isn't a page, and who made them, where that isn't t1.
    kinds: Vec<&'static str>,
    makers: Vec<&'static str>,
    /// A design's frames, and whether it is the house style.
    frames: Vec<&'static str>,
    is_style: bool,
    /// The slides that were played, each time, and whether the page is a new one each time, as the engine's.
    played: Vec<String>,
    is_new_each_time: bool,
    /// A slide has something of its own wherever it is pressed.
    takes_presses: bool,
    /// Who made its latest version, if not t1.
    latest_by: Option<&'static str>,
    /// What the page of the latest version said went wrong.
    page_errors: Vec<&'static str>,
    /// How often the list of all projects' was asked for.
    lists: usize,
    comments: Vec<Remark>,
    removed: Vec<Remark>,
    /// The connection is gone.
    is_away: bool,
    /// The browser that pictures artifacts didn't start.
    is_without_pictures: bool,
    /// A comment is refused.
    refuses: bool,
    is_deleted: bool,
    /// What a note said before (`v1`).
    earlier: Option<(String, String)>,
    /// How many times one was put back.
    versions: usize,
    /// Where its notes are on this computer.
    notes_folder: Option<String>,
    /// How often a note was saved.
    saves: i64,
    /// Who made the artifacts.
    maker: Option<&'static str>,
    /// What the person gave the project.
    context: ProjectContext,
    /// The skills that were removed.
    skills_gone: Vec<ProjectSkill>,
    tools_gone: Vec<loft_protocol::ProjectTool>,
    /// What comes of trying a tool.
    found: loft_protocol::ToolFound,
    /// Those the project works in, and those it did.
    folders: Vec<WorkFolder>,
    folders_gone: Vec<WorkFolder>,
    /// The marketplace, and the plugins that were removed.
    shop: market_tests::Shop,
    /// What the agents have in their own settings.
    shared: shared_tests::Shared,
    /// What it says is left to do after a change was undone or put back.
    left: Option<&'static str>,
    /// It knows nothing of what a project is given, or can't read any of it.
    is_without_context: bool,
    /// Every request but the lists.
    asked: Vec<Request>,
}

#[derive(Clone, Debug, PartialEq)]
struct Remark {
    id: String,
    body: String,
    is_sent: bool,
}

fn remark(body: &str) -> Remark {
    Remark {
        id: body.into(),
        body: body.into(),
        is_sent: false,
    }
}

fn read<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn made(n: usize) -> ArtifactId {
    ArtifactId(format!("{MADE}{n}"))
}

impl Kept {
    fn note(&self, file: &str) -> Option<Value> {
        let at = self.notes.iter().position(|(f, _)| f == file)?;
        let name = file.trim_end_matches(".md");
        // (Nobody described any: each has the line it starts with.)
        let line = &self.notes[at].1;
        Some(
            json!({"file": file, "name": name, "description": line, "bytes": 1, "by": "t1", "at_ms": at as i64 + 100 * self.saves}),
        )
    }

    fn overview(&self) -> Response {
        let notes: Vec<_> = self.notes.iter().map(|(file, _)| self.note(file)).collect();
        let gone: Vec<_> = (self.gone.iter())
            .map(|(file, _)| json!({"file": file, "version": {"id": "v", "at_ms": 0, "by": "t1"}}))
            .collect();
        let mut all = json!({"notes": notes, "gone": gone, "folder": self.notes_folder});
        if let Some((file, _)) = &self.earlier {
            let id = format!("v{}", self.versions + 1);
            all["earlier"] = json!({file: [{"id": id, "at_ms": 0, "by": "the person"}]});
        }
        read(json!({"kind": "notes", "notes": all}))
    }

    fn one(&self, file: &str) -> Response {
        let (_, text) = self.notes.iter().find(|(f, _)| f == file).unwrap();
        read(json!({
            "kind": "note", "note": self.note(file), "text": format!("head\n{text}"), "body": text, "versions": [],
        }))
    }

    fn artifact(&self, n: usize) -> Value {
        let (title, version) = &self.artifacts[n];
        json!({
            "id": made(n), "project_id": "p", "thread_id": self.maker.unwrap_or(HELPER), "handle": format!("a{n}"), "title": title,
            "kind": self.kinds.get(n).unwrap_or(&"page"), "by": self.makers.get(n).unwrap_or(&"t1"), "version": version,
            "created_at_ms": 0, "updated_at_ms": 0, "bytes": 1_000, "is_house_style": self.is_style,
        })
    }

    fn whole(&self, n: usize) -> Response {
        let versions: Vec<_> = (1..=self.artifacts[n].1)
            .rev()
            .map(|v| json!({"version": v, "by": self.latest_by.filter(|_| v == self.artifacts[n].1).unwrap_or("t1"), "bytes": 1, "at_ms": 0, "formats": ["html"]}))
            .collect();
        let comments: Vec<_> = (self.comments.iter())
            .map(|Remark { id, body, is_sent }| {
                json!({
                    "id": id, "version": 1, "place": "On the heading", "short_place": "On it", "body": body, "at_ms": 0,
                    "sent": is_sent.then(|| json!({"to": "t1", "at_ms": 0})),
                })
            })
            .collect();
        read(json!({
            "kind": "artifact", "artifact": self.artifact(n), "versions": versions, "comments": comments,
            "page_errors": self.page_errors,
        }))
    }

    fn answers(&mut self, request: &Request) -> Result<Response, ErrorBody> {
        if !matches!(
            request,
            Request::ListNotes { .. }
                | Request::ListArtifacts { .. }
                | Request::ListAllArtifacts
                | Request::ProjectContext { .. }
                | Request::ListAllowed { .. }
                | Request::LookAtFolder { .. }
                | Request::LookAtAgent { .. }
        ) {
            self.asked.push(request.clone());
        }
        if self.is_away {
            let away = "not connected to agentloftd";
            return Err(ErrorBody::new(ErrorCode::Internal, away));
        }
        let one = |id: &ArtifactId| id.0[MADE.len()..].parse::<usize>().unwrap();
        match request {
            Request::ListNotes { .. } => Ok(self.overview()),
            Request::ProjectContext { .. } if self.is_without_context => {
                Err(ErrorBody::new(ErrorCode::Unsupported, "it can't be read"))
            }
            Request::ProjectContext { .. } => Ok(self.given()),
            Request::LookAtFolder { path } => Ok(self.look_at(path)),
            Request::EditProject { folders, over, .. } => {
                self.works_in(folders.as_deref(), over.as_deref())
            }
            Request::ChangeProjectContext { change, .. } => {
                self.changes(change)?;
                Ok(self.given())
            }
            Request::SetChangeUndone { id, is_undone, .. } => {
                let mut changes = self.context.changes.iter_mut();
                changes.find(|it| it.id == *id).unwrap().is_undone = *is_undone;
                Ok(Response::ChangeSet {
                    left: self.left.map(str::to_owned),
                })
            }
            Request::CheckToolDraft { draft, .. } if draft.name.is_empty() => {
                Err(ErrorBody::new(ErrorCode::Conflict, "Give it a name."))
            }
            Request::CheckProjectTool { .. } if self.stops_checks => {
                Err(ErrorBody::new(ErrorCode::Stopped, "The check was stopped."))
            }
            Request::CheckToolDraft { .. }
            | Request::CheckProjectTool { .. }
            | Request::FinishToolSignIn { .. } => Ok(Response::ToolFound {
                found: self.found.clone(),
            }),
            Request::StartToolSignIn { .. } => Ok(Response::ToolSignInPage {
                url: "https://example.com/sign-in?state=1".into(),
            }),
            Request::StopToolSignIn { .. } | Request::StopToolCheck { .. } => Ok(Response::Ok),
            Request::FindPlugins { .. }
            | Request::LookAtPlugin { .. }
            | Request::StopLookingAtPlugin { .. }
            | Request::AddPlugin { .. }
            | Request::PluginIcon { .. }
            | Request::AddMarketplace { .. }
            | Request::RemoveMarketplace { .. }
            | Request::RestoreMarketplace { .. } => self.sells(request),
            Request::LookAtAgent { .. }
            | Request::AgentsTools { .. }
            | Request::MoveToolHere { .. }
            | Request::MoveToolBack { .. } => self.shares(request),
            Request::ReadNote { file, .. } => Ok(self.one(file)),
            Request::SaveNote { draft, over, .. } => {
                let file = format!("{}.md", draft.name);
                let old = self.notes.iter().find(|(f, _)| *f == file);
                let seen = over.as_ref().map(|over| over.text.clone());
                // (One that is gone is made anew.)
                if old.is_some() && old.map(|(_, text)| format!("head\n{text}")) != seen {
                    return Err(ErrorBody::new(
                        ErrorCode::Conflict,
                        "somebody else saved it",
                    ));
                }
                self.saves += 1;
                // (Over one of another name: it is called this now.)
                let was = over.as_ref().map(|over| over.file.clone());
                (self.notes).retain(|(f, _)| *f != file && Some(f) != was.as_ref());
                self.notes.push((file.clone(), draft.body.clone()));
                Ok(self.one(&file))
            }
            Request::DeleteNote { file, .. } => {
                let at = self.notes.iter().position(|(f, _)| f == file).unwrap();
                self.gone.push(self.notes.remove(at));
                Ok(self.overview())
            }
            // (What it said until now is a version then.)
            Request::RestoreNote { file, version, .. } if self.earlier.is_some() => {
                assert_eq!(*version, format!("v{}", self.versions + 1));
                self.versions += 1;
                let (_, text) = self.earlier.as_mut().unwrap();
                let note = self.notes.iter_mut().find(|(f, _)| f == file).unwrap();
                std::mem::swap(&mut note.1, text);
                Ok(self.one(file))
            }
            Request::RestoreNote { file, .. } => {
                let at = self.gone.iter().position(|(f, _)| f == file).unwrap();
                self.notes.push(self.gone.remove(at));
                Ok(self.one(file))
            }
            Request::ListAllowed { .. } => Ok(Response::Allowed {
                allowed: Vec::new(),
            }),
            Request::ForgetNotes { .. } => {
                self.notes.clear();
                self.gone.clear();
                Ok(self.overview())
            }
            Request::CopyArtifact { version, .. } => Ok(Response::ArtifactCopy {
                text: Some(format!("What v{version} says")),
                png: None,
            }),
            Request::DuplicateArtifact { artifact_id, .. } => {
                let name = format!("{} copy", self.artifacts[one(artifact_id)].0);
                self.artifacts.push((name, 1));
                Ok(self.whole(self.artifacts.len() - 1))
            }
            Request::ListArtifacts { .. } | Request::ListAllArtifacts => {
                self.lists += usize::from(matches!(request, Request::ListAllArtifacts));
                let all = if self.is_deleted {
                    0
                } else {
                    self.artifacts.len()
                };
                let all: Vec<_> = (0..all).map(|n| self.artifact(n)).collect();
                Ok(read(json!({"kind": "artifacts", "artifacts": all})))
            }
            Request::DeleteArtifact { .. } => {
                self.is_deleted = true;
                Ok(Response::Ok)
            }
            Request::RenameArtifact { artifact_id, title } => {
                self.artifacts[one(artifact_id)].0 = title.clone();
                Ok(self.whole(one(artifact_id)))
            }
            Request::RestoreArtifact { artifact_id } => {
                self.is_deleted = false;
                Ok(self.whole(one(artifact_id)))
            }
            Request::ReadArtifact { .. } if self.is_deleted => {
                Err(ErrorBody::new(ErrorCode::NotFound, "it was deleted"))
            }
            Request::ReadArtifact { artifact_id } => Ok(self.whole(one(artifact_id))),
            Request::ArtifactOpen {
                version,
                play,
                width,
                height,
                ..
            } => Ok(read(json!({"kind": "page", "page": {
                "id": match (version, play) {
                    (Some(version), None) => format!("page{version}"),
                    (Some(version), Some(file)) => {
                        self.played.push(file.clone());
                        match self.played.iter().filter(|one| *one == file).count() {
                            n if n > 1 && self.is_new_each_time => {
                                format!("play{version} {file} {n}")
                            }
                            _ => format!("play{version} {file}"),
                        }
                    }
                    (None, _) => "canvas".into(),
                }, "thread_id": "", "url": "", "title": "", "loading": false,
                "can_go_back": false, "can_go_forward": false, "width": width, "height": height, "scale": 1.0,
            }}))),
            Request::ArtifactAt { x, y, .. } => Ok(read(json!({"kind": "artifact_spot", "spot": {
                "anchor": {"at": [x, y]}, "place": "On the heading",
                "rects": [{"x": x - 20., "y": y - 10., "width": 40., "height": 20.}],
            }}))),
            Request::DesignFrames { .. } => {
                let frame = |name: &&str| json!({"name": name, "file": format!("{name}.html"), "width": 390});
                let frames: Vec<_> = self.frames.iter().map(frame).collect();
                Ok(read(json!({"kind": "design_frames", "frames": frames})))
            }
            Request::ArtifactCanvas {
                ask: loft_protocol::CanvasAsk::Say,
                ..
            } => Ok(Response::CanvasSaid {
                said: self.canvas.clone(),
            }),
            Request::ArtifactCanvas { .. }
            | Request::AskAboutArtifact { .. }
            | Request::SendMessage { .. } => Ok(Response::Ok),
            Request::BuildDesign { .. } => Ok(Response::Thread {
                thread: helper(json!({})),
            }),
            Request::ArtifactTakesPress { .. } => Ok(Response::TakesPress {
                is_it: self.takes_presses,
            }),
            // (Nobody waits for it.)
            Request::PageClose { .. } => Ok(Response::Ok),
            Request::SetHouseStyle { artifact_id, is_it } => {
                self.is_style = *is_it;
                Ok(self.whole(one(artifact_id)))
            }
            // (Nobody waits for what is said to these.)
            Request::PageInput { .. } | Request::PageResize { .. } => Ok(Response::Ok),
            Request::ArtifactPicture { .. } if self.is_without_pictures => {
                Err(ErrorBody::new(ErrorCode::Conflict, "not started"))
            }
            Request::ArtifactPicture { .. } => Err(ErrorBody::new(ErrorCode::Unsupported, "none")),
            Request::ArtifactPins { .. } => {
                let pin = |comment: &Remark| json!({"id": comment.id, "rect": {"x": 40., "y": 40., "width": 60., "height": 20.}});
                let pins: Vec<_> = self.comments.iter().map(pin).collect();
                Ok(read(json!({"kind": "artifact_pins", "pins": pins})))
            }
            Request::AddArtifactComment { .. } | Request::EditArtifactComment { .. }
                if self.refuses =>
            {
                Err(ErrorBody::new(ErrorCode::Conflict, "there is no room"))
            }
            Request::AddArtifactComment {
                artifact_id, body, ..
            } => {
                self.comments.push(remark(body));
                Ok(self.whole(one(artifact_id)))
            }
            Request::EditArtifactComment {
                artifact_id,
                comment_id,
                body,
            } => {
                let comment = self.comments.iter_mut().find(|c| c.id == comment_id.0);
                comment.unwrap().body = body.clone();
                Ok(self.whole(one(artifact_id)))
            }
            Request::RemoveArtifactComments {
                artifact_id,
                comment_ids,
            } => {
                let is_meant = |c: &mut Remark| comment_ids.iter().any(|id| id.0 == c.id);
                self.removed = self.comments.extract_if(.., is_meant).collect();
                Ok(self.whole(one(artifact_id)))
            }
            Request::RestoreArtifactComments {
                artifact_id,
                comment_ids,
            } => {
                let is_meant = |c: &mut Remark| comment_ids.iter().any(|id| id.0 == c.id);
                let back = self.removed.extract_if(.., is_meant);
                self.comments.extend(back);
                Ok(self.whole(one(artifact_id)))
            }
            Request::SendArtifactComments {
                artifact_id,
                comment_ids,
                ..
            } => {
                for comment in &mut self.comments {
                    comment.is_sent |= comment_ids.iter().any(|id| id.0 == comment.id);
                }
                Ok(self.whole(one(artifact_id)))
            }
            other => {
                let words = format!("nobody taught the stand-in {other:?}");
                Err(ErrorBody::new(ErrorCode::Unsupported, words))
            }
        }
    }
}

type Engine = Rc<RefCell<Kept>>;

impl Shown<'_> {
    /// A project with these, its page on the screen.
    fn has_made(&mut self, kept: Kept) -> Engine {
        let folders = kept.folders.clone();
        let engine = Rc::new(RefCell::new(kept));
        let answers = engine.clone();
        self.store.update(self.cx, |store, _| {
            store.ws_sub = Some(WORKSPACE);
            store.stand_in = Some(Rc::new(move |request| {
                answers.borrow_mut().answers(request)
            }));
        });
        self.has_project(3, vec![helper(json!({}))]);
        self.store.update(self.cx, |store, cx| {
            store.workspace.projects[0].folders = folders;
            cx.notify();
        });
        self.opens(COORDINATOR);
        self.plays(1_000);
        engine
    }

    fn hears_that(&mut self, event: loft_protocol::Event) {
        self.store.update(self.cx, |store, cx| {
            let seq = store.workspace.seq + 1;
            let event = EventEnvelope {
                seq,
                at_ms: 0,
                event,
            };
            let sub_id = WORKSPACE;
            store.on_client_event(ClientEvent::Event { sub_id, event }, cx);
        });
        self.draws();
    }

    /// By the menu of the Context tab.
    fn begins_a_note(&mut self) {
        self.clicks("add context");
        self.cx.simulate_keystrokes("down down down enter");
        self.draws();
    }

    /// An agent of the project saved a note.
    fn has_noted(&mut self) {
        self.hears_that(loft_protocol::Event::NotesChanged {
            project_id: loft_protocol::ProjectId("p".into()),
        });
    }

    /// What is in the page's place at the version.
    fn page(&self, version: u32) -> Entity<crate::panel::page::PageView> {
        self.page_of(&format!("page{version}"))
    }

    fn page_of(&self, id: &str) -> Entity<crate::panel::page::PageView> {
        let page = PageId(id.into());
        let shown = |store: &AppStore, _: &gpui::App| store.page_shown(&page);
        (self.store.read_with(self.cx, shown)).unwrap_or_else(|| panic!("nobody looks at {id}"))
    }

    /// An artifact of the project changed.
    fn has_changed(&mut self, n: usize, open_in: Option<&str>) {
        self.hears_that(loft_protocol::Event::ArtifactsChanged {
            project_id: loft_protocol::ProjectId("p".into()),
            artifact_id: made(n),
            open_in: open_in.map(id),
            by_itself: false,
        });
    }

    /// As the command of that name does.
    fn shows_all_artifacts(&mut self) {
        self.view.update_in(self.cx, |view, window, cx| {
            view.open_tab(crate::panel::Tab::Artifacts, window, cx)
        });
        self.draws();
    }

    /// As the button in the window's corner does.
    fn toggles_panel(&mut self) {
        self.view.update_in(self.cx, |view, window, cx| {
            view.toggle_panel(window, cx);
            cx.notify();
        });
        self.plays(1_000);
    }

    fn types(&mut self, words: &str) {
        self.cx.simulate_input(words);
        self.draws();
    }

    /// The page of that version shows something.
    fn pictures(&mut self, version: u32) {
        self.pictures_of(&format!("page{version}"));
    }

    fn pictures_of(&mut self, id: &str) {
        let view = self.page_of(id);
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        view.update(self.cx, |view, cx| {
            view.on_frame(1, 1, jpeg.into_inner(), cx)
        });
        self.draws();
    }

    /// How many artifacts without a tab are kept for what was begun on them.
    fn kept_unsaved(&mut self) -> usize {
        let panel = self.view.read_with(self.cx, |view, _| view.panel.clone());
        panel.read_with(self.cx, |panel, _| panel.kept_unsaved())
    }

    fn looks_at(&self, version: u32) -> bool {
        self.looks_at_page(&format!("page{version}"))
    }

    fn looks_at_page(&self, id: &str) -> bool {
        let page = PageId(id.into());
        self.store
            .read_with(self.cx, |store, _| store.page_shown(&page).is_some())
    }
}

fn asked(engine: &Engine) -> Vec<Request> {
    std::mem::take(&mut engine.borrow_mut().asked)
}

fn notes(names: &[&str]) -> Kept {
    let note = |name: &&str| (format!("{name}.md"), format!("About {name}"));
    Kept {
        notes: names.iter().map(note).collect(),
        ..Kept::default()
    }
}

fn artifacts(titles: &[&str]) -> Kept {
    Kept {
        artifacts: titles.iter().map(|title| ((*title).into(), 1)).collect(),
        ..Kept::default()
    }
}

#[gpui::test]
fn a_note_is_read_and_changed_in_its_place(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Older", "Newer"]));
    app.clicks("tab Context");
    let top = |app: &mut Shown, name| app.cx.debug_bounds(name).unwrap().top();
    assert!(top(&mut app, "note Newer") < top(&mut app, "note Older"));

    app.clicks("note Older");
    assert!(!app.sees("note Newer"), "it has the list's place");
    asked(&engine);
    app.clicks("save note");
    assert_eq!(asked(&engine), [], "nothing was changed");
    app.types("More ");
    app.clicks("save note");
    let Some(Request::SaveNote { draft, over, .. }) = asked(&engine).pop() else {
        panic!("it isn't saved");
    };
    assert_eq!(draft.body, "More About Older");
    let seen = NoteSeen {
        file: "Older.md".into(),
        text: "head\nAbout Older".into(),
    };
    assert_eq!(over, Some(seen));
    assert!(app.sees("note Newer"), "the list is back");
}

#[gpui::test]
fn a_line_from_the_text_is_never_sent_as_an_older_one(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One"]));
    app.clicks("tab Context");
    app.clicks("note One");
    app.types("My ");
    built::is_on_its_way();
    app.clicks("save note");
    app.types("own ");
    built::arrives();
    app.draws();
    asked(&engine);
    app.clicks("save note");
    let Some(Request::SaveNote { draft, .. }) = asked(&engine).pop() else {
        panic!("what was written meanwhile isn't saved");
    };
    assert_eq!(draft.body, "My own About One");
    assert_eq!(draft.description, "My About One");
}

#[gpui::test]
fn what_isnt_saved_stays_with_its_note(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One", "Two"]));
    app.clicks("tab Context");
    app.clicks("note One");
    app.types("My ");
    app.clicks("leave note");
    // Also while its agents save others, and with another tab in front.
    engine.borrow_mut().saves += 1;
    app.has_noted();
    app.clicks("tab Threads");
    app.clicks("tab Context");
    app.clicks("note One");
    app.clicks("save note");
    assert_eq!(engine.borrow().notes.last().unwrap().1, "My About One");
}

#[gpui::test]
fn a_note_somebody_else_saved_is_never_written_over_unseen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One"]));
    app.clicks("tab Context");
    app.clicks("note One");
    app.types("My ");
    engine.borrow_mut().notes[0].1 = "The agent's".into();
    engine.borrow_mut().saves += 1;
    app.has_noted();
    app.clicks("save note");
    assert_eq!(engine.borrow().notes[0].1, "The agent's");
    app.clicks("keep mine");
    assert_eq!(engine.borrow().notes[0].1, "My About One");
    assert!(app.sees("note One"));
}

#[gpui::test]
fn a_deleted_note_can_be_put_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One", "Two"]));
    app.clicks("tab Context");
    let deletes = |app: &mut Shown| {
        // (The last line of its menu.)
        app.clicks("options One");
        app.keys_and_waits("up enter");
        assert_eq!(engine.borrow().notes.len(), 1);
        assert!(!app.sees("note One"));
    };
    deletes(&mut app);
    app.clicks("undo delete note");
    app.has_noted();
    assert_eq!(engine.borrow().notes.len(), 2);
    app.settles();
    assert!(app.sees("note One"));
    // All that were deleted are one of agentloft's extras.
    deletes(&mut app);
    assert!(!app.sees("deleted notes"));
    app.has_extras(true);
    app.has_noted();
    app.settles();
    app.clicks("deleted notes");
    app.clicks("put back");
    assert_eq!(engine.borrow().notes.len(), 2);
}

#[gpui::test]
fn a_note_in_the_context_tab_has_its_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One"]));
    app.clicks("tab Context");
    // (Tab gets to the list, and the arrows go on in it.)
    let mut tabs = 0;
    while !app.sees("name field") {
        tabs += 1;
        assert!(tabs < 60, "the note is never reached");
        app.cx.simulate_keystrokes("tab");
        for _ in 0..4 {
            app.cx.simulate_keystrokes("down");
        }
        app.cx.simulate_keystrokes("f2");
        app.plays(200);
    }
    app.types("Uno");
    app.cx.simulate_keystrokes("enter");
    app.settles();
    assert_eq!(engine.borrow().notes[0].0, "Uno.md");
    assert!(app.sees("note Uno"));
}

#[gpui::test]
fn a_notes_menu_puts_back_what_it_said_and_renames_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = notes(&["One", "Two"]);
    kept.earlier = Some(("One.md".into(), "What it said".into()));
    kept.notes_folder = Some("/notes".into());
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    let does = |app: &mut Shown, keys: &str| {
        app.clicks_right("note One");
        app.cx.simulate_keystrokes(keys);
        app.plays(200);
    };
    // (By the pointer the other menu may open to the left.)
    does(&mut app, "down down left enter");
    assert_eq!(engine.borrow().notes[0].1, "What it said");
    app.settles();
    app.clicks("undo put back");
    app.settles();
    assert_eq!(engine.borrow().notes[0].1, "About One");
    assert!(!app.sees("undo put back"));

    // An agent writes in it while the person types its new name.
    does(&mut app, "down down down down enter");
    assert!(app.sees("name field"));
    engine.borrow_mut().notes[0].1 = "The agent’s words".into();
    app.types("Uno");
    app.cx.simulate_keystrokes("enter");
    app.settles();
    let has = ("Uno.md".to_owned(), "The agent’s words".to_owned());
    assert_eq!(engine.borrow().notes.last(), Some(&has));
    assert_eq!(engine.borrow().notes.len(), 2);
    assert!(app.sees("note Uno") && !app.sees("note One") && !app.sees("name field"));

    // Esc leaves it as it was.
    asked(&engine);
    app.clicks_right("note Two");
    app.cx.simulate_keystrokes("down down down enter");
    app.types("Dos");
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.sees("note Two") && asked(&engine).is_empty());

    app.clicks_right("note Two");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert!(!app.sees("note Two"));
}

#[gpui::test]
fn only_the_cards_on_the_screen_are_built_and_pictured(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let titles: Vec<String> = (0..10).map(|n| format!("Page {n}")).collect();
    let kept = artifacts(&titles.iter().map(String::as_str).collect::<Vec<_>>());
    app.cx.simulate_resize(size(px(1200.), px(400.)));
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    let pictured = |engine: &Engine| {
        let asked = asked(engine);
        let is_picture = |r: &&Request| matches!(r, Request::ArtifactPicture { .. });
        asked.iter().filter(is_picture).count()
    };
    let first = pictured(&engine);
    assert!((2..=6).contains(&first), "{first}");
    assert!(app.sees("artifact Page 0") && !app.sees("artifact Page 9"));
    app.draws();
    assert_eq!(pictured(&engine), 0, "a picture is asked for once");
    // A new version has a new picture.
    engine.borrow_mut().artifacts[0].1 = 2;
    app.has_changed(0, None);
    assert_eq!(pictured(&engine), 1);
}

#[gpui::test]
fn an_artifact_opens_beside_the_chat_and_follows_its_agent(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    assert!(app.sees("tab Prices"));
    assert!(app.looks_at(1));
    app.pictures(1);

    engine.borrow_mut().artifacts[0].1 = 2;
    app.has_changed(0, None);
    assert!(
        app.looks_at(1) && app.looks_at(2),
        "the old one stands until the new one is there"
    );
    app.pictures(2);
    assert!(!app.looks_at(1) && app.looks_at(2));
    // The one before, in this view alone.
    app.clicks("version press");
    app.pictures(1);
    assert!(app.looks_at(1) && !app.looks_at(2));
    engine.borrow_mut().artifacts[0].1 = 3;
    app.has_changed(0, None);
    assert!(!app.looks_at(3), "the person picked one");
}

#[gpui::test]
fn a_link_in_an_artifact_opens_only_after_the_person_read_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(artifacts(&["Prices"]));
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    app.pictures(1);
    let page = PageId("page1".into());
    let view = (app.store)
        .read_with(app.cx, |store, _| store.page_shown(&page))
        .unwrap();
    let press = |app: &mut Shown, target: &str| {
        let target = target.to_owned();
        view.update(app.cx, |view, cx| {
            view.on_action(PageAction::Open { target }, cx)
        });
        app.draws();
    };
    press(&mut app, "file:///etc/passwd");
    assert!(!app.sees("open link"));
    press(&mut app, "https://a.example/x");
    assert_eq!(app.cx.opened_url(), None);
    // A press that was meant for the page does nothing.
    app.clicks("open link");
    assert_eq!(app.cx.opened_url(), None);
    app.plays(1_000);
    app.clicks("open link");
    assert_eq!(app.cx.opened_url().as_deref(), Some("https://a.example/x"));
    assert!(!app.sees("open link"));
}

#[gpui::test]
fn a_comment_is_made_on_the_page_without_the_page_knowing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    app.pictures(1);
    asked(&engine);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Bigger");
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments, [remark("Bigger")]);
    // (A press that was meant for what stood there before does nothing.)
    app.clicks("send comments");
    assert!(!engine.borrow().comments[0].is_sent);
    app.plays(1_000);
    app.clicks("send comments");
    let asked = asked(&engine);
    assert!(!asked.iter().any(is_heard), "{asked:?}");
    let sent = asked.iter().find_map(|r| match r {
        Request::SendArtifactComments {
            comment_ids, to, ..
        } => Some((comment_ids.clone(), to.clone())),
        _ => None,
    });
    let bigger = ArtifactCommentId("Bigger".into());
    assert_eq!(sent, Some((vec![bigger], Some(id(HELPER)))));
    assert!(!app.sees("send comments"));
}

/// The page learned of a press or a key.
fn is_heard(r: &Request) -> bool {
    matches!(r, Request::PageInput { input, .. } if !matches!(input, PageInput::Wheel { .. }))
}

/// One artifact beside the chat, its page on the screen.
fn opened<'a>(cx: &'a mut TestAppContext, comments: &[&str]) -> (Shown<'a>, Engine) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Prices"]);
    kept.comments = comments.iter().map(|body| remark(body)).collect();
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    app.pictures(1);
    app.plays(1_000);
    asked(&engine);
    (app, engine)
}

#[gpui::test]
fn the_page_gets_presses_and_keys_only_while_nobody_comments(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("artifact page");
    app.cx.simulate_keystrokes("a");
    let heard = asked(&engine);
    let is_key = |r: &Request| {
        matches!(
            r,
            Request::PageInput {
                input: PageInput::Key { down: true, .. },
                ..
            }
        )
    };
    let is_press = |r: &Request| {
        let input = match r {
            Request::PageInput { input, .. } => input,
            _ => return false,
        };
        matches!(
            input,
            PageInput::Mouse {
                action: loft_protocol::PageMouse::Down,
                ..
            }
        )
    };
    assert!(
        heard.iter().any(is_press) && heard.iter().any(is_key),
        "{heard:?}"
    );
    app.clicks("comment");
    asked(&engine);
    // With and without a comment begun.
    app.cx.simulate_keystrokes("b enter");
    app.clicks("comment layer");
    app.types("Bigger");
    app.clicks("comment layer");
    app.cx.simulate_keystrokes("c");
    let heard = asked(&engine);
    assert!(!heard.iter().any(is_heard), "{heard:?}");
    // And again when they are done.
    app.clicks("comment");
    app.clicks("artifact page");
    assert!(asked(&engine).iter().any(is_press));
}

#[gpui::test]
fn a_press_on_a_pin_isnt_one_on_the_page(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &["Bigger"]);
    app.clicks("pin 1");
    assert!(app.sees("keep comment"), "it can be changed");
    let asked = asked(&engine);
    assert!(!asked.iter().any(is_heard), "{asked:?}");
}

#[gpui::test]
fn a_comment_that_is_being_changed_stays_when_another_is_pressed(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &["One", "Two"]);
    app.clicks("comment 1");
    app.types(" mine");
    app.clicks("comment 2");
    app.clicks("comment");
    app.clicks("comment layer");
    asked(&engine);
    app.clicks("keep comment");
    let said = |engine: &Engine| {
        let comments = &engine.borrow().comments;
        let said = comments.iter().map(|c| (c.id.clone(), c.body.clone()));
        said.collect::<Vec<_>>()
    };
    let two = ("Two".to_owned(), "Two".to_owned());
    assert_eq!(said(&engine), [("One".into(), "One mine".into()), two]);
}

#[gpui::test]
fn comments_go_to_the_coordinator_when_who_made_it_is_away(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Prices"]);
    kept.comments = vec![remark("Bigger")];
    kept.maker = Some("gone");
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    app.pictures(1);
    app.plays(1_000);
    app.clicks("send comments");
    let to = asked(&engine).into_iter().find_map(|r| match r {
        Request::SendArtifactComments { to, .. } => to,
        _ => None,
    });
    assert_eq!(to, Some(id(COORDINATOR)));
}

#[gpui::test]
fn a_page_that_ends_is_opened_again_but_not_for_ever(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    let is_open = |r: &Request| matches!(r, Request::ArtifactOpen { .. });
    let mut ends_after = |ms: u64| {
        app.waits(ms);
        let page = app.page(1);
        page.update(app.cx, |view, cx| view.on_closed("it ended".into(), cx));
        app.draws();
        app.draws();
        let is_again = asked(&engine).iter().any(is_open);
        if is_again {
            app.pictures(1);
        }
        is_again
    };
    assert!((0..3).all(|_| ends_after(11_000)));
    assert!(!ends_after(11_000));
}

#[gpui::test]
fn a_page_that_ends_as_soon_as_it_is_there_isnt_opened_again(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    let page = app.page(1);
    page.update(app.cx, |view, cx| view.on_closed("it ended".into(), cx));
    app.draws();
    app.draws();
    let is_open = |r: &Request| matches!(r, Request::ArtifactOpen { .. });
    assert!(!asked(&engine).iter().any(is_open));
}

#[gpui::test]
fn one_artifact_beside_two_chats_is_the_same(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    for (chat, n) in [("one", 3), ("two", 4)] {
        app.gets(chat, n);
        app.opens(chat);
        app.plays(1_000);
        app.store.update(app.cx, |_, cx| {
            cx.emit(StoreEvent::OpenArtifact {
                artifact_id: made(0),
            })
        });
        app.plays(1_000);
        assert!(app.sees("tab Prices"), "{chat}");
    }
    let is_open = |r: &&Request| matches!(r, Request::ArtifactOpen { .. });
    assert_eq!(asked(&engine).iter().filter(is_open).count(), 1);
}

#[gpui::test]
fn a_comment_goes_to_the_version_it_was_made_on(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Bigger");
    engine.borrow_mut().artifacts[0].1 = 2;
    app.has_changed(0, None);
    app.pictures(2);
    let made_on = |engine: &Engine| {
        asked(engine).into_iter().find_map(|r| match r {
            Request::AddArtifactComment { version, body, .. } => Some((version, body)),
            _ => None,
        })
    };
    app.clicks("keep comment");
    assert_eq!(made_on(&engine), Some((1, "Bigger".into())));
    // Words that go along to another place are about that one.
    app.clicks("comment layer");
    app.types("Blue");
    engine.borrow_mut().artifacts[0].1 = 3;
    app.has_changed(0, None);
    app.pictures(3);
    app.clicks("comment layer");
    app.clicks("keep comment");
    assert_eq!(made_on(&engine), Some((3, "Blue".into())));
}

#[gpui::test]
fn what_the_engine_refuses_stays_to_be_saved_again(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Bigger");
    engine.borrow_mut().refuses = true;
    app.clicks("keep comment");
    engine.borrow_mut().refuses = false;
    engine.borrow_mut().is_away = true;
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments, []);
    engine.borrow_mut().is_away = false;
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments, [remark("Bigger")]);
    assert!(!app.sees("keep comment"));
}

#[gpui::test]
fn a_comment_longer_than_the_engine_keeps_isnt_cut(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types(&"x".repeat(2_001));
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments, []);
    app.cx.simulate_keystrokes("backspace");
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments[0].body.len(), 2_000);
}

#[gpui::test]
fn a_begun_comment_is_there_when_its_artifact_is_opened_again(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Bigger");
    app.hovers("tab Prices");
    app.clicks("close tab Prices");
    app.plays(1_000);
    assert!(!app.sees("tab Prices") && !app.looks_at(1));
    app.clicks("artifact Prices");
    app.pictures(1);
    // It is saved while the tab goes: then nothing of it is kept.
    built::is_on_its_way();
    app.clicks("keep comment");
    app.hovers("tab Prices");
    app.clicks("close tab Prices");
    assert_eq!(app.kept_unsaved(), 1);
    built::arrives();
    app.draws();
    assert_eq!(engine.borrow().comments, [remark("Bigger")]);
    assert_eq!(app.kept_unsaved(), 0);
}

#[gpui::test]
fn what_is_typed_while_it_is_saved_stays(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Bigger");
    built::is_on_its_way();
    app.clicks("keep comment");
    app.clicks("comment text");
    app.cx.simulate_keystrokes("end");
    app.types(" and blue");
    built::arrives();
    app.draws();
    app.clicks("keep comment");
    let said = engine.borrow().comments.clone();
    assert_eq!(said.len(), 1, "it is the same comment: {said:?}");
    assert_eq!(said[0].body, "Bigger and blue");
}

#[gpui::test]
fn a_place_on_a_version_that_is_gone_isnt_commented(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    app.hovers("comment layer");
    built::is_on_its_way();
    app.clicks("comment layer");
    built::but_no_more();
    engine.borrow_mut().artifacts[0].1 = 2;
    app.has_changed(0, None);
    app.pictures(2);
    built::arrives();
    app.draws();
    assert!(!app.sees("keep comment"));
}

#[gpui::test]
fn a_picture_that_didnt_come_is_asked_for_once_more(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    engine.borrow_mut().is_without_pictures = true;
    engine.borrow_mut().artifacts[0].1 = 2;
    app.shows_all_artifacts();
    asked(&engine);
    app.has_changed(0, None);
    let count = |app: &mut Shown, ms| {
        app.waits(ms);
        app.draws();
        let is_picture = |r: &&Request| matches!(r, Request::ArtifactPicture { .. });
        asked(&engine).iter().filter(is_picture).count()
    };
    assert_eq!(count(&mut app, 1_000), 1);
    assert_eq!(count(&mut app, 10_000), 1);
    assert_eq!(count(&mut app, 60_000), 0);
}

#[gpui::test]
fn a_new_note_that_was_left_is_in_the_list(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One"]));
    app.clicks("tab Context");
    app.begins_a_note();
    app.types("Mine");
    app.clicks("leave note");
    app.clicks("note New note");
    app.clicks("save note");
    app.has_noted();
    assert!(app.sees("note Mine") && !app.sees("note New note"));
    assert_eq!(engine.borrow().notes.len(), 2);
}

#[gpui::test]
fn a_note_that_couldnt_be_read_is_read_when_the_engine_is_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One"]));
    app.clicks("tab Context");
    engine.borrow_mut().is_away = true;
    app.clicks("note One");
    assert!(!app.sees("what a note says"));
    engine.borrow_mut().is_away = false;
    app.has_noted();
    assert!(app.sees("what a note says"));
}

#[gpui::test]
fn the_notes_keep_their_places_under_the_pointer(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Older", "Newer"]));
    app.clicks("tab Context");
    let place = |app: &mut Shown| app.cx.debug_bounds("note Older").unwrap().top();
    // (Also when a note was open there before.)
    app.clicks("note Older");
    app.clicks("leave note");
    let before = place(&mut app);
    app.hovers("note Older");
    // An agent saves the other, and then this one.
    engine.borrow_mut().notes.reverse();
    engine.borrow_mut().saves += 1;
    app.has_noted();
    assert_eq!(place(&mut app), before);
    app.leaves_the_list();
    assert!(place(&mut app) < before);
}

#[gpui::test]
fn a_key_pressed_in_an_artifact_or_a_note_answers_no_request(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Prices"]);
    kept.notes = notes(&["One"]).notes;
    app.has_made(kept);
    app.asks(COORDINATOR, "r");
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    app.pictures(1);
    app.waits(5_000);
    let is_silent = |app: &mut Shown| {
        for keys in [
            "secondary-enter",
            "secondary-shift-enter",
            "secondary-shift-backspace",
        ] {
            app.cx.simulate_keystrokes(keys);
        }
        assert_eq!(app.answered(COORDINATOR), 0);
    };
    app.clicks("artifact page");
    is_silent(&mut app);
    app.clicks("comment");
    is_silent(&mut app);
    app.clicks("comment layer");
    app.types("Bigger");
    is_silent(&mut app);
    // (Its name has the keys at first.)
    app.clicks("tab Context");
    app.begins_a_note();
    app.types("Mine");
    is_silent(&mut app);
    app.waits(5_000);
    assert_eq!(app.allows(COORDINATOR, 1), 1);
}

#[gpui::test]
fn what_was_removed_can_be_had_back_once_the_engine_is_back(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &["Bigger", "Blue"]);
    app.clicks("comment 1");
    app.types(" please");
    app.clicks("remove comment 1");
    app.plays(1_000);
    engine.borrow_mut().is_away = true;
    app.clicks("undo comments");
    assert_eq!(engine.borrow().comments, [remark("Blue")]);
    engine.borrow_mut().is_away = false;
    // Words begun meanwhile aren't given up for those.
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("New");
    app.clicks("undo comments");
    assert_eq!(engine.borrow().comments, [remark("Blue")]);
    app.clicks("keep comment");
    app.plays(1_000);
    app.clicks("undo comments");
    app.clicks("keep comment");
    let mut said: Vec<_> = engine
        .borrow()
        .comments
        .iter()
        .map(|c| c.body.clone())
        .collect();
    said.sort();
    assert_eq!(said, ["Bigger please", "Blue", "New"]);
}

#[gpui::test]
fn a_picture_under_a_thread_has_its_artifacts_menu(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    // (Its place is there as long as one may still come.)
    let kept = Kept {
        is_without_pictures: true,
        ..artifacts(&["Prices"])
    };
    let engine = app.has_made(kept);
    app.clicks_right("small Prices");
    // (Its last line.)
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert!(engine.borrow().is_deleted);
}

#[gpui::test]
fn a_deleted_artifact_can_be_had_back_once_the_engine_is_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    app.shows_all_artifacts();
    let store = app.store.clone();
    (app.cx).update(|_, cx| crate::project::made::delete(&store, made(0), "Prices".into(), cx));
    app.draws();
    assert!(engine.borrow().is_deleted);
    engine.borrow_mut().is_away = true;
    app.clicks("undo delete");
    app.plays(2_000);
    engine.borrow_mut().is_away = false;
    app.clicks("undo delete");
    assert!(!engine.borrow().is_deleted);
    app.plays(2_000);
    assert!(!app.sees("undo delete"));
}

#[gpui::test]
fn two_pins_on_one_place_can_both_be_pressed(cx: &mut TestAppContext) {
    // (The stand-in puts them all on one.)
    let (mut app, engine) = opened(cx, &["Bigger", "Blue", "Round"]);
    let at = |app: &mut Shown, pin| app.cx.debug_bounds(pin).unwrap();
    let pins = ["pin 1", "pin 2", "pin 3"].map(|pin| at(&mut app, pin));
    assert!(!pins[0].intersects(&pins[1]) && !pins[1].intersects(&pins[2]));
    app.clicks("pin 1");
    // What is typed goes on after what it says.
    app.types(" still");
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments[0].body, "Bigger still");
}

#[gpui::test]
fn comments_are_sent_once(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &["Bigger"]);
    built::is_on_its_way();
    app.clicks("send comments");
    app.clicks("send comments");
    built::arrives();
    app.draws();
    let is_sent = |r: &&Request| matches!(r, Request::SendArtifactComments { .. });
    assert_eq!(asked(&engine).iter().filter(is_sent).count(), 1);
}

#[gpui::test]
fn who_marks_words_may_let_go_outside_the_page(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("comment");
    let from = app.hovers("comment layer");
    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    app.cx.simulate_mouse_down(from, button, modifiers);
    let out = gpui::point(px(5.), px(5.));
    app.cx.simulate_mouse_move(out, button, modifiers);
    app.cx.simulate_mouse_up(out, button, modifiers);
    app.draws();
    assert!(app.sees("keep comment"));
    let is_marked = |r: &Request| matches!(r, Request::ArtifactAt { to: Some(_), .. });
    assert!(asked(&engine).iter().any(is_marked));
}

#[gpui::test]
fn an_agent_doesnt_open_again_what_the_person_closed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(artifacts(&["Prices"]));
    app.gets("plain", 3);
    app.opens("plain");
    app.plays(1_000);
    app.has_changed(0, Some("plain"));
    app.plays(1_000);
    assert!(app.sees("tab Prices"));
    app.toggles_panel();
    assert!(!app.sees("tab Prices"));
    app.has_changed(0, Some("plain"));
    app.plays(1_000);
    assert!(!app.sees("tab Prices"));
}

#[gpui::test]
fn a_note_never_changes_under_the_persons_eyes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["One"]));
    app.clicks("tab Context");
    app.clicks("note One");
    let is_saved = |app: &mut Shown, words: &str| {
        let mut engine = engine.borrow_mut();
        engine.notes[0].1 = words.into();
        engine.saves += 1;
        drop(engine);
        app.has_noted();
    };
    // They only read it, and are told, before they make something else their rule.
    is_saved(&mut app, "Second");
    assert!(app.sees("take theirs") && !app.sees("keep mine"));
    app.clicks("take theirs");
    assert!(!app.sees("take theirs"));
    app.types("My ");
    is_saved(&mut app, "Third");
    assert!(app.sees("keep mine"), "they are told");
    app.clicks("keep mine");
    let said = engine.borrow().notes[0].1.clone();
    assert!(said.contains("My ") && said.contains("Second"), "{said}");
}

#[gpui::test]
fn removed_comments_come_back(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &["Bigger", "Blue"]);
    app.clicks("comment 1");
    app.types(" please");
    app.clicks("remove comment 1");
    assert_eq!(engine.borrow().comments, [remark("Blue")]);
    assert!(!app.sees("comment 2") && !app.sees("keep comment"));
    app.plays(1_000);
    app.clicks("undo comments");
    assert_eq!(engine.borrow().comments.len(), 2);
    // What wasn't saved of it is there too.
    app.clicks("keep comment");
    let comments = engine.borrow().comments.clone();
    let bigger = comments.iter().find(|c| c.id == "Bigger").unwrap();
    assert_eq!(bigger.body, "Bigger please");
}

#[gpui::test]
fn a_deleted_artifact_says_so_and_comes_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    app.shows_all_artifacts();
    app.clicks("artifact Prices");
    app.pictures(1);
    engine.borrow_mut().is_deleted = true;
    app.has_changed(0, None);
    assert!(!app.looks_at(1));
    app.clicks("put back");
    assert!(!engine.borrow().is_deleted);
    assert!(app.looks_at(1));
}

#[gpui::test]
fn an_agent_opens_one_only_where_nothing_else_is(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(artifacts(&["Prices"]));
    // The project's threads are beside its own chat.
    app.has_changed(0, Some(COORDINATOR));
    assert!(!app.sees("tab Prices"));
    app.gets("plain", 3);
    app.opens("plain");
    app.plays(1_000);
    app.has_changed(0, Some(COORDINATOR));
    assert!(!app.sees("tab Prices"), "another chat shows");
    app.has_changed(0, Some("plain"));
    app.plays(1_000);
    assert!(app.sees("tab Prices"));
}

#[gpui::test]
fn a_card_in_the_chat_opens_what_was_made(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(artifacts(&["Prices"]));
    let card = json!({"artifact": {"_0": {
        "state": "saved", "artifact": made(0).0.to_uppercase(), "handle": "a0", "title": "Prices", "kind": "page",
        "version": 1, "by": "t1", "note": "", "isFromThread": true,
    }}});
    app.gets_card(super::card(card));
    app.draws();
    app.clicks("artifact card");
    assert!(app.looks_at(1));
}

/// A card of the first artifact, as the engine puts it into the chat.
fn card_that(state: &str, more: Value) -> loft_protocol::Item {
    let mut card = json!({
        "state": state, "artifact": made(0).0.to_uppercase(), "handle": "a0", "title": "Prices", "kind": "page",
        "version": 1, "by": "t1", "note": "", "isFromThread": true,
    });
    for (name, value) in more.as_object().unwrap() {
        card[name] = value.clone();
    }
    super::card(json!({"artifact": {"_0": card}}))
}

#[gpui::test]
fn all_artifacts_have_a_page_of_their_own(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices", "Launch plan"]));
    engine.borrow_mut().kinds = vec!["page", "doc"];
    app.clicks("all artifacts");
    assert!(app.sees("artifact Prices") && app.sees("artifact Launch plan"));
    app.clicks("search artifacts");
    app.types("launch");
    assert!(!app.sees("artifact Prices") && app.sees("artifact Launch plan"));
    app.types("nothing like it");
    assert!(app.sees("no artifact matches"));
    // Esc empties the search first.
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.sees("artifact Prices"));

    // One that is opened has the page, and the list is behind it.
    app.clicks("artifact Prices");
    assert!(app.looks_at(1) && !app.sees("tab Prices"));
    app.clicks("back to artifacts");
    assert!(app.sees("artifact Launch plan") && !app.looks_at(1));
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(!app.sees("artifact Launch plan"));
}

#[gpui::test]
fn the_full_page_of_a_chats_artifact_leads_back_to_the_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(artifacts(&["Prices"]));
    app.gets_card(card_that("saved", json!({})));
    app.draws();
    app.clicks("Full Page a0");
    assert!(app.looks_at(1) && app.sees("back to artifacts"));
    assert!(!app.sees("artifact card") && !app.sees("full page"));
    app.clicks("back to artifacts");
    assert!(app.sees("artifact card") && !app.looks_at(1));
}

#[gpui::test]
fn what_was_begun_on_a_full_page_isnt_lost(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    app.clicks("all artifacts");
    app.clicks("artifact Prices");
    app.pictures(1);
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Bigger");
    app.clicks("back to artifacts");
    assert_eq!(app.kept_unsaved(), 1);
    app.clicks("artifact Prices");
    app.pictures(1);
    app.clicks("keep comment");
    assert_eq!(engine.borrow().comments[0].body, "Bigger");
}

#[gpui::test]
fn a_card_says_how_it_stands(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    let full = json!({"artifact": null, "note": "Full.", "isStorageFull": true});
    app.gets_card(card_that("refused", full));
    app.draws();
    assert!(!app.sees("Open a0"));
    // What to do about it is on the page with all of them.
    app.clicks("manage artifacts");
    assert!(app.sees("artifact Prices") && !app.sees("artifact card"));
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.sees("artifact card"));

    app.gets_card(card_that(
        "updated",
        json!({"version": 2, "note": "Cheaper"}),
    ));
    app.draws();
    assert!(app.sees("Open a0") && !app.sees("Full Page a0"));
    engine.borrow_mut().is_deleted = true;
    app.has_changed(0, None);
    assert!(app.sees("artifact card") && !app.sees("Open a0"), "gone");
    engine.borrow_mut().is_deleted = false;
    app.has_changed(0, None);
    assert!(app.sees("Open a0"));
}

#[gpui::test]
fn the_list_can_be_narrowed(cx: &mut TestAppContext) {
    use crate::project::artifacts::Filters;
    use loft_protocol::ArtifactKind;
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Prices", "Launch plan", "Map"]);
    kept.kinds = vec!["page", "doc", "doc"];
    kept.makers = vec!["t2", "coordinator", "t10"];
    app.has_made(kept);
    app.shows_all_artifacts();
    let panel = app.view.read_with(app.cx, |view, _| view.panel.clone());
    let list = panel.read_with(app.cx, |panel, cx| panel.artifacts_list(cx));
    let list = list.unwrap();
    let makers = list.read_with(app.cx, |list, _| list.makers());
    assert_eq!(makers, ["coordinator", "t2", "t10"]);
    let summary = list.read_with(app.cx, |list, _| list.summary());
    assert_eq!(summary, "3 artifacts · 3 KB");
    let docs = Filters {
        kind: Some(ArtifactKind::Doc),
        by: None,
    };
    list.update(app.cx, |list, cx| list.filter(docs.clone(), cx));
    app.draws();
    assert!(!app.sees("artifact Prices"));
    assert!(app.sees("artifact Launch plan") && app.sees("artifact Map"));
    let by = Some("t10".to_owned());
    list.update(app.cx, |list, cx| list.filter(Filters { by, ..docs }, cx));
    app.draws();
    assert!(!app.sees("artifact Launch plan") && app.sees("artifact Map"));
    let summary = list.read_with(app.cx, |list, _| list.summary());
    assert_eq!(summary, "1 artifact · 1 KB");
}

#[gpui::test]
fn a_page_is_laid_out_as_wide_as_the_person_picks(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    asked(&engine);
    app.clicks("page width");
    app.cx.simulate_keystrokes("down down down down enter");
    app.plays(1_000);
    let wide = |engine: &Engine| {
        let sizes = asked(engine)
            .into_iter()
            .filter_map(|request| match request {
                Request::PageResize { width, height, .. } => Some((width, height)),
                _ => None,
            });
        sizes.collect::<Vec<_>>()
    };
    let sizes = wide(&engine);
    assert_eq!(
        sizes.last().map(|(width, _)| *width),
        Some(390),
        "{sizes:?}"
    );
}

#[gpui::test]
fn what_is_shown_can_be_copied_and_made_anew(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    app.clicks("share");
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("What v1 says"));
    app.clicks("more");
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert_eq!(engine.borrow().artifacts[1].0, "Prices copy");
    assert!(app.sees("tab Prices copy"), "the new one opens");
}

/// The arrows go through all of them, over the names between.
#[gpui::test]
fn all_artifacts_can_be_gone_through_with_the_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(artifacts(&["Prices", "Launch plan"]));
    app.clicks("all artifacts");
    let on = |n: usize| &*format!("focus on {}", made(n).0).leak();
    app.cx.simulate_keystrokes("down");
    app.draws();
    assert!(app.sees(on(0)) && !app.sees(on(1)));
    app.cx.simulate_keystrokes("right");
    app.draws();
    assert!(app.sees(on(1)));
    // Up from the first line is the search field, and down is back.
    app.cx.simulate_keystrokes("up");
    app.types("prices");
    assert!(!app.sees("artifact Launch plan"));
    app.cx.simulate_keystrokes("down");
    app.draws();
    assert!(app.sees(on(0)));
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert!(app.looks_at(1));
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.sees("artifact Prices"));
}

#[gpui::test]
fn a_filter_that_leaves_nothing_can_be_cleared(cx: &mut TestAppContext) {
    use crate::project::artifacts::Filters;
    use loft_protocol::ArtifactKind;
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Prices", "Map"]);
    kept.kinds = vec!["page", "doc"];
    kept.makers = vec!["t2", "t10"];
    app.has_made(kept);
    app.shows_all_artifacts();
    let panel = app.view.read_with(app.cx, |view, _| view.panel.clone());
    let list = panel.read_with(app.cx, |panel, cx| panel.artifacts_list(cx));
    let filters = Filters {
        kind: Some(ArtifactKind::Doc),
        by: Some("t2".to_owned()),
    };
    list.unwrap()
        .update(app.cx, |list, cx| list.filter(filters, cx));
    app.draws();
    assert!(app.sees("no artifact matches") && !app.sees("artifact Map"));
    app.clicks("clear artifact filters");
    assert!(app.sees("artifact Prices") && app.sees("artifact Map"));
}

/// Out of sight nobody asks for the list, and it is right again when it is back.
#[gpui::test]
fn the_page_with_all_of_them_is_asked_for_only_when_it_is_seen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    let listed = |engine: &Engine| engine.borrow().lists;
    app.has_changed(0, None);
    assert_eq!(listed(&engine), 0);
    app.clicks("all artifacts");
    assert_eq!(listed(&engine), 1);
    app.has_changed(0, None);
    assert_eq!(listed(&engine), 2);
    app.cx.simulate_keystrokes("escape");
    app.draws();
    for _ in 0..3 {
        app.has_changed(0, None);
    }
    assert_eq!(listed(&engine), 2);
    engine.borrow_mut().artifacts[0].0 = "Costs".into();
    app.clicks("all artifacts");
    assert!(app.sees("artifact Costs"));
    assert_eq!(listed(&engine), 3);

    // What was in a project that is gone goes with it.
    assert!(app.sees("group Garden"));
    app.store.update(app.cx, |store, cx| {
        store.workspace.projects.clear();
        cx.notify();
    });
    app.draws();
    assert!(!app.sees("artifact Costs"));
}

fn right_clicks(app: &mut Shown, what: &'static str) {
    let position = app.cx.debug_bounds(what).unwrap().center();
    let (button, modifiers) = (gpui_kit::MouseButton::Right, gpui_kit::Modifiers::default());
    app.cx.simulate_mouse_move(position, None, modifiers);
    app.cx.simulate_mouse_down(position, button, modifiers);
    app.cx.simulate_mouse_up(position, button, modifiers);
    app.draws();
}

/// The name is typed over on the very card where that was asked for.
#[gpui::test]
fn any_card_of_an_artifact_can_give_it_another_name(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(artifacts(&["Prices"]));
    app.gets_card(card_that("updated", json!({"version": 2, "note": "x"})));
    app.draws();
    right_clicks(&mut app, "artifact card");
    app.cx.simulate_keystrokes("down down down enter");
    app.plays(100);
    assert!(app.sees("name field"));
    app.types("Costs");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(engine.borrow().artifacts[0].0, "Costs");
    assert!(!app.sees("name field"));

    // Over the whole page: Esc leaves the name, not the page.
    app.clicks("all artifacts");
    app.clicks("artifact Costs");
    let rename = |app: &mut Shown| {
        app.clicks("more");
        app.cx.simulate_keystrokes("down down enter");
        app.plays(100);
        assert!(app.sees("name field"));
    };
    rename(&mut app);
    app.types("Nothing");
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(app.looks_at(1) && !app.sees("name field"));
    // And who goes back to the list keeps it.
    rename(&mut app);
    app.types("Fees");
    app.clicks("back to artifacts");
    assert_eq!(engine.borrow().artifacts[0].0, "Fees");
}

#[gpui::test]
fn what_a_page_says_went_wrong_is_in_its_menu(cx: &mut TestAppContext) {
    let (mut app, engine) = opened(cx, &[]);
    engine.borrow_mut().page_errors = vec!["x is not defined\u{202e}"];
    app.has_changed(0, None);
    app.clicks("more");
    // (Duplicate, Page Errors, and in there Copy Errors: what is only read is passed over.)
    // (It opens to the left: at the right is the window's edge.)
    app.cx.simulate_keystrokes("down down");
    app.draws();
    app.cx.simulate_keystrokes("left");
    app.draws();
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    let copied = copied.unwrap();
    assert!(copied.starts_with("x is not defined"), "{copied}");
    assert!(!copied.contains('\u{202e}'));
}
