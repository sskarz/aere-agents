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
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio_util::codec::{Framed, LengthDelimitedCodec};

/// How long the other side may take for each part of a line. A slow network
/// takes a long one all the same.
const SEND_TIME: Duration = Duration::from_secs(60);
const SEND_SIZE: usize = 64 * 1024;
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
                if send(framed.get_mut(), &line, SEND_TIME).await.is_err() {
                    return;
                }
            }
        }
    }
    leave(framed).await;
}

/// As the codec does it, which waits for all of it at once. Nothing of the
/// codec's own waits to be sent then: it sends each line to its end.
async fn send(
    to: &mut (impl tokio::io::AsyncWrite + Unpin),
    line: &[u8],
    time: Duration,
) -> std::io::Result<()> {
    let length = u32::try_from(line.len()).map_err(std::io::Error::other)?;
    let length = length.to_be_bytes();
    for part in [&length[..]].into_iter().chain(line.chunks(SEND_SIZE)) {
        tokio::time::timeout(time, to.write_all(part)).await??;
    }
    tokio::time::timeout(time, to.flush()).await?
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

/// Started by an agent of ours, or by somebody on this computer.
fn is_an_agents() -> bool {
    let has = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let connection = std::env::var("SSH_CONNECTION").unwrap_or_default();
    has(loft_config::SESSION_PASS_ENV)
        || has(loft_config::THREAD_ENV)
        || !is_from_elsewhere(&connection, aere_door::is_this_machine)
}

/// `connection`: the address it comes from, its port, and the same of this
/// end. Nothing: it didn't come over SSH.
fn is_from_elsewhere(connection: &str, is_here: impl Fn(IpAddr) -> bool) -> bool {
    let from = connection.split(' ').next().unwrap_or_default();
    // "fe80::1%en0": with the network it is on.
    let from = from.split('%').next().unwrap_or_default();
    from.parse().is_ok_and(|from| !is_here(from))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    #[test]
    fn only_another_machine_comes_from_elsewhere() {
        let is_here = |address: IpAddr| {
            let own = ["192.0.2.1", "fe80::1"].map(|own| own.parse::<IpAddr>().unwrap());
            address.is_loopback() || own.contains(&address)
        };
        for (connection, expected) in [
            ("192.0.2.7 50000 192.0.2.1 22", true),
            ("fe80::7%en0 50000 fe80::1%en0 22", true),
            ("192.0.2.1 50000 192.0.2.1 22", false),
            ("fe80::1%en0 50000 fe80::1%en0 22", false),
            ("::1 50000 ::1 22", false),
            ("", false),
            ("UNKNOWN 65535 UNKNOWN 65535", false),
        ] {
            assert_eq!(
                is_from_elsewhere(connection, is_here),
                expected,
                "{connection}"
            );
        }
    }

    /// How much it was given at a time.
    struct Parts(Vec<usize>);

    impl tokio::io::AsyncWrite for Parts {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            part: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.0.push(part.len());
            Poll::Ready(Ok(part.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn a_long_line_goes_part_by_part_and_not_to_one_that_takes_nothing() {
        let line = vec![b'x'; 3 * SEND_SIZE + 5];
        let (mut here, there) = tokio::io::duplex(1_000);
        let mut there = Framed::new(there, LengthDelimitedCodec::new());
        let sent = async {
            for line in [&line[..], b"next"] {
                send(&mut here, line, Duration::from_secs(60))
                    .await
                    .unwrap();
            }
        };
        let taken = async { [there.next().await, there.next().await] };
        let ((), taken) = futures::join!(sent, taken);
        let taken = taken.map(|line| line.unwrap().unwrap());
        assert!(taken[0] == line && &taken[1][..] == b"next");
        let mut parts = Parts(Vec::new());
        send(&mut parts, &line, Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(parts.0, [4, SEND_SIZE, SEND_SIZE, SEND_SIZE, 5]);
        let stuck = send(&mut here, &line, Duration::from_millis(10)).await;
        assert_eq!(stuck.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn lines_have_an_end_and_a_length() {
        let mut long = vec![b'x'; MAX_LINE_BYTES];
        long.push(b'\n');
        let mut longer = vec![b'x'; MAX_LINE_BYTES + 1];
        longer.extend(b"\nnext\n");
        let mut from = &b"one\n\ntwo\nnot all of i"[..];
        let mut lines = Vec::new();
        while let Some(line) = next_line(&mut from).await.unwrap() {
            lines.push(line);
        }
        assert_eq!(lines, [&b"one"[..], b"", b"two"]);
        let line = next_line(&mut &long[..]).await.unwrap();
        assert_eq!(line.map(|line| line.len()), Some(MAX_LINE_BYTES));
        assert!(next_line(&mut &longer[..]).await.is_err());
    }
}
