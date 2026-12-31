// Added for Aere Agents.
//! This computer's terminals, for those of the person's devices that may use
//! one (`crates/aere-door`, which asks for that at every message). A device
//! names a chat or a project, never a folder. No agent gets any of this.

use crate::terminals::Opened;
use crate::{Core, CoreResult};
use aere_wire::BytesProblem;
use loft_protocol::{ErrorBody, ErrorCode, FsRoot, ProjectId, TerminalId, ThreadId};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Programs look at the size a moment after they hear that it changed.
const STRETCHED: Duration = Duration::from_millis(50);

/// One as a device's list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceShell {
    pub id: TerminalId,
    /// The program in front, and whether that is another one than the shell.
    pub name: String,
    pub is_busy: bool,
    /// "~/code/app"
    pub folder: String,
    pub chat: Option<ThreadId>,
    pub project: Option<ProjectId>,
    pub began_ms: i64,
    pub size: (u16, u16),
    /// Whoever used it last sits at this computer.
    pub is_used_here: bool,
}

/// What a device wants opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDeviceShell {
    pub id: TerminalId,
    pub device: String,
    pub chat: Option<ThreadId>,
    pub project: Option<ProjectId>,
    pub size: (u16, u16),
}

/// Where a device begins to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellBeginning {
    pub place: u64,
    pub modes: String,
    pub end: u64,
    pub is_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellRead {
    Bytes(Vec<u8>),
    Behind,
    Gone,
}

impl Core {
    pub fn device_shells(&self) -> Vec<DeviceShell> {
        let shells = self.terminals.listed().into_iter().map(|one| {
            let key = one.info.key.as_deref().unwrap_or_default();
            let of = |kind: &str| {
                let id = key.strip_prefix(kind)?.split('#').next()?;
                Some(id.to_owned())
            };
            let project = one.opened.and_then(|opened| opened.project);
            DeviceShell {
                chat: of("thread:").map(ThreadId),
                project: project.or_else(|| of("project:")).map(ProjectId),
                folder: self.as_read(Path::new(&one.info.cwd)),
                id: one.info.id,
                name: one.name,
                is_busy: one.is_busy,
                began_ms: one.began_ms,
                size: (one.info.cols, one.info.rows),
                is_used_here: one.is_used_here,
            }
        });
        shells.collect()
    }

    /// Done as well if there is one by that id.
    pub async fn device_opens_shell(&self, new: NewDeviceShell) -> Result<(), BytesProblem> {
        // One after the other: the same may be asked for twice at once.
        let _one = self.opens_shell.lock().await;
        if self.terminals.is_running(&new.id) {
            return Ok(());
        }
        self.terminals.may_open(&new.id).map_err(|is_full| {
            if is_full {
                BytesProblem::TooMany
            } else {
                BytesProblem::NothingThere
            }
        })?;
        let folder = self.shell_folder(&new).map_err(|error| {
            tracing::debug!(%error, "no terminal for a device");
            BytesProblem::Refused
        })?;
        let own = new.id.as_str();
        let key = match (&new.chat, &new.project) {
            (Some(chat), _) => format!("thread:{}#at:{own}", chat.as_str()),
            (None, Some(project)) => format!("project:{}#at:{own}", project.as_str()),
            (None, None) => format!("home#at:{own}"),
        };
        let opened = Opened {
            owner: new.device,
            project: new.project.map(|project| project.0),
        };
        let env = self.env_async().await;
        let made = self
            .terminals
            .open_for(new.id, opened, (&folder, new.size), key, &env);
        made.map_err(|error| {
            tracing::warn!(%error, "a terminal for a device didn't open");
            BytesProblem::Refused
        })
    }

    /// Where the chat works, or else the project. One without a folder
    /// starts in the person's home.
    fn shell_folder(&self, new: &NewDeviceShell) -> CoreResult<PathBuf> {
        let root = match (&new.chat, &new.project) {
            (Some(chat), _) => Some(FsRoot::Thread(chat.clone())),
            (None, Some(project)) => {
                let found = self.with_store(|s| s.project(project))?;
                if found.is_some_and(|project| project.is_archived) {
                    let why = "that project is put away";
                    return Err(ErrorBody::new(ErrorCode::Conflict, why));
                }
                Some(FsRoot::Project(project.clone()))
            }
            (None, None) => None,
        };
        let folder = root.map(|root| self.root_dir(&root)).transpose()?;
        let home = || self.opts().persons_home.clone();
        let folder = folder.filter(|folder| folder.is_dir()).or_else(home);
        folder.ok_or_else(|| {
            let why = "there is no folder to start in";
            ErrorBody::new(ErrorCode::NotFound, why)
        })
    }

    /// As people read it.
    fn as_read(&self, folder: &Path) -> String {
        let home = self.opts().persons_home.as_deref();
        match home.and_then(|home| folder.strip_prefix(home).ok()) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
            Some(rest) => format!("~/{}", rest.display()),
            None => folder.display().to_string(),
        }
    }

    /// From here on [`crate::BusMsg::TerminalSized`] is said of whatever
    /// window it is used in, until [`Self::device_leaves_shell`].
    pub fn device_begins_shell(
        &self,
        id: &TerminalId,
        have: Option<u64>,
    ) -> Option<ShellBeginning> {
        self.terminals.beginning(id, have)
    }

    pub fn device_reads_shell(&self, id: &TerminalId, from: u64, most: usize) -> ShellRead {
        self.terminals.read(id, from, most)
    }

    /// Done once the program there took it. `is_over`: the device may use
    /// none any more, so what isn't in yet doesn't go in.
    pub fn device_types(
        &self,
        id: &TerminalId,
        bytes: Vec<u8>,
        is_over: Arc<AtomicBool>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let done = self.terminals.type_from_afar(id, bytes, is_over);
        async move {
            // (It is dropped, not sent.)
            done.await.ok();
        }
    }

    pub fn device_uses_shell(&self, id: &TerminalId, size: (u16, u16)) {
        self.terminals.use_elsewhere(id, size);
    }

    /// Whoever used it last sits at this computer.
    pub fn is_shell_used_here(&self, id: &TerminalId) -> bool {
        self.terminals.is_used_here(id)
    }

    pub fn device_leaves_shell(&self, id: &TerminalId) {
        self.terminals.leave(id);
    }

    pub fn is_shell_watched(&self, id: &TerminalId) -> bool {
        self.terminals.is_watched(id)
    }

    /// A program that fills the window draws all of it again.
    pub async fn redraw_shell(&self, id: &TerminalId) {
        self.terminals.stretch(id);
        tokio::time::sleep(STRETCHED).await;
        self.terminals.settle_size(id);
    }

    pub fn device_closes_shell(&self, id: &TerminalId) {
        let _ = self.terminals.close(id);
    }

    /// Those that this device opened. `None`: that any did.
    pub fn close_shells_of(&self, device: Option<&str>) {
        self.terminals.close_of_device(device);
    }
}
