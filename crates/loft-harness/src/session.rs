// Added for Aere Agents.
//! Shared child-process session loop helpers for CLI-backed harnesses.

use crate::events::{EventSender, Input};
use crate::process::{Lines, StderrTail, configure_group, stop_child};
use crate::{HarnessEvent, ImageInput};
use anyhow::{Context as _, Result};
use base64::Engine as _;
use serde_json::Value;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncRead;
use tokio::process::{Child, Command};

/// How a harness session's event loop terminated.
pub enum RunEnd {
    /// Core asked to stop; stdin is handed back so it can be closed first.
    Shutdown(Input),
    /// The CLI closed stdout (exited or crashed).
    Eof,
}

/// Standard message when a harness executable cannot be found on `PATH`.
fn not_here(display: &str) -> String {
    format!("{display} isn't on this computer. Settings ▸ AI Agents can add it.")
}

pub fn in_path(name: &str, env: &HashMap<String, String>) -> Option<PathBuf> {
    let path = env.get("PATH").map_or("", String::as_str);
    loft_config::which(name, path)
}

pub fn find_binary(
    name: &str,
    display: &str,
    env: &HashMap<String, String>,
    explicit: Option<PathBuf>,
) -> Result<PathBuf> {
    explicit
        .or_else(|| in_path(name, env))
        .with_context(|| not_here(display))
}

pub fn resolve_home(env: &HashMap<String, String>) -> Option<PathBuf> {
    let set = |name: &str| env.get(name).filter(|v| !v.is_empty());
    Some(PathBuf::from(set("HOME").or_else(|| set("USERPROFILE"))?))
}

/// Spawn a short-lived stdio JSONL probe child (`Asked`), returning the handle,
/// stdin, and a background reader receiver.
pub fn spawn_probe_stdio(
    cmd: &mut std::process::Command,
    label: &str,
) -> Result<(
    crate::process::Asked,
    std::process::ChildStdin,
    std::sync::mpsc::Receiver<Value>,
)> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = crate::process::Asked::spawn(cmd).with_context(|| format!("spawn {label}"))?;
    let stdin = child
        .stdin
        .take()
        .with_context(|| format!("{label} stdin"))?;
    let stdout = child
        .stdout
        .take()
        .with_context(|| format!("{label} stdout"))?;
    Ok((child, stdin, crate::process::answers(stdout)))
}

pub fn spawn_session(
    binary: &Path,
    args: &[String],
    cwd: &Path,
    set_env: impl FnOnce(&mut Command),
) -> Result<Child> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    set_env(&mut cmd);
    configure_group(&mut cmd);
    cmd.spawn()
        .with_context(|| format!("spawn {}", binary.display()))
}

pub fn write_json(stdin: &Input, v: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(v).map_err(io::Error::other)?;
    line.push(b'\n');
    stdin.send(line)
}

/// Read attached images as `(mime, base64)` pairs for protocol image blocks.
pub async fn read_images(images: &[ImageInput]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for image in images {
        match tokio::fs::read(&image.path).await {
            Ok(bytes) => out.push((
                image.mime.clone(),
                base64::engine::general_purpose::STANDARD.encode(bytes),
            )),
            Err(err) => {
                tracing::warn!(path = %image.path.display(), %err, "attachment unreadable");
            }
        }
    }
    out
}

/// Read the next non-blank line from the child, returning `None` on EOF/error.
pub async fn next_line_nonempty<R: AsyncRead + Unpin>(
    events: &EventSender,
    lines: &mut Lines<R>,
) -> Option<String> {
    loop {
        match events.next_line(lines).await {
            Ok(Some(line)) if line.trim().is_empty() => continue,
            Ok(Some(line)) => return Some(line),
            Ok(None) => return None,
            Err(err) => {
                tracing::warn!(%err, "couldn't read what the agent said; ending it");
                return None;
            }
        }
    }
}

/// Shut down the child cleanly after `run` exits and emit `Exited` on EOF.
pub async fn finish_session(
    end: RunEnd,
    child: &mut Child,
    events: &EventSender,
    tail: &StderrTail,
    agent: &str,
) {
    match end {
        RunEnd::Shutdown(stdin) => {
            drop(stdin);
            stop_child(child, Duration::from_secs(2), Duration::from_secs(5)).await;
            tracing::info!(%agent, "agent session stopped");
        }
        RunEnd::Eof => {
            // It may only have closed its output.
            stop_child(child, Duration::from_secs(30), Duration::from_secs(5)).await;
            let status = child.wait().await.ok();
            tracing::info!(%agent, ?status, "agent session exited");
            events.send(HarnessEvent::Exited {
                code: status.and_then(|s| s.code()),
                stderr_tail: tail.snapshot(),
            });
        }
    }
}
