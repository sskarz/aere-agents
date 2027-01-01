//! The sites of the machines that this one opens, at ports of this computer's own loopback address
//! (`crates/aere-door/src/host/ports.rs` at the other end). Each one keeps its port, and every
//! connection of a page comes here, goes over the line that is there anyway, and comes back.
//!
//! Only loopback is opened, only while somebody asked for that site here, and only for ports that
//! [`aere_wire::may_open`] says are a program's. A port the person's own server wants is never used:
//! these begin at 43,000, where [`aere_wire::may_open`] says no.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use aere_wire::{
    LINE_WINDOW, MAX_PIECE_BYTES, MAX_STREAMS, PortMessage, PortProblem, STREAM_WINDOW,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::door::Msg;

/// Where the sites of other machines are put on this computer's loopback address.
pub(crate) const PORTS: std::ops::RangeInclusive<u16> = 43_000..=43_999;

struct Site {
    local: u16,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct State {
    /// By machine and the port on that machine: its listener on this computer's loopback.
    sites: HashMap<(String, u16), Site>,
    /// The pump of each connection, by machine and stream number.
    streams: HashMap<(String, i64), mpsc::UnboundedSender<PortMessage>>,
    /// Local ports in use now, so that two sites never share one.
    used: HashSet<u16>,
    next_port: u16,
}

pub(crate) struct Sites {
    /// To tell the door's own task what a local connection wants said on the line.
    to: mpsc::Sender<Msg>,
    state: Mutex<State>,
    next_stream: AtomicI64,
}

fn lock<T>(state: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

impl Sites {
    pub(crate) fn new(to: mpsc::Sender<Msg>) -> Arc<Self> {
        Arc::new(Self {
            to,
            state: Mutex::new(State {
                next_port: *PORTS.start(),
                ..State::default()
            }),
            next_stream: AtomicI64::new(1),
        })
    }

    /// The port on this computer where `port` of `machine` is now. It listens for it first if it
    /// didn't. `Err`: that isn't a port a page may have, or no port on this computer is free.
    pub(crate) async fn ensure(self: &Arc<Self>, machine: &str, port: u16) -> Result<u16, String> {
        if port < 1024 || !crate::host::may_open_port(port) {
            return Err("Aere opens pages from that machine only on ports from 1024 up.".into());
        }
        let key = (machine.to_owned(), port);
        if let Some(local) = lock(&self.state).sites.get(&key).map(|site| site.local) {
            return Ok(local);
        }
        for _ in 0..100 {
            let candidate = {
                let mut state = lock(&self.state);
                if let Some(local) = state.sites.get(&key).map(|site| site.local) {
                    return Ok(local);
                }
                let mut found = None;
                for _ in 0..(*PORTS.end() - *PORTS.start() + 1) {
                    let at = state.next_port;
                    state.next_port = if at >= *PORTS.end() {
                        *PORTS.start()
                    } else {
                        at + 1
                    };
                    if !state.used.contains(&at) {
                        found = Some(at);
                        break;
                    }
                }
                let Some(found) = found else {
                    return Err("Aere has no free port left for that page.".into());
                };
                state.used.insert(found);
                found
            };
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, candidate)).await;
            let Ok(listener) = listener else {
                let mut state = lock(&self.state);
                state.used.remove(&candidate);
                continue;
            };
            let mut state = lock(&self.state);
            if let Some(local) = state.sites.get(&key).map(|site| site.local) {
                state.used.remove(&candidate);
                return Ok(local);
            }
            let weak = Arc::downgrade(self);
            let its = machine.to_owned();
            let handle = tokio::spawn(async move {
                accept(listener, weak, its, port).await;
            });
            state.sites.insert(
                key.clone(),
                Site {
                    local: candidate,
                    handle,
                },
            );
            return Ok(candidate);
        }
        Err("Aere couldn't open a port for that page here. Try again.".into())
    }

    /// Something the machine said on one of these streams (`Event::Port`).
    pub(crate) fn hear(&self, machine: &str, stream: i64, message: PortMessage) {
        let sender = lock(&self.state)
            .streams
            .get(&(machine.to_owned(), stream))
            .cloned();
        if let Some(sender) = sender {
            sender.send(message).ok();
        }
    }

    /// That pump is over, or can't go on.
    pub(crate) fn forget(&self, machine: &str, stream: i64) {
        lock(&self.state)
            .streams
            .remove(&(machine.to_owned(), stream));
    }

