// Changed for Aere Agents.
//! Startup reaper (PLAN §5.4): agent processes recorded by a previous daemon
//! that are still alive get their process group terminated.

use loft_harness::process::{SIGKILL, SIGTERM, signal_group};
use loft_store::Store;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

#[cfg(all(test, unix))]
pub(crate) fn reap_orphans(store: &Store) {
    let Ok(procs) = store.processes() else { return };
    if procs.is_empty() {
        return;
    }
    reap_entries(store, procs);
}

/// Reap a pre-read list of recorded processes in the background so daemon
/// startup never blocks socket bind on `ps` or `SIGTERM` grace waits.
pub(crate) fn reap_list(db_path: PathBuf, procs: Vec<(u32, String, i64)>) {
    if procs.is_empty() {
        return;
    }
    let Ok(store) = Store::open(&db_path) else {
        return;
    };
    reap_entries(&store, procs);
}

fn reap_entries(store: &Store, procs: Vec<(u32, String, i64)>) {
    for (pid, kind, recorded_ms) in procs {
        let info = inspect_process(pid);
        let started = info.as_ref().map(|p| p.started_ms);
        let is_later = started.is_some_and(|at| at > recorded_ms + SLACK_MS);
        // A setup can be any program, so only its beginning tells it from
        // another: it was recorded right then. (Not so if the clock was
        // changed since: then it is left alone.)
        let is_other =
            kind == loft_core::SETUP && started.is_none_or(|at| at < recorded_ms - SLACK_MS);
        if is_later || is_other {
            // Not the process recorded (it was running when recorded): the
            // pid went to another program since, maybe the user's own
            // `claude` in a terminal.
            tracing::info!(pid, %kind, "recorded pid is another process now; leaving it");
        } else if info.as_ref().is_some_and(|p| owned_by_live_daemon(p.ppid)) {
            // Another daemon's (a second home on a copy of this database,
            // say): its agents are alive and well, not ours to end.
            tracing::info!(pid, %kind, "recorded agent belongs to a live daemon; leaving it");
        } else if info
            .as_ref()
            .is_some_and(|p| matches_command(&p.command, &kind))
        {
            tracing::warn!(pid, %kind, "reaping orphaned agent process group");
            signal_group(pid, SIGTERM);
            std::thread::sleep(Duration::from_millis(500));
            if process_matches(pid, &kind) {
                signal_group(pid, SIGKILL);
            }
        }
        let _ = store.forget_process(pid);
    }
}

/// For `ps`'s whole seconds.
const SLACK_MS: i64 = 5_000;

struct ProcessInfo {
    started_ms: i64,
    ppid: u32,
    command: String,
}

/// Read `etime`, `ppid`, and `command` for `pid` in a single `ps` invocation.
fn inspect_process(pid: u32) -> Option<ProcessInfo> {
    let out = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "etime=,ppid=,command="])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let line = String::from_utf8_lossy(&out.stdout);
    let line = line.trim();
    let (etime, rest) = line.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (ppid, cmd) = rest.split_once(char::is_whitespace)?;
    let elapsed = elapsed_secs(etime)?;
    let ppid = ppid.parse::<u32>().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(ProcessInfo {
        started_ms: now.as_millis() as i64 - elapsed * 1000,
        ppid,
        command: cmd.trim_start().to_owned(),
    })
}

/// `ps`'s elapsed time, `[[dd-]hh:]mm:ss`, in seconds.
fn elapsed_secs(text: &str) -> Option<i64> {
    let (days, rest) = match text.split_once('-') {
        Some((d, rest)) => (d.parse::<i64>().ok()?, rest),
        None => (0, text),
    };
    let mut secs = 0;
    for part in rest.split(':') {
        secs = secs * 60 + part.parse::<i64>().ok()?;
    }
    Some(days * 86_400 + secs)
}

/// Whether `ppid` is a running aere-agentsd. A real orphan's daemon
/// is gone, so it hangs off launchd/init (or a subreaper) instead.
fn owned_by_live_daemon(ppid: u32) -> bool {
    if ppid <= 1 || ppid == std::process::id() {
        return false;
    }
    Command::new("ps")
        .args(["-p", &ppid.to_string(), "-o", "command="])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("aere-agentsd"))
}

/// Alive *and* still the same kind of program (guards against PID reuse).
fn process_matches(pid: u32, kind: &str) -> bool {
    let Ok(out) = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
    else {
        return false;
    };
    let cmd = String::from_utf8_lossy(&out.stdout);
    out.status.success() && matches_command(cmd.trim(), kind)
}

fn matches_command(cmd: &str, kind: &str) -> bool {
    use loft_protocol::HarnessId;

    if kind == loft_core::SETUP {
        // Any shell with any command.
        return !cmd.is_empty();
    }

    let acp_binaries: &[&str] = match kind {
        HarnessId::ANTIGRAVITY => &["agy", "antigravity"],
        HarnessId::KIRO => &["kiro-cli"],
        _ => &[],
    };
    if !acp_binaries.is_empty() {
        // These ACP processes are recorded by harness id, regardless of the CLI name.
        return cmd.split_once(" acp").is_some_and(|(binary, _)| {
            std::path::Path::new(binary)
                .file_name()
                .is_some_and(|name| acp_binaries.iter().any(|binary| name == *binary))
        });
    }
    !cmd.is_empty() && cmd.contains(kind)
}

