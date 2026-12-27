// Added for Aere Agents.
//! `agentloftd attach`: another machine of the person's comes in over SSH.
//!
//! Its Aere runs this here through `ssh`, which encrypts what passes. Unlike
//! `bridge`, it doesn't make that machine the person's own app: the lines are
//! `aere-wire`'s, and the door (`crates/aere-door`) asks the person about a
//! machine it doesn't know, whoever holds the SSH sign-in.

use aere_door::Door;
use aere_wire::{Greeting, MAX_LINE_BYTES, Refusal};
use anyhow::{Context as _, Result};
use bytes::Bytes;
use futures::stream::SplitSink;
use futures::{SinkExt as _, StreamExt as _};
use loft_client::key;
use loft_config::Paths;
use loft_protocol::ClientMsg;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::codec::{Framed, LengthDelimitedCodec};

/// How long the other side may take for one line.
const SEND_TIME: Duration = Duration::from_secs(60);
/// How long what was said last may take to arrive, once it is over.
const LEAVE_TIME: Duration = Duration::from_secs(5);
/// Instead of a line, from the daemon: it is over, and nothing follows. An
/// end of the connection alone can overtake what was said before it.
const OVER: Bytes = Bytes::new();

/// The daemon's side: what comes and goes on this connection is the door's.
pub(crate) async fn serve(
    mut framed: Framed<loft_client::local::ServerStream, LengthDelimitedCodec>,
    door: Option<&Door>,
) {
    framed.codec_mut().set_max_frame_length(MAX_LINE_BYTES);
    let seat = match door {
        Some(door) => door.attach().await,
        None => None,
    };
    let Some(mut seat) = seat else {
        let no = Bytes::from(refusal(Refusal::NotOpen));
        if framed.send(no).await.is_ok() {
            leave(framed).await;
        }
        return;
    };
    loop {
        tokio::select! {
            frame = framed.next() => match frame {
                Some(Ok(line)) => seat.hear_line(line.to_vec()).await,
                _ => return,
            },
            line = seat.next_line() => {
                let Some(line) = line else {
                    break;
                };
                let sent = tokio::time::timeout(SEND_TIME, framed.send(Bytes::from(line))).await;
                if !matches!(sent, Ok(Ok(()))) {
                    return;
                }
            }
        }
    }
    leave(framed).await;
}

/// Until the command has heard it all and hangs up.
async fn leave(mut framed: Framed<loft_client::local::ServerStream, LengthDelimitedCodec>) {
    let left = async {
        if framed.send(OVER).await.is_ok() {
            while let Some(Ok(_)) = framed.next().await {}
        }
    };
    tokio::time::timeout(LEAVE_TIME, left).await.ok();
}

/// The command's side: joins stdin and stdout to it.
pub async fn run(paths: Paths) -> Result<()> {
    let mut stdout = tokio::io::stdout();
    // A mistake is told at once. What keeps an agent out is that the person
    // is asked.
    if is_an_agents() {
        stdout.write_all(&refusal(Refusal::NotForAgents)).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await?;
        std::process::exit(3);
    }
    let mut socket = crate::bridge::connect_or_start(&paths).await?;
    key::show_app(&mut socket, &paths)
        .await
        .context("show the running agentloftd its key")?;
    let mut codec = LengthDelimitedCodec::new();
    codec.set_max_frame_length(MAX_LINE_BYTES);
    let (mut to_daemon, mut from_daemon): (SplitSink<_, Bytes>, _) =
        Framed::new(socket, codec).split();
    to_daemon
        .send(serde_json::to_vec(&ClientMsg::Attach)?.into())
        .await?;
    let from_there = async {
        let mut stdin = tokio::io::BufReader::new(tokio::io::stdin());
        while let Some(line) = next_line(&mut stdin).await? {
            // An empty one says nothing, and here it would mean the end.
            if !line.is_empty() {
                to_daemon.send(line.into()).await?;
            }
        }
        anyhow::Ok(())
    };
    let to_there = async {
        while let Some(line) = from_daemon.next().await {
            let line = line?;
            if line == OVER {
                break;
            }
            stdout.write_all(&line).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
        anyhow::Ok(())
    };
    tokio::pin!(from_there, to_there);
    tokio::select! {
        result = &mut to_there => tracing::info!(?result, "the daemon says it is over"),
        result = &mut from_there => {
            let is_gone = result.is_ok();
            tracing::info!(?result, "nothing more goes to the daemon");
            // It may have said why just before.
            if !is_gone {
                tokio::time::timeout(LEAVE_TIME, to_there).await.ok();
            }
        }
    }
    // Reading stdin blocks a thread the runtime would wait for.
    std::process::exit(0);
}

/// Started by an agent of ours, or not over SSH at all.
fn is_an_agents() -> bool {
    let has = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    has(loft_config::SESSION_PASS_ENV) || has(loft_config::THREAD_ENV) || !has("SSH_CONNECTION")
}

/// The next line without its end, or `None` when there are no more. One that
/// is too long is an error: nothing after it can be trusted to be a line.
async fn next_line(
    from: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let longest = MAX_LINE_BYTES as u64 + 1;
    from.take(longest).read_until(b'\n', &mut line).await?;
    match line.pop() {
        Some(b'\n') => Ok(Some(line)),
        None => Ok(None),
        Some(_) if (line.len() as u64) < longest - 1 => Ok(None),
        Some(_) => Err(std::io::Error::other("a line is too long")),
    }
}

fn refusal(why: Refusal) -> Vec<u8> {
    aere_wire::line(&Greeting::Refused { why })
}
