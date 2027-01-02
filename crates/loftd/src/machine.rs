// Added for Aere Agents.
//! `aere-agentsd machine <id>`: another of the person's machines, for an agent's `ssh`, which starts it as its `ProxyCommand`
//! (`docs/agents-on-other-machines.md`).
//!
//! It joins its input and output to the daemon, on a connection of its own, as it is: what goes through is `ssh`'s own and can't be read on
//! the way. Whether this chat may, and the way there, are the daemon's (`loft-core`'s `machine_work.rs`). What it says is one sentence on
//! its error output, which is `ssh`'s and so the agent's.

use crate::conn::write_message;
use crate::inbox::{self, Inbox};
use anyhow::{Context as _, Result, bail};
use bytes::Bytes;
use loft_client::local::ClientStream;
use loft_config::Paths;
use loft_core::{AgentPass, Core, MachineRun};
use loft_protocol::{ClientMsg, ErrorBody, ErrorCode, MAX_AGENT_FRAME_LEN, ServerMsg};
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

/// How long what is still under way may take, once one side is through.
const LEAVE_TIME: Duration = Duration::from_secs(5);
/// The most that goes on its way at once.
const PIECE: usize = 32 * 1024;
/// Instead of bytes: no more come from this side.
const OVER: &[u8] = b"";

/// The daemon's side: from here on this connection is that `ssh`'s.
pub(crate) async fn serve(
    mut inbox: Inbox<impl AsyncRead + Unpin>,
    mut says: impl AsyncWrite + Unpin,
    core: Arc<Core>,
    agent: &AgentPass,
    id: String,
    command: Option<String>,
) {
    // (`ssh` greets at once, and then waits.)
    let (heard, mut pieces) = mpsc::channel::<Bytes>(4);
    let mut hears = pin!(async move {
        while let Ok(piece) = inbox.next().await {
            if piece.is_empty() || heard.send(piece).await.is_err() {
                break;
            }
        }
    });
    let run = tokio::select! {
        run = core.work_on_machine(agent, &id, command) => run,
        // It didn't wait for the person.
        () = &mut hears => return,
    };
    let MachineRun {
        line,
        stopped,
        over: _over,
    } = match run {
        Ok(run) => run,
        Err(why) => {
            let no = ServerMsg::Fatal(ErrorBody::new(ErrorCode::Forbidden, why));
            let no = serde_json::to_vec(&no).unwrap_or_default();
            if write_message(&no, &mut says).await.is_ok() {
                // Until it hangs up.
                tokio::time::timeout(LEAVE_TIME, hears).await.ok();
            }
            return;
        }
    };
    let hello = serde_json::to_vec(&ServerMsg::Machine).unwrap_or_default();
    if write_message(&hello, &mut says).await.is_err() {
        return;
    }
    let (mut from_there, mut to_there) = tokio::io::split(line);
    let there = async {
        let passes = async {
            while let Some(piece) = pieces.recv().await {
                to_there.write_all(&piece).await?;
                to_there.flush().await?;
            }
            to_there.shutdown().await
        };
        let _: ((), io::Result<()>) = tokio::join!(hears, passes);
        // `ssh` is gone: nobody hears the rest.
        tokio::time::sleep(LEAVE_TIME).await;
    };
    let back = async {
        let mut piece = vec![0; PIECE];
        loop {
            let count = from_there.read(&mut piece).await.unwrap_or(0);
            // (None: it is over.)
            let is_written = write_message(&piece[..count], &mut says).await.is_ok();
            if count == 0 || !is_written {
                return;
            }
        }
    };
    tokio::select! {
        () = there => {}
        () = back => {}
        _ = stopped => {}
    }
}

/// The side of `ssh`. What it can't do it says, and then it is over.
pub async fn run(paths: Paths, id: String) -> i32 {
    match join(&paths, id).await {
        Ok(()) => 0,
        Err(err) => {
            tracing::info!(err = format!("{err:#}"), "no way to a machine");
            // (Nothing here may panic when nobody listens.)
            let _ = io::Write::write_all(&mut io::stderr(), format!("{err}\n").as_bytes());
            1
        }
    }
}

async fn join(paths: &Paths, id: String) -> Result<()> {
    let socket = connect(paths, id).await?;
    let (mut hears, mut says) = tokio::io::split(socket);
    let there = async {
        let mut stdin = tokio::io::stdin();
        let mut piece = vec![0; PIECE];
        loop {
            // (One that can't be read is over, too.)
            let count = stdin.read(&mut piece).await.unwrap_or(0);
            write_message(&piece[..count], &mut says).await?;
            if count == 0 {
                return io::Result::Ok(());
            }
        }
    };
    let back = async {
        let first = inbox::message(&mut hears, MAX_AGENT_FRAME_LEN).await;
        match serde_json::from_slice(&first.context(CUT_OFF)?).context(CUT_OFF)? {
            ServerMsg::Machine => {}
            ServerMsg::Fatal(why) => bail!(why.message),
            _ => bail!(CUT_OFF),
        }
        let mut stdout = tokio::io::stdout();
        loop {
            let piece = inbox::message(&mut hears, MAX_AGENT_FRAME_LEN).await;
            let piece = piece.context(CUT_OFF)?;
            if piece == OVER {
                return Ok(());
            }
            // Its reader is `ssh`, which is through when it doesn't read.
            if stdout.write_all(&piece).await.is_err() || stdout.flush().await.is_err() {
                return Ok(());
            }
        }
    };
    let mut back = pin!(back);
    tokio::select! {
        result = &mut back => result,
        // Its `ssh` is through, or the daemon hung up and may have said why.
        _ = there => tokio::time::timeout(LEAVE_TIME, back).await.unwrap_or(Ok(())),
    }
}

const CUT_OFF: &str = "The connection to that machine was ended.";
const NO_AERE: &str = "Aere can\u{2019}t be reached from here.";
const SANDBOX: &str =
    "A sandbox around this command keeps it from reaching Aere. It works outside the sandbox.";

async fn connect(paths: &Paths, id: String) -> Result<ClientStream> {
    let key =
        loft_client::key::from_env().context("Only an agent that Aere started can use this.")?;
    let socket = loft_client::local::connect(&paths.socket_file()).await;
    let mut socket = socket.map_err(|err| {
        // The socket is this account's own: only a sandbox forbids it.
        let is_forbidden = cfg!(unix) && err.kind() == io::ErrorKind::PermissionDenied;
        let why = if is_forbidden { SANDBOX } else { NO_AERE };
        anyhow::Error::new(err).context(why)
    })?;
    let sent = loft_client::key::send(&mut socket, &key).await;
    sent.context(NO_AERE)?;
    #[cfg(unix)]
    let command = aere_ssh::asked_of();
    #[cfg(not(unix))]
    let command = None;
    let ask = serde_json::to_vec(&ClientMsg::Machine { id, command })?;
    write_message(&ask, &mut socket).await.context(NO_AERE)?;
    Ok(socket)
}
