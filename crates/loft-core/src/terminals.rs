// Changed for Aere Agents.
//! Daemon-owned terminals (ADR-0007): PTYs via portable-pty, a scrollback
//! ring buffer per terminal for replay, and output fanned out on the bus
//! with byte offsets so subscribers never see duplicates.

use crate::BusMsg;
use crate::device_shells::{ShellBeginning, ShellRead};
use aere_wire::TerminalModes;
use loft_protocol::{ErrorBody, ErrorCode, TerminalId, TerminalInfo};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, oneshot};

/// Scrollback kept per terminal for replay (8 MiB).
const RING_CAP: usize = 8 * 1024 * 1024;

/// A new shell is ready for a typed command once it has printed something
/// (its prompt) and then nothing for this long…
const PROMPT_QUIET: Duration = Duration::from_millis(200);
/// …or after this long whatever it printed: a shell reads what was typed
/// ahead once it gets there.
const PROMPT_WAIT: Duration = Duration::from_secs(5);
/// A shell that was just typed a command takes a moment to put it in the
/// foreground; until then it still looks idle, and isn't.
const STARTING: Duration = Duration::from_millis(600);
/// What was typed and no program has read yet. More, and nobody reads it.
const MAX_TYPED: usize = 64 * 1024 * 1024;
/// Typed at once. Between two it is looked at whether the rest still counts.
const TYPED_PIECE: usize = 1024;
/// Whoever begins to look at a terminal from another device gets this much
/// of what it wrote before.
const DEVICE_BACK: usize = 2 * 1024 * 1024;
/// It begins at a line then, if there is one so near.
const LINE_WITHIN: usize = 8 * 1024;
/// One that a device opened has nobody here who puts it away once its shell
/// ended. Those who look at it have this long to read the rest.
const KEPT_ENDED: Duration = Duration::from_secs(30);
/// Terminals that devices opened, together.
pub(crate) const MAX_OF_DEVICES: usize = 24;
/// Between two words that a terminal wrote more. A program can write a hundred
/// thousand times a second; one word for each fills the bus, and everybody on
/// it, chats too, then misses something and starts over.
const TOLD_PAUSE: Duration = Duration::from_millis(4);
/// Those that ended, so that a device that asks again isn't given a new one.
const MAX_GONE: usize = 100;

struct Ring {
    data: VecDeque<u8>,
    /// Total bytes ever written; `end - data.len()` is the ring's start.
    end: u64,
    /// What programs had switched on where the ring starts.
    modes: TerminalModes,
}

/// Something to type.
struct Typed {
    bytes: Vec<u8>,
    /// Set: what isn't in yet doesn't go in any more.
    is_over: Option<Arc<AtomicBool>>,
    /// Dropped once it is in.
    done: Option<oneshot::Sender<()>>,
}

/// A terminal that one of the person's devices opened here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Opened {
    /// The device.
    pub owner: String,
    /// The project it was opened in, where that isn't a chat's.
    pub project: Option<String>,
}

/// One as a list shows it.
#[derive(Clone, Debug)]
pub(crate) struct Listed {
    pub info: TerminalInfo,
    pub opened: Option<Opened>,
    pub began_ms: i64,
    /// The program in front, and whether that is another one than the shell.
    pub name: String,
    pub is_busy: bool,
    /// Whoever used it last sits at this computer.
    pub is_used_here: bool,
}

/// Who gives it a size.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    /// The person, who goes into it at this computer.
    Person,
    /// A window here by itself: it was made larger, or takes its own size
    /// again.
    Window,
    /// The person at another device.
    Device,
}

struct Term {
    info: Mutex<TerminalInfo>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    /// Until the first is typed: what goes in there then has a thread of its
    /// own, since a program that doesn't read holds up whoever types.
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    typist: OnceLock<mpsc::Sender<Typed>>,
    /// Bytes on their way in.
    typed: Arc<AtomicUsize>,
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    ring: Mutex<Ring>,
    /// The shell's process id: it is in the foreground while it waits at
    /// its prompt.
    #[cfg_attr(not(unix), allow(dead_code))]
    shell_pid: Option<u32>,
    /// A command is waiting for the new shell's prompt to be typed.
    typing: AtomicBool,
    /// When a command was last typed for the user.
    typed_at: Mutex<Option<Instant>>,
    opened: Option<Opened>,
    began_ms: i64,
    ended_at: Mutex<Option<Instant>>,
    has_ended: Arc<AtomicBool>,
    /// A device looks at it: it hears of whatever changes.
    is_watched: AtomicBool,
    /// The person used it on this computer since a device used it last. (What
    /// a window here does by itself is no use.)
    is_used_here: AtomicBool,
    /// The last name of a program in front.
    name: Mutex<String>,
}

