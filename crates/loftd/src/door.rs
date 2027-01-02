// Added for Aere Agents.
//! Where the person's iPhone and their other machines come in: the door
//! (`crates/aere-door`) on this daemon's core.

use crate::conn::Hub;
use crate::machine_lines;
use crate::outbox::Outbox;
use crate::small_pictures::{self, SmallPictures};
use aere_door::{
    Beginning, Change, Door, Engine, FindProgram, Line, Made, MadeThing, MadeVersion, NewChat,
    NewKey, NewProject, NewShell, NotKept, Read, Screen, ServedFile, Shell, ShellChange, Shells,
    TerminalThere, Told, Usual, UsualChange,
};
use aere_wire::{
    BytesProblem, Id, SignIn, SignInAsk, SignInOffer, SmallPicture, WorkHere, WorkOpening,
};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::{FutureExt as _, StreamExt as _};
use loft_config::Paths;
use loft_core::{BusMsg, Core, DeviceKey, DeviceUsual, NewDeviceShell, ShellRead};
use loft_protocol::agent_rows::RowChange;
use loft_protocol::project_kit::{Setup, SetupChange};
use loft_protocol::project_models::Seat;
use loft_protocol::{
    AccountState, AgentHas, AgentItem, AgentRead, AgentsMay, ArtifactInfo, DoorDevice, DoorStatus,
    ErrorBody, ErrorCode, HarnessId, KeyService, MachineChatState, Project, ProjectId, Request,
    Response, RuntimeRequest, ServerMsg, ServiceKey, Snapshot, TerminalId, TerminalLook,
    TerminalOver, TerminalTold, Thread, ThreadId, Topic,
};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use uuid::Uuid;

/// Between two looks at which programs run in the terminals here, for those
/// that no device looks at.
const NAMES_PAUSE: Duration = Duration::from_secs(1);
/// Between two tellings of what is on the other machines.
const MACHINES_PAUSE: std::time::Duration = std::time::Duration::from_millis(250);

/// The door, or why there is none, for the person. Populated asynchronously
/// after the local socket starts accepting so daemon readiness never waits on
/// `scutil` or door initialization.
#[derive(Clone)]
pub(crate) struct Doorway {
    inner: Arc<std::sync::OnceLock<Result<Arc<Door>, Arc<str>>>>,
    ready: tokio::sync::watch::Receiver<bool>,
    done: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

/// One-shot writer half for [`Doorway`].
pub(crate) struct DoorwaySlot {
    inner: Arc<std::sync::OnceLock<Result<Arc<Door>, Arc<str>>>>,
    ready: tokio::sync::watch::Sender<bool>,
    done: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

pub(crate) fn pending() -> (Doorway, DoorwaySlot) {
    let inner = Arc::new(std::sync::OnceLock::new());
    let (ready_tx, ready_rx) = tokio::sync::watch::channel(false);
    let done = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    (
        Doorway {
            inner: inner.clone(),
            ready: ready_rx,
            done: done.clone(),
        },
        DoorwaySlot {
            inner,
            ready: ready_tx,
            done,
        },
    )
}

impl DoorwaySlot {
    pub(crate) fn resolve(self, value: Result<Arc<Door>, Arc<str>>) {
        let _ = self.inner.set(value);
        // Drop notifies both `ready` and `done`.
    }
}

impl Drop for DoorwaySlot {
    fn drop(&mut self) {
        let _ = self.ready.send(true);
        let (lock, cv) = &*self.done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }
}

impl Doorway {
    pub(crate) fn get(&self) -> Option<&Result<Arc<Door>, Arc<str>>> {
        self.inner.get()
    }

    pub(crate) fn get_or_wait_blocking(
        &self,
        timeout: Duration,
    ) -> Option<&Result<Arc<Door>, Arc<str>>> {
        if let Some(value) = self.inner.get() {
            return Some(value);
        }
        let wait = || {
            let (lock, cv) = &*self.done;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = cv.wait_timeout_while(guard, timeout, |done| !*done);
        };
        if tokio::runtime::Handle::try_current()
            .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        {
            tokio::task::block_in_place(wait);
        } else {
            wait();
        }
        self.inner.get()
    }

