// Added for Aere Agents.
//! What the person's iPhone and their other machines may ask for
//! (`docs/who-may.md`).
//!
//! They come in at the door (`crates/aere-door`), which knows who they are,
//! asks the person about new ones and holds a phone to less than another
//! machine. It turns what they say into requests, and
//! [`Core::handle_device`] lets through only those named here: whatever the
//! door gets wrong, a device reaches no file, no terminal and no browser. A
//! new request is refused until somebody adds it. What isn't a request is in
//! `device_shelf.rs` (what agents made, read only, and whether chats
//! remember) and in `device_settings.rs`: the few settings that a phone may
//! change, each by its own function.

use crate::{Core, CoreResult, internal};
use loft_protocol::{
    Attachment, CardPress,
    DecisionKind::{AllowOnce, AllowSession},
    ErrorBody, ErrorCode, HarnessId, IMAGE_MIMES, NewIcon, NoteDraft, PickedFolder, Project,
    ProjectId, Request, Response, RuntimeRequest, Snapshot, Thread, ThreadId, Topic,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Pictures larger than this go to the agent as files.
const MAX_PICTURE: u64 = 20 * 1024 * 1024;

const NOT_A_BROWSER: &str = "A browser can only be set up on the computer itself";

impl Core {
    /// `received`: the folder the door keeps a device's files in until they
    /// go with a message. Nothing else can be attached.
    pub async fn handle_device(
        self: &Arc<Self>,
        request: Request,
        received: &Path,
    ) -> CoreResult<Response> {
        check_device(&request)?;
        let request = match request {
            Request::Enqueue {
                thread_id,
                text,
                attachments,
                answers,
                reply,
            } if !attachments.is_empty() => {
                // Its folder is named by the thread's id: only one that is.
                let thread = self.with_store(|s| s.thread(&thread_id))?;
                let thread = thread
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "thread not found"))?;
                let own = self.opts().attachments_dir.join(thread.id.as_str());
                let received = received.to_owned();
                let attachments = tokio::task::spawn_blocking(move || {
                    let taken = attachments.into_iter().map(|it| take(it, &received, &own));
                    taken.collect::<CoreResult<Vec<_>>>()
                });
                Request::Enqueue {
                    thread_id,
                    text,
                    attachments: attachments.await.map_err(internal)??,
                    answers,
                    reply,
                }
            }
            Request::RespondRequest {
                thread_id,
                request_id,
                decision,
                reply: answer,
            } => {
                // A yes that puts a program on this computer is given there.
                if matches!(decision, AllowOnce | AllowSession)
                    && self.asks_for_a_browser(&thread_id, &request_id)?
                {
                    return Err(no(NOT_A_BROWSER));
                }
                return self
                    .respond(&thread_id, request_id, decision, answer, None, true)
                    .await;
            }
            // One that the person turned off gets no chat from afar. Nor does
            // any get one that isn't to go on.
            Request::SetThreadHarness {
                thread_id,
                harness,
                model,
                effort,
            } => {
                self.check_turned_on(&harness)?;
                self.check_thread_goes_on(&thread_id)?;
                // (A turn may have begun since the device looked.)
                return self
                    .set_agent(&thread_id, harness, model, effort, true)
                    .await;
            }
            // The same on a card.
            Request::PressCard {
                ref thread_id,
                ref request_id,
                press: CardPress::AllowOnce,
                ..
            } if self.asks_for_a_browser(thread_id, request_id)? => return Err(no(NOT_A_BROWSER)),
            // A yes from a device counts once.
            Request::PressCard {
                press: CardPress::AllowHere,
                ..
            } => {
                return Err(no(
                    "Allowing something for good is done on the computer itself",
                ));
            }
            Request::PressCard {
                project_id,
                thread_id,
                request_id,
                press,
            } => {
                return self
                    .press_card(&project_id, &thread_id, &request_id, &press, true)
                    .await;
            }
            // The device can't make a rule, nor lose one by not knowing. It
            // is one if Aere wrote down that it is, or if it says so itself,
            // as one that was written by hand does.
            Request::SaveNote {
                project_id,
                draft,
                over,
            } => {
                let is_rule = match &over {
                    None => false,
                    Some(over) if aere_notes::says_rule(&over.text) => true,
                    Some(over) => {
                        match self.read_note(&project_id, over.file.clone()).await {
                            Ok(Response::Note { note, .. }) => note.is_rule,
                            Ok(_) => false,
                            // It was deleted, and is made again.
                            Err(err) if err.code == ErrorCode::NotFound => false,
                            Err(err) => return Err(err),
                        }
                    }
                };
                Request::SaveNote {
                    project_id,
                    draft: NoteDraft { is_rule, ..draft },
                    over,
                }
            }
            // The device doesn't show who wrote it.
            Request::SendQueued { ref thread_id, id } | Request::Dequeue { ref thread_id, id }
                if self
                    .with_store(|s| s.queue(thread_id))?
                    .iter()
                    .any(|one| one.id == id && !one.is_persons()) =>
            {
                return Err(no("An agent wrote that message"));
            }
            // A device comments on a design or slides only, on a design comment and the newest version for a new one.
            Request::AddArtifactComment {
                artifact_id,
                version,
                anchor,
                body,
            } => {
                self.device_new_comment_ok(&artifact_id, version, &anchor)
                    .await?;
                Request::AddArtifactComment {
                    artifact_id,
                    version,
                    anchor,
                    body,
                }
            }
            Request::RemoveArtifactComments {
                artifact_id,
                comment_ids,
            } => {
                self.device_design_comments_only(&artifact_id, &comment_ids)
                    .await?;
                Request::RemoveArtifactComments {
                    artifact_id,
                    comment_ids,
                }
            }
            Request::SendArtifactComments {
                artifact_id,
                comment_ids,
                to,
            } => {
                self.device_design_comments_only(&artifact_id, &comment_ids)
                    .await?;
                Request::SendArtifactComments {
                    artifact_id,
                    comment_ids,
                    to,
                }
            }
            Request::AskAboutArtifact {
                artifact_id,
                text,
                part,
                to,
            } => {
                self.device_ask_artifact_ok(&artifact_id).await?;
                Request::AskAboutArtifact {
                    artifact_id,
                    text,
                    part,
                    to,
                }
            }
            other => other,
        };
        self.handle(request).await
    }

    /// What a device may follow: the projects, and one thread.
    pub fn device_look(&self, topic: &Topic) -> CoreResult<Snapshot> {
        match topic {
            Topic::Workspace | Topic::Thread(_) => self.snapshot(topic),
            _ => Err(no("That can't be looked at from another machine")),
        }
    }

    /// What agents wait for the person with, in all chats.
    pub fn open_requests(&self) -> CoreResult<Vec<RuntimeRequest>> {
        self.with_store(|s| s.open_requests())
    }

    /// A thread with the id that the device made for it, so that one asked
    /// for twice is there once. `project: None`: a chat without one, which
    /// works in `folder` (or in a copy of it, where the flag beside it says
    /// so). The other flag: it is new.
    pub fn device_thread(
        &self,
        id: ThreadId,
        project: Option<&ProjectId>,
        harness: HarnessId,
        folder: Option<(String, bool)>,
    ) -> CoreResult<(Thread, bool)> {
        check_id(id.as_str())?;
        if let Some(thread) = self.with_store(|s| s.thread(&id))? {
            return Ok((thread, false));
        }
        self.check_turned_on(&harness)?;
        let thread = match project {
            None => {
                let (folder, own_copy) = folder.unzip();
                let own_copy = own_copy.unwrap_or_default();
                let chats = self.chats_project()?;
                self.new_chat(id, chats, harness, folder.as_deref(), own_copy)?
            }
            Some(project) => {
                let project = self
                    .with_store(|s| s.project(project))?
                    .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
                self.create_in(id, &project, harness, None)?
            }
        };
        Ok((thread, true))
    }

    /// The same for a project.
    pub fn device_project(
        &self,
        id: ProjectId,
        name: &str,
        folder: Option<String>,
        icon: Option<NewIcon>,
    ) -> CoreResult<(Project, bool)> {
        check_id(id.as_str())?;
        if let Some(project) = self.with_store(|s| s.project(&id))? {
            return Ok((project, false));
        }
        let folder = folder.map(|path| PickedFolder {
            path,
            own_copy: None,
        });
        let folders = folder.into_iter().collect();
        Ok((self.new_project_as(id, name, folders, icon)?, true))
    }

    /// The agents this engine can start, installed or not, but for those the
    /// person turned off.
    pub fn harness_ids(&self) -> Vec<HarnessId> {
        let config = self.config();
        let mut ids: Vec<_> = self.harnesses.keys().cloned().map(HarnessId).collect();
        ids.retain(|id| crate::harness_config(&config, id).enabled);
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids
    }

    /// Whether it is the one that holds the chats without a project.
    pub fn holds_chats(&self, project: &Project) -> bool {
        self.is_chats(project)
    }
}