impl Term {
    /// The program in front, and whether it is another one than the shell.
    fn front(&self) -> (String, bool) {
        let shell = lock(&self.info).shell.clone();
        let shell = Path::new(&shell).file_stem().unwrap_or_default();
        let mut name = lock(&self.name);
        #[cfg(unix)]
        if let Some(front) = lock(&self.master).process_group_leader()
            && Some(front) != self.shell_pid.map(|pid| pid as _)
        {
            // (Of a pipeline whose first program is done the rest still
            // runs, and nobody can say its name.)
            if let Some(found) = program_name(front) {
                *name = found;
            } else if name.is_empty() {
                *name = shell.to_string_lossy().into_owned();
            }
            return (name.clone(), true);
        }
        *name = shell.to_string_lossy().into_owned();
        (name.clone(), false)
    }

    fn type_in(&self, typed: Typed) -> Result<(), ErrorBody> {
        if self.typed.load(Ordering::Relaxed) > MAX_TYPED {
            return Err(err("nothing reads what is typed there"));
        }
        let typist = match self.typist.get() {
            Some(typist) => typist,
            None => {
                let mut writer = lock(&self.writer);
                match writer.take() {
                    Some(writer) => {
                        let typist =
                            start_typist(writer, self.typed.clone(), self.has_ended.clone())?;
                        self.typist.get_or_init(|| typist)
                    }
                    // Another one began it just now.
                    None => match self.typist.get() {
                        Some(typist) => typist,
                        None => return Err(err("write: it is closed")),
                    },
                }
            }
        };
        self.typed.fetch_add(typed.bytes.len(), Ordering::Relaxed);
        let sent = typist.send(typed);
        sent.map_err(|_| err("write: it is closed"))
    }