    /// That machine was taken out here: its listeners close and its streams end.
    pub(crate) fn forget_machine(&self, machine: &str) {
        let mut state = lock(&self.state);
        let keys: Vec<_> = state
            .sites
            .keys()
            .filter(|(its, _)| its.as_str() == machine)
            .cloned()
            .collect();
        for key in keys {
            if let Some(site) = state.sites.remove(&key) {
                state.used.remove(&site.local);
                site.handle.abort();
            }
        }
        state.streams.retain(|(its, _), _| its.as_str() != machine);
    }
}

impl Drop for Sites {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.streams.clear();
        for (_, site) in state.sites.drain() {
            site.handle.abort();
        }
    }
}

async fn accept(listener: TcpListener, sites: Weak<Sites>, machine: String, port: u16) {
    loop {
        let Ok((socket, _)) = listener.accept().await else {
            return;
        };
        let Some(sites) = sites.upgrade() else {
            return;
        };
        let stream = sites.next_stream.fetch_add(1, Ordering::Relaxed);
        let (sender, mut incoming) = mpsc::unbounded_channel::<PortMessage>();
        {
            let mut state = lock(&sites.state);
            if state.streams.len() >= MAX_STREAMS {
                drop(state);
                drop(socket);
                continue;
            }
            state.streams.insert((machine.clone(), stream), sender);
        }
        let to = sites.to.clone();
        let weak = Arc::downgrade(&sites);
        let its = machine.clone();
        tokio::spawn(async move {
            to.send(Msg::SiteToMachine {
                machine: its.clone(),
                stream,
                message: PortMessage::Open {
                    port: i64::from(port),
                },
            })
            .await
            .ok();
            pump(socket, &mut incoming, &to, &its, stream).await;
            if let Some(sites) = weak.upgrade() {
                sites.forget(&its, stream);
            }
        });
    }
}

async fn pump(
    socket: TcpStream,
    incoming: &mut mpsc::UnboundedReceiver<PortMessage>,
    to: &mpsc::Sender<Msg>,
    machine: &str,
    stream: i64,
) {
    let (mut reads, mut writes) = socket.into_split();
    let mut credit = STREAM_WINDOW;
    let mut line_under_way = 0usize;
    let mut local_done = false;
    let mut remote_done = false;
    let mut buffer = vec![0u8; MAX_PIECE_BYTES];
    loop {
        tokio::select! {
            told = incoming.recv() => {
                let Some(told) = told else {
                    return;
                };
                match told {
                    PortMessage::Open { .. } => {}
                    PortMessage::Bytes { bytes } => {
                        let bytes = bytes.0;
                        if bytes.len() > MAX_PIECE_BYTES || writes.write_all(&bytes).await.is_err() {
                            break;
                        }
                        to.send(Msg::SiteToMachine {
                            machine: machine.to_owned(),
                            stream,
                            message: PortMessage::Took {
                                count: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
                            },
                        }).await.ok();
                    }
                    PortMessage::Took { count } => {
                        let count = usize::try_from(count).unwrap_or(0).min(STREAM_WINDOW);
                        credit = credit.saturating_add(count).min(STREAM_WINDOW);
                        line_under_way = line_under_way.saturating_sub(count);
                    }
                    PortMessage::Shut { problem } => {
                        remote_done = true;
                        if problem.is_some() || local_done {
                            break;
                        }
                        writes.shutdown().await.ok();
                    }
                }
            }
            read = reads.read(&mut buffer), if !local_done && credit > 0 && line_under_way < LINE_WINDOW => {
                let count = read.unwrap_or(0);
                if count == 0 {
                    local_done = true;
                    to.send(Msg::SiteToMachine {
                        machine: machine.to_owned(),
                        stream,
                        message: PortMessage::Shut { problem: None },
                    }).await.ok();
                    if remote_done {
                        break;
                    }
                    continue;
                }
                let bytes = buffer[..count].to_vec();
                credit = credit.saturating_sub(count);
                line_under_way = line_under_way.saturating_add(count);
                let sent = to.send(Msg::SiteToMachine {
                    machine: machine.to_owned(),
                    stream,
                    message: PortMessage::Bytes { bytes: bytes.into() },
                }).await;
                if sent.is_err() {
                    break;
                }
            }
        }
    }
    to.send(Msg::SiteToMachine {
        machine: machine.to_owned(),
        stream,
        message: PortMessage::Shut {
            problem: if remote_done && local_done {
                None
            } else {
                Some(PortProblem::Lost)
            },
        },
    })
    .await
    .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ports_are_never_a_servers_own() {
        assert_eq!(*PORTS.start(), 43_000);
        assert_eq!(*PORTS.end(), 43_999);
        for port in PORTS {
            assert!(!aere_wire::may_open(i64::from(port)), "{port}");
        }
    }
}