/// Whether a device may ask for it at all.
fn check_device(request: &Request) -> CoreResult<()> {
    match request {
        Request::Enqueue { .. }
        | Request::Dequeue { .. }
        | Request::SendQueued { .. }
        | Request::Interrupt { .. }
        | Request::StopMachineWork { .. }
        | Request::RespondRequest { .. }
        | Request::SubmitSecret { .. }
        | Request::AllowChange { .. }
        | Request::SetChangeUndone { .. }
        | Request::SetModel { .. }
        | Request::SetEffort { .. }
        | Request::SetPermissionMode { .. }
        | Request::SetThreadHarness { .. }
        | Request::SetThreadWorkspace { .. }
        | Request::RenameThread { .. }
        | Request::ArchiveThread { .. }
        | Request::UnarchiveThread { .. }
        | Request::DeleteThread { .. }
        | Request::OpenCoordinator { .. }
        | Request::PressCard { .. }
        | Request::StartPlanned { .. }
        | Request::SetThreadResolved { .. }
        | Request::RenameProject { .. }
        | Request::MuteProject { .. }
        | Request::RemoveProject { .. }
        | Request::ArchiveProject { .. }
        | Request::ProbeHarness { .. }
        | Request::ListModels { .. }
        | Request::ListCommands { .. }
        | Request::PlanLimits { .. }
        | Request::ListNotes { .. }
        | Request::ReadNote { .. }
        | Request::SaveNote { .. }
        | Request::DeleteNote { .. }
        | Request::RestoreNote { .. }
        | Request::RenameArtifact { .. }
        | Request::PinArtifact { .. }
        | Request::MakeArtifactLatest { .. }
        | Request::DeleteArtifact { .. }
        | Request::AskAboutArtifact { to: None, .. }
        | Request::AddArtifactComment { .. }
        | Request::RemoveArtifactComments { .. }
        | Request::SendArtifactComments { to: None, .. }
        | Request::DrawArtifact { .. } => Ok(()),
        _ => Err(no("That can't be done from another machine")),
    }
}