    pub(crate) async fn wait(&self) -> Result<Arc<Door>, Arc<str>> {
        if let Some(value) = self.inner.get() {
            return value.clone();
        }
        let mut rx = self.ready.clone();
        let _ = rx.wait_for(|done| *done).await;
        self.inner
            .get()
            .cloned()
            .unwrap_or_else(|| Err("Other machines can\u{2019}t come in here.".into()))
    }
}

/// What differs in a test.
pub struct DoorOptions {
    pub ports: Vec<u16>,
    /// Whether it says on the network where it is.
    pub is_announced: bool,
    /// Where Tailscale's program is. `None`: where it usually is.
    pub tailscale: Option<FindProgram>,
    /// What stands in for `ssh`. `None`: the person's own.
    pub ssh: Option<std::ffi::OsString>,
    /// Whose folders are offered. `None`: those of whoever runs this.
    pub home: Option<PathBuf>,
    /// Whether an address is one of this machine's, which it lets nobody in
    /// from.
    pub is_this_machine: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
}

impl DoorOptions {
    pub fn usual() -> Self {
        Self {
            ports: aere_door::PORTS.to_vec(),
            is_announced: true,
            tailscale: None,
            ssh: None,
            home: None,
            is_this_machine: Arc::new(aere_door::is_this_machine),
        }
    }
}

/// It opens no port yet: that waits for the person.
pub(crate) async fn open(
    options: Option<DoorOptions>,
    paths: &Paths,
    core: &Arc<Core>,
) -> Result<Arc<Door>, Arc<str>> {
    let Some(options) = options else {
        return Err("Other machines can\u{2019}t come in here.".into());
    };
    core.always_keep_pages_from(&options.ports);
    let received = paths.received_dir();
    let ssh = paths.private_dir().join("ssh");
    // What an engine left that was killed.
    std::fs::remove_dir_all(&ssh).ok();
    let (env, of_login) = (core.clone(), core.clone());
    let [command, windows_command] = loft_client::ssh::attach_commands();
    let settings = aere_door::Settings {
        machine: aere_door::Machine {
            app: env!("CARGO_PKG_VERSION").to_owned(),
            kind: match std::env::consts::OS {
                "macos" => "mac",
                other => other,
            }
            .to_owned(),
            home: options
                .home
                .or_else(std::env::home_dir)
                .unwrap_or_else(|| paths.home.clone()),
            received: received.clone(),
        },
        name: tokio::task::spawn_blocking(machine_name)
            .await
            .unwrap_or_else(|_| UNNAMED.to_owned()),
        folder: paths.door_dir(),
        ports: options.ports,
        is_announced: options.is_announced,
        tailscale: options
            .tailscale
            .unwrap_or_else(|| Arc::new(move || find_tailscale(&env))),
        ssh: aere_door::Ssh {
            env: Arc::new(move || {
                let env = of_login.env();
                let named = ["PATH", "SSH_AUTH_SOCK"].into_iter();
                named
                    .filter_map(|name| Some((name.to_owned(), env.get(name)?.clone())))
                    .collect()
            }),
            program: options.ssh.unwrap_or_else(loft_client::ssh::ssh_program),
            command,
            windows_command,
            on_windows: loft_client::ssh::ON_WINDOWS,
        },
        is_this_machine: options.is_this_machine,
    };
    let door_dir = paths.door_dir();
    let door = Door::open(
        settings,
        Arc::new(OnCore {
            core: core.clone(),
            received,
            ssh,
            pictures: SmallPictures::new(small_pictures::app()),
            screen: Arc::new(aere_door::HostScreen::new(&door_dir)),
        }),
    )
    .map(Arc::new)
    .map_err(|err| -> Arc<str> {
        tracing::error!(%err, "other machines can't come in");
        format!("Other machines can\u{2019}t come in: {err}").into()
    })?;
    machine_lines::give(core, &door);
    Ok(door)
}

/// For the app's requests about it. Waits briefly if cold startup is still
/// finishing `door::open` so direct requests never fail with a transient error.
pub(crate) fn of(hub: &Hub) -> Result<&Door, ErrorBody> {
    match hub.door.get_or_wait_blocking(Duration::from_secs(5)) {
        Some(Ok(door)) => Ok(door),
        Some(Err(why)) => Err(ErrorBody::new(ErrorCode::Unsupported, &**why)),
        None => Err(ErrorBody::new(
            ErrorCode::Conflict,
            "Other machines are still starting up.",
        )),
    }
}

pub(crate) fn unsaved(why: aere_door::Unsaved) -> ErrorBody {
    ErrorBody::new(ErrorCode::Internal, why.to_string())
}

/// A subscriber of it: how it is now, and again whenever that changes.
/// While `is_page`, a new device may ask to come in, and others are looked
/// for.
pub(crate) async fn forward(
    core: Arc<Core>,
    door: Doorway,
    is_page: bool,
    sub_id: u64,
    out: Outbox,
) {
    let send = async |status: DoorStatus| {
        let snapshot = Snapshot::Door { status };
        let sent = out.send(ServerMsg::Snapshot { sub_id, snapshot });
        sent.await.is_ok()
    };
    let door = match door.wait().await {
        Ok(door) => door,
        Err(why) => {
            send(DoorStatus {
                problem: Some(why.to_string()),
                ..DoorStatus::default()
            })
            .await;
            return;
        }
    };
    let _looking = if is_page { door.look() } else { door.watch() };
    let mut status = door.status();
    // (Where agents may work is asked for with each of these.)
    let mut rules = core.machine_rules_changes();
    loop {
        rules.mark_unchanged();
        let now = status.borrow_and_update().clone();
        if !send(now).await {
            return;
        }
        let is_there = tokio::select! {
            changed = status.changed() => changed.is_ok(),
            changed = rules.changed(), if is_page => changed.is_ok(),
        };
        if !is_there {
            return;
        }
    }
}

/// Only what is asked and whether any may come in, at once and whenever that changes. It holds nothing open.
pub(crate) async fn forward_asks(door: Doorway, sub_id: u64, out: Outbox) {
    let Ok(door) = door.wait().await else {
        // (Why there is none, its page says.)
        let status = DoorStatus::default();
        let snapshot = Snapshot::Door { status };
        _ = out.send(ServerMsg::Snapshot { sub_id, snapshot }).await;
        return;
    };
    let mut status = door.status();
    let mut said = None;
    loop {
        // Whom else a yes would let in belongs to the question.
        let asks = {
            let now = status.borrow_and_update();
            let along = match now.asking {
                Some(_) => now.let_in_by_a_yes(),
                None => &[],
            };
            let is_asked =
                now.asking.is_some() || now.wish.is_some() || !now.screen_shares.is_empty();
            DoorStatus {
                asking: now.asking.clone(),
                wish: now.wish.clone(),
                screen_shares: now.screen_shares.clone(),
                is_sharing: is_asked && now.is_sharing,
                lets_in: now.lets_in,
                devices: along.iter().map(only_who).collect(),
                ..DoorStatus::default()
            }
        };
        if said.as_ref() != Some(&asks) {
            said = Some(asks.clone());
            let snapshot = Snapshot::Door { status: asks };
            if (out.send(ServerMsg::Snapshot { sub_id, snapshot }).await).is_err() {
                return;
            }
        }
        if status.changed().await.is_err() {
            return;
        }
    }
}

/// Who it is. What it does meanwhile makes no new question.
fn only_who(device: &DoorDevice) -> DoorDevice {
    DoorDevice {
        last_seen: 0,
        is_here: false,
        machine: None,
        may_use_terminal: false,
        uses_terminal: false,
        screen_grant: loft_protocol::DoorScreenGrant::Off,
        views_screen: false,
        used_at: None,
        ..device.clone()
    }
}

/// The machines that this one opens, with what is on them, now and whenever
/// that changes.
pub(crate) async fn forward_machines(door: Doorway, sub_id: u64, out: Outbox) {
    let door = door.wait().await;
    let (here, here_kind) = door
        .as_ref()
        .map(|door| door.here().clone())
        .unwrap_or_default();
    let send = async |machines| {
        let snapshot = Snapshot::Machines {
            machines,
            here: here.clone(),
            here_kind: here_kind.clone(),
        };
        let sent = out.send(ServerMsg::Snapshot { sub_id, snapshot });
        sent.await.is_ok()
    };
    // (Why there is no door, its page says.)
    let Ok(door) = door else {
        send(Vec::new()).await;
        return;
    };
    let mut all = door.machines();
    while let Some(machines) = all.next().await {
        if !send(machines).await {
            return;
        }
        // All of them come at once: what changes again meanwhile comes with the next.
        tokio::time::sleep(MACHINES_PAUSE).await;
    }
}

/// A chat of one of them, as any thread is followed.
pub(crate) async fn forward_chat(door: Doorway, id: ThreadId, sub_id: u64, out: Outbox) {
    let door = door.wait().await;
    let there = match (&door, id.is_there()) {
        (Ok(door), Some((machine, chat))) => door.chat(machine, chat).await,
        _ => None,
    };
    let Some(mut there) = there else {
        let state = MachineChatState {
            is_gone: true,
            ..MachineChatState::default()
        };
        let snapshot = Snapshot::MachineChat {
            thread_id: id,
            state,
        };
        out.send(ServerMsg::Snapshot { sub_id, snapshot })
            .await
            .ok();
        return;
    };
    while let Some(all) = there.next().await {
        for told in all {
            let sent = match told {
                Told::Snapshot(snapshot) => ServerMsg::Snapshot { sub_id, snapshot },
                Told::Event(event) => ServerMsg::Event { sub_id, event },
                Told::Delta(delta) => ServerMsg::Delta { sub_id, delta },
            };
            if out.send(sent).await.is_err() {
                return;
            }
        }
    }
}

/// A terminal of one of them, for one window. `None`: there is no door.
pub(crate) async fn terminal_there(door: &Doorway, look: TerminalLook) -> Option<TerminalThere> {
    door.wait().await.ok()?.terminal(look).await
}

pub(crate) async fn forward_terminal(there: Option<TerminalThere>, sub_id: u64, out: Outbox) {
    let Some(mut there) = there else {
        let why = TerminalOver::Refused;
        let told = vec![TerminalTold::Over { why }];
        out.send(ServerMsg::TerminalThere { sub_id, told })
            .await
            .ok();
        return;
    };
    // (That machine sends no more than what the window takes.)
    while let Some(told) = there.next().await {
        let sent = out.send(ServerMsg::TerminalThere { sub_id, told });
        if sent.await.is_err() {
            return;
        }
    }
}

/// This computer's terminals. Whoever asks looked at whether the device may.
struct OnTerminals(Arc<Core>);

fn terminal(id: Id) -> TerminalId {
    TerminalId(Uuid::from(id).to_string())
}

/// `None`: it isn't one that this engine made.
fn wire_id(id: &TerminalId) -> Option<Id> {
    Uuid::parse_str(id.as_str()).ok().map(Id::from)
}

impl Shells for OnTerminals {
    fn all(&self) -> Vec<Shell> {
        let all = self.0.device_shells().into_iter().filter_map(|one| {
            Some(Shell {
                id: wire_id(&one.id)?,
                name: one.name,
                is_busy: one.is_busy,
                folder: one.folder,
                chat: one.chat,
                project: one.project,
                began_ms: one.began_ms,
                size: one.size,
                is_used_here: one.is_used_here,
            })
        });
        all.collect()
    }