    /// Whether the shell is waiting at its prompt: no command of its own
    /// is in the terminal's foreground. `false` where that can't be told.
    fn idle(&self) -> bool {
        if self.typing.load(Ordering::SeqCst)
            || lock(&self.info).exited.is_some()
            || lock(&self.typed_at).is_some_and(|at| at.elapsed() < STARTING)
        {
            return false;
        }
        #[cfg(unix)]
        {
            let foreground = lock(&self.master).process_group_leader();
            foreground.is_some() && foreground == self.shell_pid.map(|pid| pid as _)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Type `command` and Enter, as the user would.
    fn type_line(&self, command: &str) {
        *lock(&self.typed_at) = Some(Instant::now());
        let _ = self.type_in(Typed {
            bytes: format!("{}\r", command.trim()).into_bytes(),
            is_over: None,
            done: None,
        });
    }
}

/// The name of the first program of process group `front`.
#[cfg(target_os = "linux")]
fn program_name(front: i32) -> Option<String> {
    let name = std::fs::read(format!("/proc/{front}/comm")).ok()?;
    let name = String::from_utf8_lossy(&name).trim_end().to_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "proc_name")]
fn program_name(front: i32) -> Option<String> {
    let mut name = [0_u8; 256];
    // SAFETY: `name` is that long, and lives until the call returns.
    let length = unsafe { libc::proc_name(front, name.as_mut_ptr().cast(), name.len() as u32) };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    Some(String::from_utf8_lossy(&name[..length.min(name.len())]).into_owned())
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn program_name(_: i32) -> Option<String> {
    None
}

/// It ends with its terminal, or once nothing takes what is typed.
fn start_typist(
    mut writer: Box<dyn Write + Send>,
    waiting: Arc<AtomicUsize>,
    has_ended: Arc<AtomicBool>,
) -> Result<mpsc::Sender<Typed>, ErrorBody> {
    let (to, typed) = mpsc::channel::<Typed>();
    let begun = std::thread::Builder::new().name("pty-typist".into());
    let begun = begun.spawn(move || {
        let mut is_open = true;
        for one in typed {
            let is_over = || {
                let is_over = one.is_over.as_ref();
                is_over.is_some_and(|over| over.load(Ordering::SeqCst))
            };
            for piece in one.bytes.chunks(TYPED_PIECE) {
                if is_open && !has_ended.load(Ordering::SeqCst) && !is_over() {
                    is_open = writer
                        .write_all(piece)
                        .and_then(|()| writer.flush())
                        .is_ok();
                }
                waiting.fetch_sub(piece.len(), Ordering::Relaxed);
            }
            drop(one.done);
        }
    });
    begun.map_err(|e| err(format!("spawn typist: {e}")))?;
    Ok(to)
}

/// The shell ended, maybe while nothing read what was typed. The system goes
/// on keeping that for whoever opens the terminal next, and while it has no
/// room the typist waits: it gets some, and sees that it is over.
fn let_typist_go(term: &Term) {
    term.has_ended.store(true, Ordering::SeqCst);
    #[cfg(unix)]
    if let Some(terminal) = lock(&term.master).as_raw_fd() {
        make_room(terminal);
    }
}

/// `terminal` is open.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(unsafe_code, reason = "tcflush")]
fn make_room(terminal: std::os::fd::RawFd) {
    // SAFETY: all it is given is the number of a file.
    unsafe { libc::tcflush(terminal, libc::TCIOFLUSH) };
    // That alone wakes nobody on Linux.
    #[cfg(target_os = "linux")]
    for flow in [libc::TCOOFF, libc::TCOON] {
        // SAFETY: the same.
        unsafe { libc::tcflow(terminal, flow) };
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn make_room(_: std::os::fd::RawFd) {}

/// Says on the bus that terminals wrote something: at once after a quiet
/// moment, else once for all that came in [`TOLD_PAUSE`]. It reads what is new
/// from the ring, whoever hears it, so nothing is lost by saying it once.
struct Teller {
    bus: broadcast::Sender<BusMsg>,
    wrote: Mutex<Wrote>,
    is_new: Condvar,
}

#[derive(Default)]
struct Wrote {
    /// Not said yet: up to where.
    ends: HashMap<TerminalId, u64>,
    has_thread: bool,
    is_over: bool,
}

impl Teller {
    fn wrote(self: &Arc<Self>, id: &TerminalId, end: u64) {
        let mut wrote = lock(&self.wrote);
        if !wrote.has_thread {
            let teller = self.clone();
            let thread = std::thread::Builder::new().name("pty-teller".into());
            if thread.spawn(move || teller.run()).is_err() {
                self.say(id.clone(), end);
                return;
            }
            wrote.has_thread = true;
        }
        let is_first = wrote.ends.is_empty();
        wrote.ends.insert(id.clone(), end);
        if is_first {
            self.is_new.notify_one();
        }
    }

    /// Its shell ended: what it wrote last is said before that.
    fn finish(&self, id: &TerminalId) {
        let mut wrote = lock(&self.wrote);
        if let Some(end) = wrote.ends.remove(id) {
            self.say(id.clone(), end);
        }
    }

    fn say(&self, id: TerminalId, end: u64) {
        let _ = self.bus.send(BusMsg::TerminalOutput { id, end });
    }

    fn run(&self) {
        loop {
            {
                let wrote = lock(&self.wrote);
                let is_quiet = |wrote: &mut Wrote| wrote.ends.is_empty() && !wrote.is_over;
                let wrote = self.is_new.wait_while(wrote, is_quiet);
                let mut wrote = wrote.unwrap_or_else(|e| e.into_inner());
                if wrote.is_over {
                    return;
                }
                // (Said while it is held, so that no end overtakes it.)
                for (id, end) in wrote.ends.drain() {
                    self.say(id, end);
                }
            }
            std::thread::sleep(TOLD_PAUSE);
        }
    }

    fn stop(&self) {
        lock(&self.wrote).is_over = true;
        self.is_new.notify_one();
    }
}

pub struct Terminals {
    bus: broadcast::Sender<BusMsg>,
    teller: Arc<Teller>,
    /// Of those that devices opened, the last that ended.
    gone: Mutex<VecDeque<TerminalId>>,
    map: Mutex<HashMap<TerminalId, Arc<Term>>>,
    /// Client-chosen keys (e.g. one per thread) → terminal, for reattach.
    keys: Mutex<HashMap<String, TerminalId>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    })
}

fn err(msg: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Internal, msg)
}

/// The shell a terminal runs: the user's login shell; on Windows,
/// PowerShell (7 if installed, else the one Windows comes with).
fn default_shell(env: &HashMap<String, String>) -> String {
    if cfg!(windows) {
        let path = env.get("PATH").map(String::as_str).unwrap_or_default();
        return ["pwsh.exe", "powershell.exe"]
            .iter()
            .find_map(|name| loft_config::which(name, path))
            .map(|found| found.to_string_lossy().into_owned())
            .unwrap_or_else(|| "powershell.exe".into());
    }
    env.get("SHELL")
        .cloned()
        .unwrap_or_else(|| "/bin/zsh".into())
}

impl Terminals {
    pub fn new(bus: broadcast::Sender<BusMsg>) -> Self {
        let teller = Teller {
            bus: bus.clone(),
            wrote: Mutex::default(),
            is_new: Condvar::new(),
        };
        Self {
            bus,
            teller: Arc::new(teller),
            gone: Mutex::default(),
            map: Mutex::default(),
            keys: Mutex::default(),
        }
    }