// `ps`, `sleep` and process groups.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;

    #[test]
    fn recognizes_an_antigravity_acp_process() {
        let kind = loft_protocol::HarnessId::ANTIGRAVITY;
        assert!(matches_command("/path with spaces/agy acp --sandbox", kind));
        assert!(!matches_command("/bin/agy --version", kind));
        assert!(!matches_command("/bin/sleep agy acp", kind));
        assert!(matches_command("/bin/bash -lc npm ci", loft_core::SETUP));
        assert!(!matches_command("", loft_core::SETUP));
    }

    #[test]
    fn recognizes_a_kiro_acp_process() {
        let kind = loft_protocol::HarnessId::KIRO;
        assert!(matches_command("/path with spaces/kiro-cli acp", kind));
        assert!(!matches_command("/bin/kiro-cli chat", kind));
        assert!(!matches_command("/bin/sleep kiro-cli acp", kind));
    }

    #[test]
    fn recognizes_a_copilot_process() {
        let kind = loft_protocol::HarnessId::COPILOT;
        // It is a script of Node's or a program of its own.
        assert!(matches_command("/bin/copilot --acp --stdio", kind));
        assert!(matches_command(
            "node /lib/@github/copilot/index.js --acp",
            kind
        ));
        assert!(!matches_command("/bin/sleep 300", kind));
        assert!(!matches_command("", kind));
    }

    #[test]
    fn reaps_recorded_orphans_but_not_reused_pids() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        // An "agent" left behind by a previous daemon, in its own group.
        let mut orphan = std::process::Command::new("sleep")
            .arg("300")
            .process_group(0)
            .spawn()
            .unwrap();
        store.record_process(orphan.id(), "sleep", None).unwrap();
        // A recorded pid now used by a different program must survive.
        let me = std::process::id();
        store.record_process(me, "claude", None).unwrap();
        // So must one of the same kind started after the record (the
        // user's own agent, which got the pid of one that is gone).
        let mut reused = std::process::Command::new("sleep")
            .arg("300")
            .process_group(0)
            .spawn()
            .unwrap();
        let an_hour_ago = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
            - 3_600_000;
        store
            .record_process_at(reused.id(), "sleep", an_hour_ago)
            .unwrap();

        reap_orphans(&store);

        let status = (0..50).find_map(|_| {
            let s = orphan.try_wait().unwrap();
            if s.is_none() {
                std::thread::sleep(Duration::from_millis(50));
            }
            s
        });
        assert!(status.is_some(), "orphan was reaped");
        assert!(process_matches(me, ""), "the reused pid (us) is alive");
        assert!(
            reused.try_wait().unwrap().is_none(),
            "a later process of the same kind is alive"
        );
        let _ = reused.kill();
        assert_eq!(elapsed_secs("01:02"), Some(62));
        assert_eq!(
            elapsed_secs("2-03:04:05"),
            Some(2 * 86_400 + 3 * 3600 + 4 * 60 + 5)
        );
        assert!(store.processes().unwrap().is_empty(), "records cleared");
    }

    /// Only one that began when the setup was recorded is it.
    #[test]
    fn reaps_a_setup_and_nobody_elses_program() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let sleeps = || {
            let mut sleep = std::process::Command::new("sleep");
            sleep.arg("300").process_group(0).spawn().unwrap()
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let (mut setup, mut later, mut earlier) = (sleeps(), sleeps(), sleeps());
        store
            .record_process(setup.id(), loft_core::SETUP, None)
            .unwrap();
        // The clock was wrong when it was recorded, one way and the other.
        for (other, hours) in [(&later, -8), (&earlier, 8)] {
            store
                .record_process_at(other.id(), loft_core::SETUP, now + hours * 3_600_000)
                .unwrap();
        }

        reap_orphans(&store);

        assert!(!setup.wait().unwrap().success());
        for other in [&mut later, &mut earlier] {
            assert!(other.try_wait().unwrap().is_none());
            other.kill().unwrap();
            other.wait().unwrap();
        }
        assert!(store.processes().unwrap().is_empty());
    }

    #[test]
    fn leaves_a_live_daemons_agents_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        // A stand-in "aere-agentsd" (a shell under that name) with its agent.
        let mut daemon = std::process::Command::new("/bin/sh")
            .arg0("aere-agentsd")
            .args(["-c", "sleep 300 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(daemon.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let agent: u32 = line.trim().parse().unwrap();
        store.record_process(agent, "sleep", None).unwrap();

        reap_orphans(&store);

        assert!(
            process_matches(agent, "sleep"),
            "the live daemon's agent survives"
        );
        let _ = Command::new("kill").arg(agent.to_string()).status();
        let _ = daemon.kill();
        let _ = daemon.wait();
    }
}
