//! This machine's own loopback sites, for a page on another machine ([`PortMessage`]).
//!
//! Only another computer of the person's that was allowed here may open one, and only a port that
//! [`crate::host::may_open_port`] says is a program's ([`Host::may_use_ports`] in `grants.rs`). Each
//! one is a TCP connection to `127.0.0.1:<port>` or `[::1]:<port>` here; it never goes out to this
//! machine's network, never to one of Aere's own door ports, and never to the engine's `[web]` port.

use std::collections::{BTreeMap, VecDeque};

use aere_secure::Now;
use aere_wire::{
    Event, LINE_WINDOW, MAX_PIECE_BYTES, MAX_STREAMS, PortMessage, PortProblem, STREAM_WINDOW,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;

use super::{Host, Out};

/// What a port stream of one connection is doing.
struct Stream {
    /// Bytes the device sent that the socket hasn't taken yet.
    from_device: usize,
    /// Bytes read from the socket that haven't been sent to the device yet.
    from_socket: VecDeque<Vec<u8>>,
    /// Bytes sent to the device that it hasn't taken yet.
    sent_under_way: usize,
    /// The device said it sends nothing more.
    device_shut: bool,
    /// The socket said it sends nothing more.
    socket_ended: bool,
    /// The device was told that this stream is over.
    said_shut: bool,
}

impl Stream {
    fn new() -> Self {
        Self {
            from_device: 0,
            from_socket: VecDeque::new(),
            sent_under_way: 0,
            device_shut: false,
            socket_ended: false,
            said_shut: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Rooms {
    /// By connection and the stream number the device chose.
    streams: BTreeMap<(u64, i64), Stream>,
}

/// What the socket task tells [`Host`] happened.
pub(crate) enum FromSocket {
    /// Some bytes reached the socket.
    Wrote(usize),
    /// The socket sent these bytes.
    Bytes(Vec<u8>),
    /// The socket ended (`None`), or broke (`Some`).
    Ended(Option<PortProblem>),
}

/// What the host tells the socket task to do.
pub(crate) enum ToSocket {
    Write(Vec<u8>),
    /// The device took this many bytes, so this many more may be read.
    Credit(usize),
    /// The device sends nothing more (`None`), or this stream is over (`Some`).
    Shut(Option<PortProblem>),
}

impl Host {
    /// A `Request::Port` from a device. Whether it may is asked again here, at every message, in
    /// [`Host::may_use_ports`] and [`crate::host::may_open_port`].
    pub(super) fn hear_port(
        &mut self,
        conn: u64,
        device: &str,
        is_phone: bool,
        stream: i64,
        message: PortMessage,
        _now: Now,
    ) {
        if !self.may_use_ports(device, is_phone) {
            if matches!(message, PortMessage::Open { .. }) {
                self.shut(conn, stream);
            }
            return;
        }
        match message {
            PortMessage::Open { port } => {
                let port = u16::try_from(port).ok().filter(|port| {
                    crate::host::may_open_port(*port) && !self.engine.own_port(*port)
                });
                let Some(port) = port else {
                    return self.shut(conn, stream);
                };
                let is_ours = self.ports.streams.contains_key(&(conn, stream));
                let count = self
                    .ports
                    .streams
                    .keys()
                    .filter(|(it, _)| *it == conn)
                    .count();
                if is_ours || count >= MAX_STREAMS {
                    return self.shut(conn, stream);
                }
                self.ports.streams.insert((conn, stream), Stream::new());
                self.out.push(Out::PortOpen { conn, stream, port });
            }
            PortMessage::Bytes { bytes } => {
                let bytes = bytes.0;
                let ok = self.ports.streams.get_mut(&(conn, stream)).map(|one| {
                    let is_open = !one.device_shut && !one.socket_ended && !one.said_shut;
                    if !is_open || bytes.len() > MAX_PIECE_BYTES {
                        return false;
                    }
                    one.from_device = one.from_device.saturating_add(bytes.len());
                    one.from_device <= STREAM_WINDOW + 2 * MAX_PIECE_BYTES
                });
                match ok {
                    None => {}
                    Some(false) => self.fail_port(conn, stream, PortProblem::Refused),
                    Some(true) => self.out.push(Out::PortWrite {
                        conn,
                        stream,
                        bytes,
                    }),
                }
            }
            PortMessage::Took { count } => {
                let Ok(took) = usize::try_from(count) else {
                    return;
                };
                if took == 0 {
                    return;
                }
                let took = {
                    let Some(one) = self.ports.streams.get_mut(&(conn, stream)) else {
                        return;
                    };
                    let took = took.min(one.sent_under_way);
                    if took == 0 {
                        return;
                    }
                    one.sent_under_way -= took;
                    took
                };
                self.out.push(Out::PortCredit {
                    conn,
                    stream,
                    count: took,
                });
                self.flush_port(conn, stream);
            }
            PortMessage::Shut { problem } => {
                let Some(one) = self.ports.streams.get_mut(&(conn, stream)) else {
                    return;
                };
                if let Some(problem) = problem {
                    self.fail_port(conn, stream, problem);
                    return;
                }
                if std::mem::replace(&mut one.device_shut, true) {
                    return;
                }
                self.out.push(Out::PortShut {
                    conn,
                    stream,
                    problem: None,
                });
            }
        }
    }

    /// The socket task says something happened.
    pub(crate) fn port_from_socket(&mut self, conn: u64, stream: i64, from: FromSocket, _now: Now) {
        let at = (conn, stream);
        match from {
            FromSocket::Wrote(count) => {
                let took = {
                    let Some(one) = self.ports.streams.get_mut(&at) else {
                        return;
                    };
                    one.from_device = one.from_device.saturating_sub(count);
                    count
                };
                if took > 0 {
                    self.say(
                        conn,
                        Event::Port {
                            stream,
                            message: PortMessage::Took {
                                count: i64::try_from(took).unwrap_or(i64::MAX),
                            },
                        },
                    );
                }
            }
            FromSocket::Bytes(bytes) => {
                if bytes.is_empty() || bytes.len() > MAX_PIECE_BYTES {
                    return;
                }
                let Some(one) = self.ports.streams.get_mut(&at) else {
                    return;
                };
                if one.socket_ended || one.said_shut {
                    return;
                }
                one.from_socket.push_back(bytes);
                self.flush_port(conn, stream);
            }
            FromSocket::Ended(problem) => {
                let existed = self.ports.streams.contains_key(&at);
                if !existed {
                    return;
                }
                // Whatever was already read goes out before the end.
                self.flush_port(conn, stream);
                self.end_port(conn, stream, problem, true);
            }
        }
    }

    /// Sends as much of what the socket read as the device's window and the line's allow.
    fn flush_port(&mut self, conn: u64, stream: i64) {
        let mut said = Vec::new();
        {
            let mut line: usize = self
                .ports
                .streams
                .iter()
                .filter(|((it, _), _)| *it == conn)
                .map(|(_, one)| one.sent_under_way)
                .sum();
            let Some(one) = self.ports.streams.get_mut(&(conn, stream)) else {
                return;
            };
            while !one.said_shut && one.sent_under_way < STREAM_WINDOW && line < LINE_WINDOW {
                let Some(next) = one.from_socket.pop_front() else {
                    break;
                };
                let piece = if next.len() > MAX_PIECE_BYTES {
                    // (Shouldn't happen: the task reads pieces no larger than this.)
                    let rest = next[MAX_PIECE_BYTES..].to_vec();
                    one.from_socket.push_front(rest);
                    next[..MAX_PIECE_BYTES].to_vec()
                } else {
                    next
                };
                if piece.is_empty() {
                    continue;
                }
                one.sent_under_way = one.sent_under_way.saturating_add(piece.len());
                line += piece.len();
                said.push(piece);
            }
        }
        for bytes in said {
            self.say(
                conn,
                Event::Port {
                    stream,
                    message: PortMessage::Bytes {
                        bytes: bytes.into(),
                    },
                },
            );
        }
    }

    /// The device broke the stream, or it may not go on: both sides end.
    fn fail_port(&mut self, conn: u64, stream: i64, problem: PortProblem) {
        self.end_port(conn, stream, Some(problem), true);
    }

    fn end_port(&mut self, conn: u64, stream: i64, problem: Option<PortProblem>, is_said: bool) {
        let at = (conn, stream);
        if self.ports.streams.remove(&at).is_none() {
            return;
        }
        self.out.push(Out::PortGone { conn, stream });
        if is_said {
            self.say(
                conn,
                Event::Port {
                    stream,
                    message: PortMessage::Shut { problem },
                },
            );
        }
    }

    /// The person took the device's right to use this machine's sites, or it left.
    pub(super) fn end_ports_of(&mut self, device: &str) {
        let conns = self.conns_of(device);
        for conn in conns {
            let streams: Vec<_> = self
                .ports
                .streams
                .keys()
                .filter(|(it, _)| *it == conn)
                .map(|(_, stream)| *stream)
                .collect();
            for stream in streams {
                self.ports.streams.remove(&(conn, stream));
                self.out.push(Out::PortGone { conn, stream });
                if self.conns.contains_key(&conn) {
                    self.say(
                        conn,
                        Event::Port {
                            stream,
                            message: PortMessage::Shut {
                                problem: Some(PortProblem::Refused),
                            },
                        },
                    );
                }
            }
        }
    }

    pub(super) fn leave_ports(&mut self, conn: u64) {
        let streams: Vec<_> = self
            .ports
            .streams
            .keys()
            .filter(|(it, _)| *it == conn)
            .map(|(_, stream)| *stream)
            .collect();
        for stream in streams {
            self.ports.streams.remove(&(conn, stream));
            self.out.push(Out::PortGone { conn, stream });
        }
    }
}

/// One port stream's TCP end. It is over when the control channel is dropped or the socket ends.
pub(crate) async fn run_socket(
    port: u16,
    mut to_socket: mpsc::UnboundedReceiver<ToSocket>,
    from_socket: mpsc::Sender<FromSocket>,
) {
    let socket = match tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await {
        Ok(socket) => socket,
        Err(_) => match tokio::net::TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port)).await
        {
            Ok(socket) => socket,
            Err(_) => {
                from_socket
                    .send(FromSocket::Ended(Some(PortProblem::NothingThere)))
                    .await
                    .ok();
                return;
            }
        },
    };
    let (mut reads, mut writes) = socket.into_split();
    let mut credit = STREAM_WINDOW;
    let mut half_closed = false;
    let mut buffer = vec![0u8; MAX_PIECE_BYTES];
    loop {
        tokio::select! {
            told = to_socket.recv() => {
                let Some(told) = told else {
                    // The line is gone, or the device left.
                    return;
                };
                match told {
                    ToSocket::Write(bytes) => {
                        if writes.write_all(&bytes).await.is_err() {
                            from_socket
                                .send(FromSocket::Ended(Some(PortProblem::Lost)))
                                .await.ok();
                            return;
                        }
                        if from_socket.send(FromSocket::Wrote(bytes.len())).await.is_err() {
                            return;
                        }
                    }
                    ToSocket::Credit(count) => {
                        credit = credit.saturating_add(count).min(STREAM_WINDOW);
                    }
                    ToSocket::Shut(None) => {
                        if !half_closed {
                            half_closed = true;
                            if writes.shutdown().await.is_err() {
                                from_socket
                                    .send(FromSocket::Ended(Some(PortProblem::Lost)))
                                    .await.ok();
                                return;
                            }
                        }
                    }
                    ToSocket::Shut(Some(problem)) => {
                        from_socket.send(FromSocket::Ended(Some(problem))).await.ok();
                        return;
                    }
                }
            }
            read = reads.read(&mut buffer), if credit > 0 => {
                let count = read.unwrap_or(0);
                if count == 0 {
                    from_socket.send(FromSocket::Ended(None)).await.ok();
                    return;
                }
                credit = credit.saturating_sub(count);
                let bytes = buffer[..count].to_vec();
                if from_socket.send(FromSocket::Bytes(bytes)).await.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_port_a_page_may_never_open_is_refused() {
        for port in [0_i64, 22, 1023, 43_000, 43_999, 65_536] {
            assert!(!aere_wire::may_open(port), "{port}");
        }
        for port in [1024_i64, 3000, 8080, 42_999, 44_000, 65_535] {
            assert!(aere_wire::may_open(port), "{port}");
            assert!(u16::try_from(port).is_ok());
        }
        for port in crate::PORTS {
            assert!(!crate::host::may_open_port(port), "door port {port}");
            assert!(aere_wire::may_open(i64::from(port)));
        }
    }
}