    pub fn open(
        &self,
        cwd: &Path,
        size: (u16, u16),
        key: Option<String>,
        command: Option<String>,
        env: &HashMap<String, String>,
    ) -> Result<TerminalInfo, ErrorBody> {
        self.open_as(TerminalId::new(), None, cwd, size, key, command, env)
    }

    /// `opened`: by a device, which made the id.
    #[expect(clippy::too_many_arguments, reason = "what a shell starts with")]
    fn open_as(
        &self,
        id: TerminalId,
        opened: Option<Opened>,
        cwd: &Path,
        (cols, rows): (u16, u16),
        key: Option<String>,
        command: Option<String>,
        env: &HashMap<String, String>,
    ) -> Result<TerminalInfo, ErrorBody> {
        self.drop_ended();
        let (bus, teller) = (self.bus.clone(), self.teller.clone());
        let shell = default_shell(env);
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows.max(2),
                cols: cols.max(2),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| err(format!("openpty: {e}")))?;
        let mut cmd = CommandBuilder::new(&shell);
        if cfg!(unix) {
            cmd.arg("-l");
        }
        cmd.cwd(cwd);
        for (k, v) in env {
            if !matches!(k.as_str(), "CLAUDECODE" | "CLAUDE_CODE_ENTRYPOINT") {
                cmd.env(k, v);
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "Aere Agents");
        if !env.contains_key("LANG") {
            cmd.env("LANG", "en_US.UTF-8");
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| err(format!("spawn {shell}: {e}")))?;
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| err(format!("pty reader: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| err(format!("pty writer: {e}")))?;

        let info = TerminalInfo {
            id: id.clone(),
            key: key.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            shell: shell.clone(),
            cols,
            rows,
            exited: None,
            is_elsewhere: false,
        };
        let term = Arc::new(Term {
            info: Mutex::new(info.clone()),
            master: Mutex::new(pair.master),
            writer: Mutex::new(Some(writer)),
            typist: OnceLock::new(),
            typed: Arc::default(),
            killer: Mutex::new(child.clone_killer()),
            ring: Mutex::new(Ring {
                data: VecDeque::new(),
                end: 0,
                modes: TerminalModes::default(),
            }),
            shell_pid: child.process_id(),
            typing: AtomicBool::new(command.is_some()),
            typed_at: Mutex::new(None),
            opened,
            began_ms: now_ms(),
            ended_at: Mutex::new(None),
            has_ended: Arc::default(),
            is_watched: AtomicBool::new(false),
            is_used_here: AtomicBool::new(false),
            name: Mutex::default(),
        });
        lock(&self.map).insert(id.clone(), term.clone());
        // A terminal previously under this key has exited: drop it.
        if let Some(key) = key
            && let Some(old) = lock(&self.keys).insert(key, id.clone())
            && let Some(old) = lock(&self.map).remove(&old)
        {
            let _ = lock(&old.killer).kill();
        }

        // Reader thread: PTY → ring buffer → bus.
        let typist = command.map(|command| (term.clone(), command));
        std::thread::Builder::new()
            .name(format!("pty-{}", &id.as_str()[..8]))
            .spawn(move || {
                pump(reader, &term, &id, &teller);
                let code = child.wait().ok().map(|s| s.exit_code() as i32);
                let_typist_go(&term);
                lock(&term.info).exited = Some(code.unwrap_or(-1));
                *lock(&term.ended_at) = Some(Instant::now());
                teller.finish(&id);
                let _ = bus.send(BusMsg::TerminalExited { id, code });
                let _ = bus.send(BusMsg::TerminalsChanged);
            })
            .map_err(|e| err(format!("spawn reader: {e}")))?;
        if let Some((term, command)) = typist {
            let typed = std::thread::Builder::new()
                .name("pty-command".into())
                .spawn({
                    let term = term.clone();
                    move || type_at_prompt(&term, &command)
                });
            if typed.is_err() {
                term.typing.store(false, Ordering::SeqCst);
            }
        }
        let _ = self.bus.send(BusMsg::TerminalsChanged);
        Ok(info)
    }

    /// Type `command` into a live terminal if its shell is waiting at the
    /// prompt (nothing of its own running); says whether it did.
    pub fn run_if_idle(&self, id: &TerminalId, command: &str) -> bool {
        let Ok(term) = self.get(id) else {
            return false;
        };
        let idle = term.idle();
        if idle {
            term.type_line(command);
        }
        idle
    }

    /// The live terminal opened under `key`, resized to the caller's grid.
    pub fn reattach(&self, key: &str, cols: u16, rows: u16) -> Option<TerminalInfo> {
        let id = lock(&self.keys).get(key).cloned()?;
        let term = self.get(&id).ok()?;
        if lock(&term.info).exited.is_some() {
            return None;
        }
        // 0×0 attaches without resizing (e.g. a CLI peeking at a UI's shell).
        // (A window that shows it isn't yet somebody who goes into it.)
        if cols > 0 && rows > 0 {
            self.resize(&id, cols, rows, false).ok()?;
        }
        let info = lock(&term.info).clone();
        Some(info)
    }

    fn get(&self, id: &TerminalId) -> Result<Arc<Term>, ErrorBody> {
        lock(&self.map)
            .get(id)
            .cloned()
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "terminal not found"))
    }

