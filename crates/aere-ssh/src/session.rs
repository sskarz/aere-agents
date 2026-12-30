//! On the machine an agent works on: one `ssh` of it. The system's own `sshd` serves the one connection as this account, as it does without
//! remote login too, and ends with it.
//!
//! Apple's `sshd` serves only a TCP connection (over a pipe or a Unix socket it gives up after the key), so it gets one end of a loopback
//! connection made for it alone. Nothing listens once that is made, and one that somebody else got to first isn't used.

use std::fs::Permissions;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use aere_secure::{SshKey, SshPublicKey};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::net::TcpStream;
use tokio::net::tcp::{ReadHalf, WriteHalf};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout};

use crate::processes::{self, Process};
use crate::{Opening, files};

const PROGRAM: &str = "/usr/sbin/sshd";
/// How long to wait for the one end to reach the other.
const JOIN_TIME: Duration = Duration::from_secs(1);
/// Of its bytes, on their way through.
const PIECE: usize = 32 * 1024;
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// Dropped, all of it ends at once.
pub struct Session {
    sshd: Child,
    /// What `ssh` there says and hears. Closed only after it was looked at what runs: an `sshd` that is gone by then no longer tells whose a
    /// command is.
    line: TcpStream,
    /// Its keys and its file.
    _folder: TempDir,
}

impl Session {
    /// Whether this machine has what it takes.
    pub fn is_possible() -> bool {
        Path::new(PROGRAM)
            .metadata()
            .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    }

    /// It writes some small files and starts a program: on a thread that may wait, in a tokio runtime. `parent`: a folder that agents here
    /// can't write in, whatever sandbox they are in. Who changes these files before `sshd` has read them says what it runs.
    pub fn start(opening: &Opening, parent: &Path) -> io::Result<Self> {
        let key = SshPublicKey::read(&opening.key).ok_or_else(|| wrong("that isn't a key"))?;
        let folder = tempfile::Builder::new()
            .prefix("aere-ssh-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(parent)?;
        let path = folder.path().canonicalize()?;
        let path = path.to_str().ok_or_else(|| wrong("its folder's name"))?;
        let config = files::host(path).ok_or_else(|| wrong("its folder's name"))?;
        for (name, text) in [
            ("host", SshKey::new().private_file().as_str()),
            ("key", &format!("{}\n", key.line())),
            ("config", &config),
        ] {
            write(&folder.path().join(name), text)?;
        }
        make_its_folder();
        let (ours, theirs) = pair(&TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?)?;
        let theirs = OwnedFd::from(theirs);
        let sshd = Command::new(PROGRAM)
            .args(["-i", "-f", &format!("{path}/config")])
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdin(Stdio::from(theirs.try_clone()?))
            .stdout(Stdio::from(theirs))
            .stderr(Stdio::null())
            .spawn()?;
        ours.set_nonblocking(true)?;
        Ok(Self {
            sshd,
            line: TcpStream::from_std(ours)?,
            _folder: folder,
        })
    }

    /// The two directions of it. When nothing more comes from there, don't shut the second one: that is what [`Self::end`] is for. The end of
    /// the first one is that `sshd` has ended by itself.
    pub fn line(&mut self) -> (ReadHalf<'_>, WriteHalf<'_>) {
        self.line.split()
    }

    /// The other side is gone, or the person took the yes back. A command without a terminal goes on when its `ssh` is gone: one that was
    /// cut off is asked to end, and after `patience` made to. One that ended by itself has left its `sshd`, and so has what it was told to
    /// leave running.
    pub async fn end(mut self, patience: Duration) {
        let mut left = self.ask_to_end();
        let until = Instant::now() + patience;
        // (What they start while they end is theirs too, also once they are gone.)
        while processes::look_again(&mut left) && Instant::now() < until {
            sleep(LOOK_EVERY).await;
        }
        processes::kill(&left);
        // (Its keys go when it no longer reads them.)
        timeout(JOIN_TIME, self.sshd.wait()).await.ok();
    }

    /// The other end of it, for whoever carries its bytes away: a task has the session, and ends it when what is answered here is dropped, or
    /// once either side is through. `patience`: as for [`Self::end`]. `meanwhile` is
    /// dropped once all of it is gone.
    pub fn serve<M: Send + 'static>(
        mut self,
        patience: Duration,
        meanwhile: M,
    ) -> impl AsyncRead + AsyncWrite + Send + Unpin + use<M> {
        let (ours, theirs) = tokio::io::duplex(PIECE);
        let (held, is_left) = oneshot::channel();
        tokio::spawn(async move {
            {
                let (mut from_there, mut to_there) = tokio::io::split(theirs);
                let (mut says, mut hears) = self.line();
                // (The end of what comes is not passed on: `sshd` would leave by itself, and with it whose a command is.)
                let comes = tokio::io::copy(&mut from_there, &mut hears);
                let goes = tokio::io::copy(&mut says, &mut to_there);
                tokio::select! {
                    _ = comes => {}
                    _ = goes => {}
                    _ = is_left => {}
                }
            }
            self.end(patience).await;
            drop(meanwhile);
        });
        Held { ours, _held: held }
    }

    fn ask_to_end(&mut self) -> Vec<Process> {
        // `None`: it ended, and its number may be somebody else's by now.
        let Some(sshd) = self.sshd.id().and_then(|id| i32::try_from(id).ok()) else {
            return Vec::new();
        };
        if !matches!(self.sshd.try_wait(), Ok(None)) {
            return Vec::new();
        }
        let mut left = processes::under(sshd);
        // Also what one that is gone already left behind: it is ended with the rest, so it is asked too.
        processes::look_again(&mut left);
        for one in left.iter().filter(|one| !one.is_sshd) {
            processes::send(one.pid, libc::SIGTERM);
        }
        // Never harder: with a terminal it leaves that one connected.
        processes::send(sshd, libc::SIGTERM);
        left
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let left = self.ask_to_end();
        processes::kill(&left);
    }
}

struct Held {
    ours: DuplexStream,
    _held: oneshot::Sender<()>,
}

impl AsyncRead for Held {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.ours).poll_read(cx, buf)
    }
}

impl AsyncWrite for Held {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.ours).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.ours).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.ours).poll_shutdown(cx)
    }
}

/// Run by root, `sshd` gives up without this folder, which on some systems only the service makes. (Nobody else needs it, or could make it.)
fn make_its_folder() {
    if cfg!(target_os = "linux") {
        let mut how = std::fs::DirBuilder::new();
        how.mode(0o755).create("/run/sshd").ok();
    }
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    let mut how = std::fs::OpenOptions::new();
    let mut file = how.write(true).create_new(true).mode(0o600).open(path)?;
    io::Write::write_all(&mut file, text.as_bytes())
}

/// The two ends of a loopback connection. Nobody else can have got one of them.
fn pair(listener: &TcpListener) -> io::Result<(std::net::TcpStream, std::net::TcpStream)> {
    let ours = std::net::TcpStream::connect_timeout(&listener.local_addr()?, JOIN_TIME)?;
    // (What is connected waits in line already, so this doesn't.)
    let (theirs, from) = listener.accept()?;
    if from != ours.local_addr()? {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "somebody else was there first",
        ));
    }
    // What is typed must not wait for more.
    ours.set_nodelay(true)?;
    theirs.set_nodelay(true)?;
    Ok((ours, theirs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_that_somebody_else_got_to_first_isnt_used() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let _stranger = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let refused = pair(&listener).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);
    }
}
