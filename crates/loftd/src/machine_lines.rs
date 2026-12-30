// Added for Aere Agents.
//! Agents' `ssh` between the person's machines (`docs/agents-on-other-machines.md`): the door (`crates/aere-door`) has the line there, the
//! core says who may, and `aere-ssh` starts the `sshd` where it arrives.

use aere_door::{Door, Line, WorkThere};
use aere_ssh::{Opening, WorkHere};
use aere_wire::BytesProblem;
use futures::FutureExt as _;
use futures::future::BoxFuture;
use loft_core::{Core, MachineLines, MachineThere, NoWay};
use std::sync::{Arc, Weak};
#[cfg(unix)]
use std::time::Duration;
use tokio::sync::watch;

/// How long a command has that was cut off, to end by itself.
#[cfg(unix)]
const PATIENCE: Duration = Duration::from_secs(2);

struct Lines {
    door: Weak<Door>,
    works: watch::Receiver<Vec<WorkThere>>,
}

/// The core has the ways to the other machines from now on, and hears when something about them changes.
pub(crate) fn give(core: &Arc<Core>, door: &Arc<Door>) {
    let mut works = door.works();
    core.set_machine_lines(Arc::new(Lines {
        door: Arc::downgrade(door),
        works: works.clone(),
    }));
    let core = Arc::downgrade(core);
    tokio::spawn(async move {
        while works.changed().await.is_ok() {
            works.mark_unchanged();
            let Some(core) = core.upgrade() else { return };
            // (It writes small files.)
            let told = tokio::task::spawn_blocking(move || core.machines_changed());
            told.await.ok();
        }
    });
}

impl MachineLines for Lines {
    fn machines(&self) -> Vec<MachineThere> {
        let works = self.works.borrow();
        let one = |one: &WorkThere| MachineThere {
            id: one.id.clone(),
            name: one.name.clone(),
            old_name: one.old_name.clone(),
            let_in: one.let_in,
            is_here: one.is_here,
            work: one.work.clone(),
        };
        works.iter().map(one).collect()
    }

    fn reach<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WorkHere, NoWay>> {
        async move {
            let door = self.door.upgrade().ok_or(NoWay::Lost)?;
            let _watching = door.watch();
            // (Somebody may look at the machines already, and the next try be minutes away.)
            door.tries(id);
            let mut works = self.works.clone();
            let is_said = |all: &Vec<WorkThere>| {
                let one = all.iter().find(|one| one.id == id);
                one.is_none_or(|one| one.is_here)
            };
            let all = works.wait_for(is_said).await.map_err(|_| NoWay::Lost)?;
            let one = all.iter().find(|one| one.id == id).ok_or(NoWay::Lost)?;
            one.work.clone().ok_or(NoWay::Unable)
        }
        .boxed()
    }

    fn open<'a>(
        &'a self,
        id: &'a str,
        opening: Opening,
    ) -> BoxFuture<'a, Result<Box<dyn loft_core::Line>, NoWay>> {
        async move {
            let door = self.door.upgrade().ok_or(NoWay::Lost)?;
            // The person may have taken their time, and the line was let go.
            let _watching = door.watch();
            self.reach(id).await?;
            match door.work(id.to_owned(), opening).await {
                Ok(line) => Ok(Box::new(line) as Box<dyn loft_core::Line>),
                Err(BytesProblem::NotAllowed) => Err(NoWay::NotAllowed),
                Err(why) => {
                    tracing::info!(?why, "no ssh there");
                    Err(NoWay::Lost)
                }
            }
        }
        .boxed()
    }
}

/// One from another machine. Whoever calls it has looked at whether that may be.
#[cfg(unix)]
pub(crate) async fn work_here(
    core: Arc<Core>,
    folder: std::path::PathBuf,
    opening: Opening,
) -> Result<Box<dyn Line>, BytesProblem> {
    let started = tokio::task::spawn_blocking(move || {
        loft_config::private_dir(&folder)?;
        aere_ssh::Session::start(&opening, &folder)
    });
    match started.await {
        Ok(Ok(session)) => Ok(Box::new(session.serve(PATIENCE, core.works_here()))),
        Ok(Err(err)) => {
            tracing::warn!(%err, "no sshd for another machine");
            Err(BytesProblem::Refused)
        }
        Err(_) => Err(BytesProblem::Refused),
    }
}

#[cfg(not(unix))]
pub(crate) async fn work_here(
    _: Arc<Core>,
    _: std::path::PathBuf,
    _: Opening,
) -> Result<Box<dyn Line>, BytesProblem> {
    Err(BytesProblem::Refused)
}