    /// `is_answer`: a window's own, to what a program asked. That is no use of
    /// it by the person.
    pub fn input(&self, id: &TerminalId, data: &[u8], is_answer: bool) -> Result<(), ErrorBody> {
        let term = self.get(id)?;
        if lock(&term.info).exited.is_some() {
            return Err(err("write: its shell has ended"));
        }
        if !is_answer {
            term.is_used_here.store(true, Ordering::SeqCst);
        }
        term.type_in(Typed {
            bytes: data.to_vec(),
            is_over: None,
            done: None,
        })
    }

    /// A window here has this size. `is_taken`: the person went into it there.
    /// Else that counts for nothing while a device uses it.
    pub fn resize(
        &self,
        id: &TerminalId,
        cols: u16,
        rows: u16,
        is_taken: bool,
    ) -> Result<(), ErrorBody> {
        let by = if is_taken { By::Person } else { By::Window };
        self.resize_as(id, cols, rows, by)
    }

    fn resize_as(&self, id: &TerminalId, cols: u16, rows: u16, by: By) -> Result<(), ErrorBody> {
        let term = self.get(id)?;
        let is_heard = {
            // (Held until all of it is done: a window and a device may say
            // theirs in the same moment.)
            let mut info = lock(&term.info);
            if by == By::Window && info.is_elsewhere {
                return Ok(());
            }
            lock(&term.master)
                .resize(PtySize {
                    rows: rows.max(2),
                    cols: cols.max(2),
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| err(format!("resize: {e}")))?;
            let is_elsewhere = by == By::Device;
            if by != By::Window {
                term.is_used_here.store(!is_elsewhere, Ordering::SeqCst);
            }
            let before = (info.cols, info.rows, info.is_elsewhere);
            (info.cols, info.rows, info.is_elsewhere) = (cols, rows, is_elsewhere);
            // Among the windows here each has the size it likes, as ever.
            let is_heard = is_elsewhere || before.2 || term.is_watched.load(Ordering::SeqCst);
            is_heard && before != (cols, rows, is_elsewhere)
        };
        if is_heard {
            self.say_size(id, &term);
        }
        Ok(())
    }

    fn say_size(&self, id: &TerminalId, term: &Term) {
        let info = lock(&term.info);
        let _ = self.bus.send(BusMsg::TerminalSized {
            id: id.clone(),
            cols: info.cols,
            rows: info.rows,
            is_elsewhere: info.is_elsewhere,
        });
    }

    // -- for the person's other devices -------------------------------------

    /// Those that run, the oldest first.
    pub(crate) fn listed(&self) -> Vec<Listed> {
        let all: Vec<_> = lock(&self.map).values().cloned().collect();
        let all = all.into_iter().filter_map(|term| {
            let info = lock(&term.info).clone();
            if info.exited.is_some() {
                return None;
            }
            let (name, is_busy) = term.front();
            Some(Listed {
                info,
                opened: term.opened.clone(),
                began_ms: term.began_ms,
                name,
                is_busy,
                is_used_here: term.is_used_here.load(Ordering::SeqCst),
            })
        });
        let mut all: Vec<_> = all.collect();
        all.sort_by(|a, b| (a.began_ms, a.info.id.as_str()).cmp(&(b.began_ms, b.info.id.as_str())));
        all
    }

    /// `Err(true)`: there are as many as there may be. `Err(false)`: that one
    /// has ended.
    pub(crate) fn may_open(&self, id: &TerminalId) -> Result<(), bool> {
        self.drop_ended();
        let map = lock(&self.map);
        // (Its shell has ended, and it is kept for whoever still reads.)
        if map.contains_key(id) || lock(&self.gone).contains(id) {
            return Err(false);
        }
        let runs = |term: &&Arc<Term>| lock(&term.info).exited.is_none();
        let of_devices = map.values().filter(|term| term.opened.is_some());
        let of_devices = of_devices.filter(runs);
        if of_devices.count() < MAX_OF_DEVICES {
            Ok(())
        } else {
            Err(true)
        }
    }

    pub(crate) fn is_running(&self, id: &TerminalId) -> bool {
        self.get(id)
            .is_ok_and(|term| lock(&term.info).exited.is_none())
    }

    pub(crate) fn open_for(
        &self,
        id: TerminalId,
        opened: Opened,
        (cwd, size): (&Path, (u16, u16)),
        key: String,
        env: &HashMap<String, String>,
    ) -> Result<(), ErrorBody> {
        let opened = Some(opened);
        self.open_as(id, opened, cwd, size, Some(key), None, env)?;
        Ok(())
    }

    /// Where a device begins to read, which has all up to `have`.
    pub(crate) fn beginning(&self, id: &TerminalId, have: Option<u64>) -> Option<ShellBeginning> {
        let term = self.get(id).ok()?;
        term.is_watched.store(true, Ordering::SeqCst);
        let ring = lock(&term.ring);
        let (length, end) = (ring.data.len(), ring.end);
        let start = end - length as u64;
        // (All up to nothing: that is nothing.)
        if let Some(have) = have.filter(|have| *have > 0)
            && (start..=end).contains(&have)
        {
            return Some(ShellBeginning {
                place: have,
                modes: String::new(),
                end,
                is_cut: false,
            });
        }
        let mut skipped = length.saturating_sub(DEVICE_BACK);
        let is_cut = start > 0 || skipped > 0;
        if is_cut {
            let near = ring.data.range(skipped..).take(LINE_WITHIN);
            let line = near.into_iter().position(|byte| *byte == b'\n');
            skipped += line.map_or(0, |line| line + 1);
        }
        let mut modes = ring.modes.clone();
        let (first, second) = ring.data.as_slices();
        modes.read(&first[..skipped.min(first.len())]);
        modes.read(&second[..skipped.saturating_sub(first.len())]);
        Some(ShellBeginning {
            place: start + skipped as u64,
            modes: modes.text(),
            end,
            is_cut,
        })
    }

    pub(crate) fn read(&self, id: &TerminalId, from: u64, most: usize) -> ShellRead {
        let Ok(term) = self.get(id) else {
            return ShellRead::Gone;
        };
        let ring = lock(&term.ring);
        let start = ring.end - ring.data.len() as u64;
        let Some(skip) = from.checked_sub(start) else {
            return ShellRead::Behind;
        };
        let skip = usize::try_from(skip).unwrap_or(usize::MAX);
        let skip = skip.min(ring.data.len());
        let until = skip.saturating_add(most).min(ring.data.len());
        ShellRead::Bytes(ring.data.range(skip..until).copied().collect())
    }

    /// Ends once it is in, or won't be any more: `is_over` was set, or the
    /// terminal is gone.
    pub(crate) fn type_from_afar(
        &self,
        id: &TerminalId,
        bytes: Vec<u8>,
        is_over: Arc<AtomicBool>,
    ) -> oneshot::Receiver<()> {
        let (done, is_done) = oneshot::channel();
        if let Ok(term) = self.get(id) {
            let _ = term.type_in(Typed {
                bytes,
                is_over: Some(is_over),
                done: Some(done),
            });
        }
        is_done
    }

    pub(crate) fn use_elsewhere(&self, id: &TerminalId, (cols, rows): (u16, u16)) {
        let _ = self.resize_as(id, cols, rows, By::Device);
    }

    /// Whoever used it last sits at this computer.
    pub(crate) fn is_used_here(&self, id: &TerminalId) -> bool {
        let term = self.get(id);
        term.is_ok_and(|term| term.is_used_here.load(Ordering::SeqCst))
    }

    /// No device looks at it any more: it is this computer's again.
    pub(crate) fn leave(&self, id: &TerminalId) {
        if let Ok(term) = self.get(id) {
            term.is_watched.store(false, Ordering::SeqCst);
            let was = std::mem::replace(&mut lock(&term.info).is_elsewhere, false);
            if was {
                self.say_size(id, &term);
            }
        }
    }

    pub(crate) fn is_watched(&self, id: &TerminalId) -> bool {
        let term = self.get(id);
        term.is_ok_and(|term| term.is_watched.load(Ordering::SeqCst))
    }

    /// One row more: a program that fills the window draws all of it again.
    /// [`Self::settle_size`] takes it back.
    pub(crate) fn stretch(&self, id: &TerminalId) {
        self.set_rows(id, 1);
    }

    pub(crate) fn settle_size(&self, id: &TerminalId) {
        self.set_rows(id, 0);
    }

    fn set_rows(&self, id: &TerminalId, more: u16) {
        let Ok(term) = self.get(id) else { return };
        let size = {
            let info = lock(&term.info);
            PtySize {
                rows: info.rows.max(2) + more,
                cols: info.cols.max(2),
                pixel_width: 0,
                pixel_height: 0,
            }
        };
        let _ = lock(&term.master).resize(size);
    }

    /// Those that this device opened, or any did.
    pub(crate) fn close_of_device(&self, device: Option<&str>) {
        let is_its = |term: &Term| {
            let opened = term.opened.as_ref();
            opened.is_some_and(|one| device.is_none_or(|device| one.owner == device))
        };
        let ids: Vec<_> = {
            let map = lock(&self.map);
            let its = map.iter().filter(|(_, term)| is_its(term));
            its.map(|(id, _)| id.clone()).collect()
        };
        for id in ids {
            let _ = self.close(&id);
        }
    }

    /// What devices opened under a key that starts with `from` is under the
    /// same with `to` now.
    pub(crate) fn move_of_devices(&self, from: &str, to: &str) {
        let mut keys = lock(&self.keys);
        let moved = keys.iter().filter_map(|(key, id)| {
            let rest = key.strip_prefix(from)?;
            let term = self.get(id).ok()?;
            term.opened
                .is_some()
                .then(|| (key.clone(), format!("{to}{rest}"), term))
        });
        for (old, new, term) in moved.collect::<Vec<_>>() {
            if let Some(id) = keys.remove(&old) {
                lock(&term.info).key = Some(new.clone());
                keys.insert(new, id);
            }
        }
        drop(keys);
        let _ = self.bus.send(BusMsg::TerminalsChanged);
    }

    /// Those of devices whose shell ended a while ago.
    fn drop_ended(&self) {
        let is_old = |term: &Term| {
            let ended = *lock(&term.ended_at);
            term.opened.is_some() && ended.is_some_and(|at| at.elapsed() >= KEPT_ENDED)
        };
        let old: Vec<_> = {
            let map = lock(&self.map);
            let old = map.iter().filter(|(_, term)| is_old(term));
            old.map(|(id, _)| id.clone()).collect()
        };
        for id in old {
            let _ = self.close(&id);
        }
    }

    pub fn close(&self, id: &TerminalId) -> Result<(), ErrorBody> {
        let term = lock(&self.map).remove(id);
        lock(&self.keys).retain(|_, t| t != id);
        if let Some(term) = term {
            if term.opened.is_some() {
                let mut gone = lock(&self.gone);
                gone.push_back(id.clone());
                let excess = gone.len().saturating_sub(MAX_GONE);
                gone.drain(..excess);
            }
            let _ = lock(&term.killer).kill();
            let _ = self.bus.send(BusMsg::TerminalsChanged);
        }
        Ok(())
    }

    /// Close every terminal whose key starts with `prefix`.
    pub fn close_prefix(&self, prefix: &str) {
        let ids: Vec<TerminalId> = lock(&self.keys)
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(_, id)| id.clone())
            .collect();
        for id in ids {
            let _ = self.close(&id);
        }
    }