    fn open(&self, new: NewShell) -> BoxFuture<'static, Result<(), BytesProblem>> {
        let core = self.0.clone();
        let new = NewDeviceShell {
            id: terminal(new.id),
            device: new.owner,
            chat: new.chat,
            project: new.project,
            size: new.size,
        };
        async move { core.device_opens_shell(new).await }.boxed()
    }

    fn beginning(&self, id: Id, have: Option<u64>) -> Option<Beginning> {
        let found = self.0.device_begins_shell(&terminal(id), have)?;
        Some(Beginning {
            place: found.place,
            modes: found.modes,
            end: found.end,
            is_cut: found.is_cut,
        })
    }

    fn read(&self, id: Id, from: u64, most: usize) -> Read {
        match self.0.device_reads_shell(&terminal(id), from, most) {
            ShellRead::Bytes(bytes) => Read::Bytes(bytes),
            ShellRead::Behind => Read::Behind,
            ShellRead::Gone => Read::Gone,
        }
    }

    fn type_in(&self, id: Id, bytes: Vec<u8>, is_over: Arc<AtomicBool>) -> BoxFuture<'static, ()> {
        self.0.device_types(&terminal(id), bytes, is_over).boxed()
    }

    fn use_at(&self, id: Id, size: (u16, u16)) {
        self.0.device_uses_shell(&terminal(id), size);
    }

