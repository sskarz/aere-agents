//! In a program of its own: it ends every group of the process.
#![cfg(unix)]

use loft_harness::process::{Asked, end_groups};
use std::io::Read as _;
use std::process::{Command, Stdio};

#[test]
fn what_is_still_asked_ends_with_the_engine() {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 600 & echo started; wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Not ours: left behind, it would hold the test run's open.
        .stderr(Stdio::null());
    let mut child = Asked::spawn(&mut cmd).unwrap();
    let mut out = child.stdout.take().unwrap();
    out.read_exact(&mut [0]).unwrap();
    // Nothing was dropped, as when the engine exits.
    end_groups();
    let (done, is_done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = out.read_to_end(&mut Vec::new());
        let _ = done.send(());
    });
    let limit = std::time::Duration::from_secs(60);
    let ended = is_done.recv_timeout(limit);
    // Now it may be.
    drop(child);
    ended.expect("something still runs");
}