    /// Whether a live terminal whose key starts with `prefix` is running
    /// something (its shell isn't waiting at the prompt).
    pub fn busy_prefix(&self, prefix: &str) -> bool {
        let ids: Vec<TerminalId> = lock(&self.keys)
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(_, id)| id.clone())
            .collect();
        ids.iter()
            .filter_map(|id| self.get(id).ok())
            .any(|t| lock(&t.info).exited.is_none() && !t.idle())
    }

    /// Shell process ids of live terminals whose key starts with `prefix`.
    pub fn pids_prefix(&self, prefix: &str) -> Vec<u32> {
        let ids: Vec<TerminalId> = lock(&self.keys)
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(_, id)| id.clone())
            .collect();
        ids.iter()
            .filter_map(|id| self.get(id).ok())
            .filter(|t| lock(&t.info).exited.is_none())
            .filter_map(|t| t.shell_pid)
            .collect()
    }

    /// Live terminals whose key starts with `prefix`, ordered by key.
    pub fn list_prefix(&self, prefix: &str) -> Vec<TerminalInfo> {
        let mut found: Vec<(String, TerminalId)> = lock(&self.keys)
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, id)| (k.clone(), id.clone()))
            .collect();
        found.sort();
        found
            .into_iter()
            .filter_map(|(_, id)| self.get(&id).ok())
            .map(|t| lock(&t.info).clone())
            .filter(|info| info.exited.is_none())
            .collect()
    }

    /// Bytes from stream offset `from` to the end, and that end. `None` if
    /// `from` is older than the ring's start (the reader fell behind).
    pub fn read_since(
        &self,
        id: &TerminalId,
        from: u64,
    ) -> Result<Option<(Vec<u8>, u64)>, ErrorBody> {
        let term = self.get(id)?;
        let ring = lock(&term.ring);
        let start = ring.end - ring.data.len() as u64;
        if from < start {
            return Ok(None);
        }
        let skip = (from - start) as usize;
        let bytes = ring
            .data
            .range(skip.min(ring.data.len())..)
            .copied()
            .collect();
        Ok(Some((bytes, ring.end)))
    }

    /// Info plus the replay buffer and the byte offset where it ends.
    pub fn snapshot(&self, id: &TerminalId) -> Result<(TerminalInfo, Vec<u8>, u64), ErrorBody> {
        let term = self.get(id)?;
        let info = lock(&term.info).clone();
        let ring = lock(&term.ring);
        let (a, b) = ring.data.as_slices();
        Ok((info, [a, b].concat(), ring.end))
    }

    pub fn shutdown(&self) {
        for (_, term) in lock(&self.map).drain() {
            let _ = lock(&term.killer).kill();
        }
    }
}