    fn is_used_here(&self, id: Id) -> bool {
        self.0.is_shell_used_here(&terminal(id))
    }

    fn leave(&self, id: Id) {
        self.0.device_leaves_shell(&terminal(id));
    }

    fn redraw(&self, id: Id) {
        let core = self.0.clone();
        tokio::spawn(async move { core.redraw_shell(&terminal(id)).await });
    }

    fn close(&self, id: Id) {
        self.0.device_closes_shell(&terminal(id));
    }

    fn close_all_of(&self, device: Option<&str>) {
        self.0.close_shells_of(device);
    }
}

/// What a device hears of the terminals. `named`: when they were said to be
/// different last, because one that no device looks at wrote something.
/// Which program is in front may be another one then.
fn shell_change(core: &Core, told: BusMsg, named: &mut Option<Instant>) -> Option<Change> {
    match told {
        BusMsg::TerminalOutput { id, .. } if core.is_shell_watched(&id) => {
            Some(Change::Shell(wire_id(&id)?, ShellChange::Wrote))
        }
        BusMsg::TerminalOutput { .. } => {
            let is_soon = named.is_some_and(|at| at.elapsed() < NAMES_PAUSE);
            if is_soon {
                return None;
            }
            *named = Some(Instant::now());
            Some(Change::Shells)
        }
        // (A device's own size is no news to it.)
        BusMsg::TerminalSized {
            id,
            cols,
            rows,
            is_elsewhere: false,
        } => Some(Change::Shell(
            wire_id(&id)?,
            ShellChange::UsedHere((cols, rows)),
        )),
        BusMsg::TerminalExited { id, code } => {
            Some(Change::Shell(wire_id(&id)?, ShellChange::Ended(code)))
        }
        BusMsg::TerminalsChanged => Some(Change::Shells),
        // Pages, simulators: no device's business.
        _ => None,
    }
}