fn no(what: &str) -> ErrorBody {
    ErrorBody::new(ErrorCode::Forbidden, what)
}

/// Folders are named by it, so it is what it says it is: such a number, as
/// this engine writes them.
pub(crate) fn check_id(id: &str) -> CoreResult<()> {
    // What the chats outside projects remember is kept under that one.
    let is_free = |it: &uuid::Uuid| !it.is_nil() && *it != crate::project_notes::CHATS;
    let is_one = uuid::Uuid::parse_str(id).is_ok_and(|it| is_free(&it) && it.to_string() == id);
    if is_one {
        Ok(())
    } else {
        Err(ErrorBody::new(ErrorCode::BadRequest, "not an id"))
    }
}

/// A file from the door becomes the thread's own: a picture that agents
/// take as one goes in as such, anything else lies in the thread's folder.
fn take(sent: Attachment, received: &Path, own: &Path) -> CoreResult<Attachment> {
    let path = sent.path.as_deref().map(PathBuf::from);
    let inside = path.and_then(|path| {
        let (path, received) = (
            loft_config::canonicalize(&path).ok()?,
            loft_config::canonicalize(received).ok()?,
        );
        (path.parent() == Some(&received) && path.is_file()).then_some(path)
    });
    let Some(path) = inside else {
        return Err(no("Only files that a device sent can go with its message"));
    };
    let size = std::fs::metadata(&path).map_err(internal)?.len();
    if IMAGE_MIMES.contains(&sent.mime.as_str()) && size <= MAX_PICTURE {
        let data = std::fs::read(&path).map_err(internal)?.into();
        return Ok(Attachment {
            data,
            path: None,
            ..sent
        });
    }
    let name = format!(
        "{}.{}",
        uuid::Uuid::now_v7(),
        crate::file_extension(&sent.name)
    );
    std::fs::create_dir_all(own).map_err(internal)?;
    let to = own.join(name);
    // The same bytes under another name, where the disk can do that.
    std::fs::hard_link(&path, &to)
        .or_else(|_| std::fs::copy(&path, &to).map(|_| ()))
        .map_err(internal)?;
    Ok(Attachment {
        path: Some(to.to_string_lossy().into_owned()),
        ..sent
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CoreOptions;
    use loft_harness::fake::FakeHarness;
    use loft_protocol::{Stamp, TerminalId};
    use loft_store::Store;

    struct Fixture {
        core: Arc<Core>,
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for folder in ["received", "project"] {
                std::fs::create_dir(dir.path().join(folder)).unwrap();
            }
            let options = CoreOptions {
                chats_dir: dir.path().join("chats"),
                scratch_dir: dir.path().join("scratch"),
                attachments_dir: dir.path().join("attachments"),
                ..CoreOptions::default()
            };
            let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
            let core = Core::new(store, vec![Arc::new(FakeHarness)], options);
            Self { core, dir }
        }

        async fn ask(&self, request: Request) -> CoreResult<Response> {
            let received = self.dir.path().join("received");
            self.core.handle_device(request, &received).await
        }

        fn chat(&self) -> Thread {
            let fake = HarnessId(HarnessId::FAKE.into());
            let id = ThreadId(uuid::Uuid::now_v7().to_string());
            self.core.device_thread(id, None, fake, None).unwrap().0
        }

        fn file(&self, path: &str, bytes: &[u8]) -> String {
            let path = self.dir.path().join(path);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        }
    }

    fn code<T: std::fmt::Debug>(result: CoreResult<T>) -> ErrorCode {
        result.unwrap_err().code
    }

    /// Those named on the page, and no other.
    #[test]
    fn a_device_may_ask_for_what_the_page_says() {
        let page = include_str!("../../../docs/who-may.md");
        let (_, rest) = page
            .split_once("\n## From the person's other machines\n")
            .unwrap();
        let (section, _) = rest.split_once("\n## ").unwrap();
        let named: Vec<&str> = section
            .lines()
            .filter_map(|line| line.strip_prefix("| `")?.split_once('`'))
            .map(|(op, _)| op)
            .collect();
        assert_eq!(named.len(), 44, "{named:?}");
        let samples = include_str!("../../loft-protocol/testdata/requests.json");
        let samples: serde_json::Value = serde_json::from_str(samples).unwrap();
        for sample in samples["requests"].as_array().unwrap() {
            let op = sample["op"].as_str().unwrap();
            let request = serde_json::from_value(sample.clone()).unwrap();
            let may = check_device(&request).is_ok();
            assert_eq!(may, named.contains(&op), "{op}");
        }
    }

    #[tokio::test]
    async fn a_device_looks_at_nothing_but_projects_and_threads() {
        let f = Fixture::new();
        let chat = f.chat();
        assert!(f.core.device_look(&Topic::Workspace).is_ok());
        assert!(f.core.device_look(&Topic::Thread(chat.id)).is_ok());
        for topic in [
            Topic::Terminal(TerminalId("t".into())),
            Topic::Devices,
            Topic::Door,
            Topic::DoorPage,
            Topic::DoorAsks,
            Topic::Machines,
            Topic::AgentSetup,
        ] {
            assert_eq!(code(f.core.device_look(&topic)), ErrorCode::Forbidden);
        }
        let read = Request::GetSettings;
        assert_eq!(code(f.ask(read).await), ErrorCode::Forbidden);
    }

    #[tokio::test]
    async fn a_chat_is_made_once_under_the_id_a_device_gave() {
        let f = Fixture::new();
        let fake = || HarnessId(HarnessId::FAKE.into());
        let id = ThreadId(uuid::Uuid::now_v7().to_string());
        let (first, is_new) = f
            .core
            .device_thread(id.clone(), None, fake(), None)
            .unwrap();
        assert!(is_new && first.id == id);
        let (again, is_new) = f.core.device_thread(id, None, fake(), None).unwrap();
        assert!(!is_new);
        assert_eq!(again, first);

        let path = f.dir.path().join("project");
        std::fs::create_dir_all(&path).unwrap();
        let path = path.to_string_lossy().into_owned();
        let id = || ProjectId(uuid::Uuid::now_v7().to_string());
        let first = id();
        let make = |id, folder, icon| f.core.device_project(id, "Shed", folder, icon).unwrap();
        let (project, is_new) = make(first.clone(), Some(path.clone()), None);
        assert!(is_new && project.id == first);
        let (again, is_new) = make(first, None, None);
        assert!(!is_new && again == project, "it stays as it was made");
        // It needs no folder.
        let stamp = Stamp::named("stamp:moon:moss").unwrap();
        let (bare, is_new) = make(id(), None, Some(NewIcon::Stamp { stamp }));
        assert!(is_new);
        assert_eq!((bare.folders.len(), bare.stamp), (0, stamp));
        // Nor does a chat without a project.
        let chat = ThreadId(uuid::Uuid::now_v7().to_string());
        let there = Some((path, false));
        let (chat, _) = f.core.device_thread(chat, None, fake(), there).unwrap();
        assert_eq!(chat.folder.as_ref(), Some(&chat.cwd));
        assert_eq!(chat.cwd, project.root_path);
        let thread = ThreadId(uuid::Uuid::now_v7().to_string());
        let in_project = f
            .core
            .device_thread(thread, Some(&project.id), fake(), None);
        assert_eq!(in_project.unwrap().0.project_id, project.id);
    }

    /// Its chats go on, and no new one begins.
    #[tokio::test]
    async fn an_agent_that_is_turned_off_isnt_offered() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = CoreOptions {
            chats_dir: dir.path().join("chats"),
            scratch_dir: dir.path().join("scratch"),
            ..CoreOptions::default()
        };
        options.config.harness.claude.enabled = false;
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let core = Core::new(store, vec![Arc::new(FakeHarness)], options);
        let id = ThreadId(uuid::Uuid::now_v7().to_string());
        let claude = HarnessId(HarnessId::CLAUDE.into());
        let off = core.device_thread(id.clone(), None, claude, None);
        assert_eq!(off.unwrap_err().message, "this agent is turned off");
        assert!(core.with_store(|s| s.thread(&id)).unwrap().is_none());
    }

    /// Folders are named by ids.
    #[tokio::test]
    async fn an_id_is_an_id() {
        let f = Fixture::new();
        for id in [
            "",
            "../../here",
            "00000000-0000-0000-0000-000000000000",
            "0198F0A0-0000-7000-8000-000000000001",
            "0198f0a0000070008000000000000001",
        ] {
            let fake = HarnessId(HarnessId::FAKE.into());
            let thread = f.core.device_thread(ThreadId(id.into()), None, fake, None);
            assert_eq!(code(thread), ErrorCode::BadRequest, "{id}");
            let path = f.dir.path().to_string_lossy().into_owned();
            let project = f
                .core
                .device_project(ProjectId(id.into()), "x", Some(path), None);
            assert_eq!(code(project), ErrorCode::BadRequest, "{id}");
        }
    }

    #[tokio::test]
    async fn only_files_a_device_sent_go_with_its_message() {
        let f = Fixture::new();
        let chat = f.chat();
        let send = |thread: &ThreadId, name: &str, mime: &str, path: String| Request::Enqueue {
            thread_id: thread.clone(),
            text: "Look".into(),
            attachments: vec![Attachment {
                name: name.into(),
                mime: mime.into(),
                data: Default::default(),
                path: Some(path),
            }],
            answers: None,
            reply: None,
        };
        let private = f.file("private.txt", b"private");
        let up = f.dir.path().join("received/../private.txt");
        for path in [
            private.clone(),
            up.to_string_lossy().into_owned(),
            "received/a".into(),
            f.dir.path().join("received").to_string_lossy().into_owned(),
        ] {
            let sent = send(&chat.id, "a.txt", "text/plain", path);
            assert_eq!(code(f.ask(sent).await), ErrorCode::Forbidden);
        }
        #[cfg(unix)]
        {
            let link = f.dir.path().join("received/link");
            std::os::unix::fs::symlink(&private, &link).unwrap();
            let link = link.to_string_lossy().into_owned();
            let sent = send(&chat.id, "a.txt", "text/plain", link);
            assert_eq!(code(f.ask(sent).await), ErrorCode::Forbidden);
        }
        let elsewhere = ThreadId("../../here".into());
        let sent = send(&elsewhere, "a", "text/plain", f.file("received/b", b"b"));
        assert_eq!(code(f.ask(sent).await), ErrorCode::NotFound);

        // The thread has its own copy: the door deletes its own.
        for (name, mime, bytes) in [
            ("notes.txt", "text/plain", &b"notes"[..]),
            ("shot.png", "image/png", b"\x89PNG"),
        ] {
            let received = f.file("received/c", bytes);
            let sent = send(&chat.id, name, mime, received.clone());
            f.ask(sent).await.unwrap();
            std::fs::remove_file(received).unwrap();
        }
        let of_thread = f.dir.path().join("attachments").join(chat.id.as_str());
        let mut kept: Vec<_> = std::fs::read_dir(of_thread)
            .unwrap()
            .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
            .collect();
        kept.sort();
        assert_eq!(kept, [&b"notes"[..], b"\x89PNG"]);
    }
}