impl Drop for Terminals {
    fn drop(&mut self) {
        self.teller.stop();
    }
}

/// Type `command` into a new shell once its prompt is up. Typed any
/// sooner the shell would still run it, but the line would show twice:
/// echoed by the terminal as it arrives, then drawn again by the shell's
/// own line editor.
fn type_at_prompt(term: &Term, command: &str) {
    let started = Instant::now();
    let (mut seen, mut changed) = (0, started);
    loop {
        std::thread::sleep(Duration::from_millis(25));
        if lock(&term.info).exited.is_some() {
            break;
        }
        let end = lock(&term.ring).end;
        if end != seen {
            (seen, changed) = (end, Instant::now());
        }
        if (seen > 0 && changed.elapsed() >= PROMPT_QUIET) || started.elapsed() >= PROMPT_WAIT {
            term.type_line(command);
            break;
        }
    }
    term.typing.store(false, Ordering::SeqCst);
}

fn pump(mut reader: Box<dyn Read + Send>, term: &Term, id: &TerminalId, teller: &Arc<Teller>) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let end = {
            let mut ring = lock(&term.ring);
            let ring = &mut *ring;
            ring.data.extend(&buf[..n]);
            let excess = ring.data.len().saturating_sub(RING_CAP);
            if excess > 0 {
                let gone: Vec<u8> = ring.data.drain(..excess).collect();
                ring.modes.read(&gone);
            }
            ring.end += n as u64;
            ring.end
        };
        teller.wrote(id, end);
    }
}