struct OnCore {
    core: Arc<Core>,
    /// Where a device's files wait for their message.
    received: PathBuf,
    /// For the keys and files of each `sshd` for another machine's agent.
    ssh: PathBuf,
    pictures: SmallPictures,
    screen: Arc<aere_door::HostScreen>,
}

impl Engine for OnCore {
    fn ask(&self, request: Request) -> BoxFuture<'_, Result<Response, ErrorBody>> {
        self.core.handle_device(request, &self.received).boxed()
    }

    fn new_chat(
        &self,
        new: NewChat,
    ) -> BoxFuture<'_, Result<Made<loft_protocol::Thread>, ErrorBody>> {
        let folder = new.folder.map(|folder| (folder, new.is_own_copy));
        let made = (self.core).device_thread(new.id, new.project.as_ref(), new.agent, folder);
        std::future::ready(made.map(as_made)).boxed()
    }

    fn goes_on(
        &self,
        id: ThreadId,
        from: ThreadId,
        agent: HarnessId,
    ) -> BoxFuture<'_, Result<Made<Thread>, ErrorBody>> {
        async move {
            let made = self.core.device_goes_on(id, &from, agent).await;
            made.map(as_made)
        }
        .boxed()
    }

    fn goes_back(
        &self,
        before: Thread,
        had: Option<String>,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let thread = before.id.clone();
            let back = self.core.device_goes_back(before, had).await;
            if let Err(err) = &back {
                tracing::warn!(%thread, err = %err.message, "a thread keeps the agent that didn't get its message");
            }
            back
        }
        .boxed()
    }

    fn went_on(&self, from: ThreadId, to: ThreadId) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let went = self.core.device_went_on(&from, &to).await;
            if let Err(err) = &went {
                tracing::warn!(thread = %from, err = %err.message, "a chat that another one goes on with stays open");
            }
            went
        }
        .boxed()
    }

    fn new_project(&self, new: NewProject) -> BoxFuture<'_, Result<Made<Project>, ErrorBody>> {
        let made = (self.core).device_project(new.id, &new.name, new.folder, new.icon);
        std::future::ready(made.map(as_made)).boxed()
    }

    fn look(&self, topic: Topic) -> BoxFuture<'_, Result<Snapshot, ErrorBody>> {
        std::future::ready(self.core.device_look(&topic)).boxed()
    }

    fn open_requests(&self) -> BoxFuture<'_, Result<Vec<RuntimeRequest>, ErrorBody>> {
        std::future::ready(self.core.open_requests()).boxed()
    }

    fn follow(&self) -> BoxStream<'static, Change> {
        let core = &self.core;
        let shells = (core.clone(), None);
        let all = (
            shells,
            core.subscribe(),
            core.config_changes(),
            core.key_changes(),
            core.sign_in_changes(),
            core.machine_work_changes(),
        );
        futures::stream::unfold(all, |mut all| async move {
            let ((core, named), bus, settings, keys, sign_ins, work) = &mut all;
            loop {
                let told = tokio::select! {
                    told = bus.recv() => told,
                    Ok(()) = settings.changed() => return Some((Change::Settings, all)),
                    Ok(()) = keys.changed() => return Some((Change::Settings, all)),
                    Ok(()) = sign_ins.changed() => return Some((Change::SignIns, all)),
                    Ok(()) = work.changed() => return Some((Change::Work, all)),
                };
                let change = match told {
                    Ok(BusMsg::Event(event)) => Change::Event(event),
                    Ok(BusMsg::Delta(delta)) => Change::Delta(delta),
                    Ok(BusMsg::AgentChanged { agent }) => Change::Agent(agent),
                    Ok(told) => match shell_change(core, told, named) {
                        Some(change) => change,
                        None => continue,
                    },
                    Err(broadcast::error::RecvError::Lagged(_)) => Change::Missed,
                    Err(broadcast::error::RecvError::Closed) => return None,
                };
                return Some((change, all));
            }
        })
        .boxed()
    }

    fn agents(&self) -> Vec<HarnessId> {
        self.core.harness_ids()
    }

    fn has_usual(&self, agent: &HarnessId) -> bool {
        loft_core::has_settings(agent)
    }

    fn usual(&self, agent: &HarnessId) -> Usual {
        let (model, effort) = self.core.device_usual(agent);
        Usual {
            model,
            effort,
            mode: self.core.default_mode(agent),
        }
    }

    fn set_usual(
        &self,
        agent: HarnessId,
        change: UsualChange,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        let usual = match change {
            UsualChange::Model(model) => DeviceUsual::Model(model),
            UsualChange::Effort(effort) => DeviceUsual::Effort(effort),
            UsualChange::Mode(mode) => DeviceUsual::Mode(mode),
        };
        std::future::ready(self.core.set_device_usual(&agent, usual)).boxed()
    }

    fn answers_projects(&self) -> bool {
        self.core.answers_projects()
    }

    fn set_answers_projects(&self, on: bool) -> BoxFuture<'_, Result<(), ErrorBody>> {
        std::future::ready(self.core.set_answers_projects(on)).boxed()
    }

    fn keys(&self) -> Vec<ServiceKey> {
        self.core.device_keys()
    }

    fn put_key(&self, key: NewKey, anyway: bool) -> BoxFuture<'_, Result<(), NotKept>> {
        let key = match key {
            NewKey::Key(service, key) => DeviceKey::Key(service, key),
            NewKey::Own(agent, service, key) => DeviceKey::Own(agent, service, key),
            NewKey::Server(server, address, key) => DeviceKey::Server(server, address, key),
        };
        async move {
            let kept = self.core.put_device_key(key, anyway).await;
            kept.map_err(|(why, may_insist)| NotKept { why, may_insist })
        }
        .boxed()
    }

    fn remove_key(
        &self,
        agent: Option<HarnessId>,
        service: KeyService,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        self.core.remove_device_key(agent, service).boxed()
    }

    fn sign_in_of(&self, agent: HarnessId) -> BoxFuture<'_, Option<AccountState>> {
        async move { self.core.device_sign_in(&agent).await }.boxed()
    }

    fn sign_ins(&self) -> Vec<SignInOffer> {
        self.core.sign_in_offers()
    }

    fn signing_in(&self, phone: &str) -> Vec<SignIn> {
        self.core.sign_ins_of(phone)
    }

    fn sign_in(&self, phone: &str, run: Id, ask: SignInAsk) -> Result<(), String> {
        self.core.sign_in_from_afar(phone, run, ask)
    }

    fn look_at_sign_ins(&self) {
        self.core.look_at_sign_ins();
    }

    fn forget_phone(&self, phone: &str) {
        self.core.forget_phone(phone);
    }

    fn agent(
        &self,
        agent: HarnessId,
        read: AgentRead,
    ) -> BoxFuture<'_, Result<AgentHas, ErrorBody>> {
        self.core.device_agent(agent, read).boxed()
    }

    fn plugin_agents(&self) -> Vec<HarnessId> {
        self.core.device_plugin_agents()
    }

    fn change_agent(
        &self,
        agent: HarnessId,
        item: AgentItem,
        change: RowChange,
        is_over: Arc<AtomicBool>,
    ) -> BoxFuture<'_, Result<Option<String>, ErrorBody>> {
        let done = self.core.change_device_agent(agent, item, change, is_over);
        done.boxed()
    }

    fn small_picture(
        &self,
        project: Option<ProjectId>,
        logo: String,
    ) -> BoxFuture<'_, Option<SmallPicture>> {
        let work = async move {
            let key = (project, logo);
            if let Some(kept) = self.pictures.kept(&key) {
                return kept;
            }
            let (project, logo) = &key;
            let picture = self.core.device_picture(project.as_ref(), logo.clone());
            let picture = picture.await?;
            self.pictures.of(key, picture).await
        };
        work.boxed()
    }

    fn setup(&self, project: ProjectId) -> BoxFuture<'_, Result<Setup, ErrorBody>> {
        async move { self.core.device_setup(&project).await }.boxed()
    }

    fn change_setup(
        &self,
        project: ProjectId,
        change: SetupChange,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move { self.core.change_device_setup(&project, change).await }.boxed()
    }

    fn instructions(&self, project: ProjectId) -> BoxFuture<'_, Result<String, ErrorBody>> {
        async move { self.core.device_instructions(&project).await }.boxed()
    }

    fn instruct(
        &self,
        project: ProjectId,
        text: String,
        over: String,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let done = self.core.set_device_instructions(&project, text, over);
            done.await
        }
        .boxed()
    }

    fn set_agents_may(
        &self,
        project: ProjectId,
        may: AgentsMay,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move { self.core.set_device_agents_may(&project, may).await }.boxed()
    }

    fn pick_model(
        &self,
        project: ProjectId,
        seat: Seat,
        agent: HarnessId,
        model: Option<String>,
    ) -> BoxFuture<'_, Result<(), ErrorBody>> {
        async move {
            let done = self.core.pick_device_model(&project, seat, &agent, model);
            done.await
        }
        .boxed()
    }

    fn is_chats(&self, project: &Project) -> bool {
        self.core.holds_chats(project)
    }

    fn chats(&self) -> BoxFuture<'_, Result<ProjectId, ErrorBody>> {
        std::future::ready(self.core.chats_place()).boxed()
    }

    fn remembers(&self) -> bool {
        self.core.chats_remember()
    }

    fn set_remembers(&self, on: bool) -> BoxFuture<'_, Result<(), ErrorBody>> {
        std::future::ready(self.core.set_chats_remember(on).map(|_| ())).boxed()
    }

    fn artifacts(
        &self,
        project: ProjectId,
    ) -> BoxFuture<'_, Result<Vec<(ArtifactInfo, bool)>, ErrorBody>> {
        async move { self.core.device_artifacts(&project).await }.boxed()
    }

    fn artifact(&self, id: Uuid) -> BoxFuture<'_, Result<Option<MadeThing>, ErrorBody>> {
        async move {
            let found = self.core.device_artifact(id).await?;
            Ok(found.map(|one| MadeThing {
                project: one.project,
                title: one.title,
                kind: one.kind,
                versions: one
                    .versions
                    .into_iter()
                    .map(|one| MadeVersion {
                        version: one.version,
                        by: one.by,
                        note: one.note,
                        at_ms: one.at_ms,
                        file: one.entry,
                        view: one.view,
                        stamp: one.stamp,
                    })
                    .collect(),
                is_alone: one.is_alone,
                picture: one.picture,
                stamp: one.stamp,
                change: one.change,
                comments: one.comments,
                is_working: one.is_working,
            }))
        }
        .boxed()
    }

    fn artifact_file(
        &self,
        id: Uuid,
        version: u32,
        file: String,
    ) -> BoxFuture<'_, Result<Option<ServedFile>, ErrorBody>> {
        async move {
            let found = self.core.device_artifact_file(id, version, file).await?;
            Ok(found.map(|(mime, data, stamp)| ServedFile { mime, data, stamp }))
        }
        .boxed()
    }

    fn work_here(&self) -> Option<WorkHere> {
        self.core.machine_work_here()
    }

    fn work(
        &self,
        opening: WorkOpening,
    ) -> BoxFuture<'static, Result<Box<dyn Line>, BytesProblem>> {
        machine_lines::work_here(self.core.clone(), self.ssh.clone(), opening).boxed()
    }

    fn shells(&self) -> Arc<dyn Shells> {
        Arc::new(OnTerminals(self.core.clone()))
    }

    fn own_port(&self, port: u16) -> bool {
        let web = self.core.config().web;
        web.port != 0 && web.port == port
    }

    fn screen(&self) -> Arc<dyn Screen> {
        self.screen.clone()
    }

    fn guest_browser(
        &self,
        guest: aere_door::GuestBrowser,
    ) -> BoxFuture<'static, Result<String, String>> {
        let core = self.core.clone();
        async move {
            core.guest_browser(
                &guest.machine,
                &guest.chat,
                &guest.agent,
                &guest.step,
                &guest.allowed,
            )
            .await
            .map(|value| value.to_string())
        }
        .boxed()
    }

    fn guest_chat_ended(&self, guest: aere_door::GuestChat) -> BoxFuture<'static, ()> {
        let core = self.core.clone();
        async move {
            core.guest_chat_ended(&guest.machine, &guest.chat).await;
        }
        .boxed()
    }
}

fn as_made<T>((one, is_new): (T, bool)) -> Made<T> {
    if is_new {
        Made::New(one)
    } else {
        Made::There(one)
    }
}

fn find_tailscale(core: &Core) -> Option<PathBuf> {
    let env = core.env();
    let path = env.get("PATH").map(String::as_str).unwrap_or_default();
    loft_config::which("tailscale", path).or_else(|| {
        // The app from the App Store puts nothing in PATH.
        let app = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        (cfg!(target_os = "macos") && app.is_file()).then_some(app)
    })
}

const UNNAMED: &str = "Computer";

/// What people call this computer.
fn machine_name() -> String {
    let name = if cfg!(target_os = "macos") {
        std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    } else if cfg!(windows) {
        std::env::var("COMPUTERNAME").ok()
    } else {
        std::fs::read_to_string("/etc/hostname").ok()
    };
    let name = name.unwrap_or_default();
    match name.trim() {
        "" => UNNAMED.to_owned(),
        name => name.to_owned(),
    }
}
