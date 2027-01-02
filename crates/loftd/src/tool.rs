// Changed for Aere Agents: new here.
//! `aere-agentsd tool <id>`: one of a project's own MCP servers, for an agent.
//!
//! The agent starts this program and talks to it over input and output, a
//! JSON message a line. It passes each line on to the daemon, on a connection
//! of its own, and each that comes back to the agent. It knows nothing else:
//! the daemon has the tool, with its keys (`loft-core`'s
//! `project_servers.rs`).
//!
//! An agent whose server ends at once may not start at all, or say something
//! about it that nobody understands. So when the daemon can't be had, this
//! answers as a server without tools that says why.

use crate::conn::write_message;
use crate::inbox::{self, Inbox};
use aere_servers::{Heard, Hooks, MAX_MESSAGE, Server};
use anyhow::{Context as _, Result, bail};
use loft_client::local::ClientStream;
use loft_config::Paths;
use loft_core::{AgentPass, Core, OpenTool};
use loft_protocol::{ClientMsg, MAX_AGENT_FRAME_LEN, ServerMsg};
use std::io;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite};
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::sync::mpsc;

/// How long the other side may take to leave, once it is over.
const LEAVE_TIME: Duration = Duration::from_secs(5);
/// Instead of a line, from the daemon: it is over, and nothing follows.
const OVER: &[u8] = b"";

/// Ends the tool when the connection does, however that comes.
struct Ends(Arc<OnceLock<OpenTool>>);

impl Drop for Ends {
    fn drop(&mut self) {
        let server = self.0.clone();
        let end = move || {
            if let Some(server) = server.get() {
                server.end();
            }
        };
        // (It gives a program a moment.)
        let thread = std::thread::Builder::new().name("tool-end".into());
        if let Err(err) = thread.spawn(end) {
            tracing::warn!(%err, "end a tool");
        }
    }
}

/// The daemon's side: from here on this connection is the tool's.
pub(crate) async fn serve(
    mut inbox: Inbox<impl AsyncRead + Unpin>,
    mut says: impl AsyncWrite + Unpin,
    core: Arc<Core>,
    agent: &AgentPass,
    id: String,
) {
    let hello = serde_json::to_vec(&ServerMsg::Tool).unwrap_or_default();
    if write_message(&hello, &mut says).await.is_err() {
        return;
    }
    // One on its way each way: who is slower makes the other wait.
    let (hears, mut heard) = mpsc::channel(1);
    let (lines, mut to_say) = mpsc::channel::<bytes::Bytes>(1);
    let server = Arc::new(OnceLock::new());
    let _ends = Ends(server.clone());
    let thread = agent.thread().clone();
    // A thread of its own: what the tool is told may wait as long as it likes.
    let talk = move || {
        let heed = Box::new(move |what| hears.blocking_send(what).is_ok());
        let server = server.get_or_init(|| core.open_tool(&thread, &id, heed));
        while let Some(line) = to_say.blocking_recv() {
            server.say(line);
        }
        server.end();
    };
    if let Err(err) = std::thread::Builder::new().name("tool".into()).spawn(talk) {
        tracing::warn!(%err, "open a tool");
        return;
    }
    let from_agent = async {
        while let Ok(line) = inbox.next().await {
            if lines.send(line).await.is_err() {
                break;
            }
        }
    };
    let to_agent = async {
        while let Some(Heard::Line(line)) = heard.recv().await {
            if write_message(&line, &mut says).await.is_err() {
                return false;
            }
        }
        write_message(OVER, &mut says).await.is_ok()
    };
    tokio::pin!(from_agent);
    tokio::select! {
        () = &mut from_agent => {}
        is_told = to_agent => if is_told {
            // It hangs up once it has read it.
            tokio::time::timeout(LEAVE_TIME, from_agent).await.ok();
        }
    }
}

/// The agent's side: joins stdin and stdout to it.
pub async fn run(paths: Paths, id: String) -> Result<()> {
    let mut stdin = BufReader::new(tokio::io::stdin());
    match connect(&paths, id).await {
        Ok(socket) => join(socket, &mut stdin).await?,
        Err(err) => {
            tracing::warn!(err = format!("{err:#}"), "the daemon can't be had");
            alone(&mut stdin).await?;
        }
    }
    // Reading stdin blocks a thread that the runtime would wait for.
    std::process::exit(0);
}

async fn connect(paths: &Paths, id: String) -> Result<ClientStream> {
    let key = loft_client::key::from_env()
        .context("no session key: only an agent started by Aere runs this")?;
    let socket = paths.socket_file();
    let mut socket = loft_client::local::connect(&socket)
        .await
        .context("connect to aere-agentsd")?;
    loft_client::key::send(&mut socket, &key).await?;
    let ask = serde_json::to_vec(&ClientMsg::Tool { id })?;
    write_message(&ask, &mut socket).await?;
    let answer = inbox::message(&mut socket, MAX_MESSAGE).await?;
    match serde_json::from_slice(&answer)? {
        ServerMsg::Tool => Ok(socket),
        ServerMsg::Fatal(why) => bail!("refused: {}", why.message),
        _ => bail!("an answer to something else"),
    }
}

async fn join(socket: ClientStream, stdin: &mut (impl AsyncBufRead + Unpin)) -> Result<()> {
    let (mut hears, mut says) = tokio::io::split(socket);
    let from_agent = async {
        while let Some(line) = next_line(stdin).await? {
            write_message(&line, &mut says).await?;
        }
        io::Result::Ok(())
    };
    let to_agent = async {
        let mut stdout = tokio::io::stdout();
        loop {
            let line = inbox::message(&mut hears, MAX_MESSAGE).await?;
            if line == OVER {
                return io::Result::Ok(());
            }
            print(&mut stdout, line).await?;
        }
    };
    let result = tokio::select! {
        result = from_agent => result,
        result = to_agent => result,
    };
    tracing::info!(?result, "a tool is over");
    Ok(())
}

/// Without the daemon.
async fn alone(stdin: &mut (impl AsyncBufRead + Unpin)) -> Result<()> {
    let (says, mut said) = mpsc::unbounded_channel();
    let hooks = Hooks {
        heard: Box::new(move |what| says.send(what).is_ok()),
        told: Box::new(|_| {}),
        renew: None,
    };
    let why = "Aere can’t be reached, so this tool can’t be used now.";
    let server = Server::without("The tool", why, hooks);
    let mut stdout = tokio::io::stdout();
    while let Some(line) = next_line(stdin).await? {
        server.say(line);
        while let Ok(Heard::Line(line)) = said.try_recv() {
            print(&mut stdout, line).await?;
        }
    }
    Ok(())
}

async fn print(to: &mut (impl AsyncWrite + Unpin), mut line: Vec<u8>) -> io::Result<()> {
    line.push(b'\n');
    to.write_all(&line).await?;
    to.flush().await
}

/// The agent's next message, without its end. `None`: there is no more.
async fn next_line(from: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    loop {
        let mut line = Vec::new();
        let longest = MAX_AGENT_FRAME_LEN as u64 + 1;
        if from.take(longest).read_until(b'\n', &mut line).await? == 0 {
            return Ok(None);
        }
        let end = line.trim_ascii_end().len();
        line.truncate(end);
        if line.len() > MAX_AGENT_FRAME_LEN {
            return Err(io::Error::other("a message is too long"));
        }
        if !line.is_empty() {
            return Ok(Some(line));
        }
    }
}
