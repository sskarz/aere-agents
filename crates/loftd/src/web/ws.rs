// Changed for Aere Agents.
//! The WebSocket a browser session talks over: the same `ClientMsg` /
//! `ServerMsg` JSON as the Unix socket, one message per WebSocket message.
//! A browser whose hello offers [`DEFLATE`] gets large messages compressed
//! (binary, raw deflate); everything else is text.
//!
//! The upgrade needs a session and, for a cookie, our own origin (no other
//! page may open it in the user's name). The connection ends when the
//! session is revoked or expires, the listener stops, or the browser stops
//! answering pings.

use super::auth::{Authed, Revoked, Shown};
use super::http::{Body, Ctx, WsCaller};
use crate::conn::{self, Peer};
use crate::outbox::{Outbox, Stalled, WRITE_TIMEOUT};
use bytes::Bytes;
use futures::{SinkExt as _, StreamExt as _};
use http_body_util::{BodyExt as _, Empty};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use loft_core::RemotePolicy;
use loft_protocol::{ClientMsg, DEFLATE, DEFLATE_FROM, MAX_FRAME_LEN, MAX_REMOTE_FRAME_LEN};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Message, handshake::derive_accept_key};

const PING_EVERY: Duration = Duration::from_secs(25);
/// No message or pong for this long: the browser is gone.
const DEAD_AFTER: Duration = Duration::from_secs(75);

/// Close code telling the page its session is over (pair again), as
/// opposed to a dropped connection (reconnect).
pub(crate) const CLOSE_SIGNED_OUT: u16 = 4401;

/// Deflate level for large messages: 4.2 MB of thread JSON packs to 1.1 MB
/// in about 20 ms (level 6 saves 10% more in twice the time).
const DEFLATE_LEVEL: u8 = 3;

/// Whether this first message is a hello offering [`DEFLATE`].
fn offers_deflate(frame: &[u8]) -> bool {
    matches!(
        serde_json::from_slice::<ClientMsg>(frame),
        Ok(ClientMsg::Hello(hello)) if hello.capabilities.iter().any(|c| c == DEFLATE)
    )
}

/// One outgoing message: compressed when the browser can unpack it and it
/// is worth it.
fn to_message(json: Vec<u8>, deflate: bool) -> Option<Message> {
    if deflate && json.len() >= DEFLATE_FROM {
        let packed = miniz_oxide::deflate::compress_to_vec(&json, DEFLATE_LEVEL);
        return Some(Message::Binary(Bytes::from(packed)));
    }
    String::from_utf8(json).ok().map(Message::text)
}

fn refuse(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(
        http_body_util::Full::new(Bytes::from_static(message.as_bytes()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    response
}

fn header_has(request: &Request<Incoming>, name: header::HeaderName, token: &str) -> bool {
    request
        .headers()
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

/// `GET /ws`: check the caller, then switch protocols.
pub(crate) fn upgrade(mut request: Request<Incoming>, ctx: &Ctx, host: &str) -> Response<Body> {
    let Some((caller, origin_ok)) = super::http::ws_caller(ctx, request.headers(), host) else {
        return refuse(StatusCode::UNAUTHORIZED, "Sign in first.\n");
    };
    if !origin_ok {
        tracing::warn!(peer = %ctx.peer, "web access: refused a cross-site WebSocket");
        return refuse(StatusCode::FORBIDDEN, "Cross-site request refused.\n");
    }
    let key = request
        .headers()
        .get(header::SEC_WEBSOCKET_KEY)
        .map(|k| derive_accept_key(k.as_bytes()));
    let valid = header_has(&request, header::UPGRADE, "websocket")
        && header_has(&request, header::CONNECTION, "upgrade")
        && header_has(&request, header::SEC_WEBSOCKET_VERSION, "13");
    let (Some(accept), true) = (key, valid) else {
        return refuse(StatusCode::BAD_REQUEST, "Expected a WebSocket upgrade.\n");
    };

    let ctx = ctx.clone();
    let on_upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                let mut config = WebSocketConfig::default();
                // What the browser may send; what it is sent is bounded by
                // `outbox`.
                config.max_message_size = Some(MAX_REMOTE_FRAME_LEN);
                config.max_frame_size = Some(MAX_REMOTE_FRAME_LEN);
                let socket = WebSocketStream::from_raw_socket(
                    Stalled::new(TokioIo::new(upgraded), WRITE_TIMEOUT),
                    Role::Server,
                    Some(config),
                )
                .await;
                session(socket, ctx, caller).await;
            }
            Err(err) => tracing::debug!(%err, "web access: upgrade failed"),
        }
    });

    let mut response = Response::new(Empty::new().map_err(|never| match never {}).boxed());
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    if let Ok(accept) = HeaderValue::from_str(&accept) {
        headers.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    }
    response
}

fn close(code: u16, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    }))
}

/// Whose session it is by the first message, soon: the page key to one of
/// `cookies`.
async fn by_page_key<S>(
    socket: &mut WebSocketStream<S>,
    ctx: &Ctx,
    cookies: &[String],
) -> Option<Authed>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let first = tokio::time::timeout(conn::KEY_TIME, socket.next()).await;
    let Ok(Some(Ok(Message::Text(first)))) = first else {
        return None;
    };
    let Ok(ClientMsg::Key { key }) = serde_json::from_str(&first) else {
        return None;
    };
    let key = Some(key.expose());
    cookies
        .iter()
        .find_map(|secret| ctx.web.auth.authenticate(Shown::Cookie { secret, key }))
}

async fn session<S>(mut socket: WebSocketStream<S>, ctx: Ctx, caller: WsCaller)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let _slot = ctx.web.ws_slots.clone().try_acquire_owned();
    if _slot.is_err() {
        let _ = socket.send(close(1013, "too many connections")).await;
        return;
    }
    let mut revocations = ctx.web.auth.revocations();
    // The cookie alone may come from another server on this host.
    let authed = match caller {
        WsCaller::Known(authed) => Some(authed),
        WsCaller::Cookies(cookies) => by_page_key(&mut socket, &ctx, &cookies).await,
    };
    // Or signed out since it asked.
    let Some(authed) = authed.filter(|authed| ctx.web.auth.is_live(&authed.id)) else {
        tracing::warn!(peer = %ctx.peer, "web access: a WebSocket without a session's page key");
        let _ = socket.send(close(CLOSE_SIGNED_OUT, "signed out")).await;
        return;
    };
    let _connected = ctx.web.auth.connected(&authed.id);
    let (mut sink, mut source) = socket.split();
    tracing::info!(peer = %ctx.peer, session = %authed.id, "web access: connected");

    let (out_tx, mut waiting) = Outbox::new(MAX_FRAME_LEN);
    // Bounded: a browser that floods us waits on its own socket.
    let (frames_tx, frames_rx) = mpsc::channel::<Bytes>(64);
    let hub = ctx.web.hub();
    let peer = Peer::Remote {
        session: authed.id.clone(),
        policy: RemotePolicy {
            allow_terminal: ctx.plan.allow_terminal,
            allow_browser: ctx.plan.allow_browser,
        },
    };
    let serving = tokio::spawn(conn::run(
        tokio_stream_from(frames_rx),
        out_tx,
        hub.clone(),
        peer,
    ));

    let mut stop = ctx.stop.clone();
    let mut shutdown = hub.shutdown.subscribe();
    let expires = {
        let left = authed.expires_ms.saturating_sub(super::now_ms()).max(0);
        Instant::now() + Duration::from_millis(u64::try_from(left).unwrap_or(0))
    };
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    let mut heard = Instant::now();
    // Settled by the browser's first message, its hello.
    let mut greeted = false;
    let mut deflate = false;

    let talk = async {
        let mut place = None;
        loop {
            tokio::select! {
                // A message is read once there is a place for it: waiting for
                // one below would keep what the browser is sent from going out,
                // which is what makes places.
                free = frames_tx.reserve(), if place.is_none() => match free {
                    Ok(free) => {
                        place = Some(free);
                        heard = Instant::now();
                    }
                    Err(_) => break Some(close(1011, "closed")),
                },
                incoming = source.next(), if place.is_some() => match incoming {
                    Some(Ok(message)) => {
                        heard = Instant::now();
                        let frame = match message {
                            Message::Text(text) => Bytes::from(text),
                            Message::Binary(bytes) => bytes,
                            Message::Close(_) => break None,
                            // Pings are answered by the library; pongs only
                            // prove the browser is there.
                            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                        };
                        if !greeted {
                            greeted = true;
                            deflate = offers_deflate(&frame);
                        }
                        if let Some(place) = place.take() {
                            place.send(frame);
                        }
                    }
                    // An oversized or malformed frame, or the socket dropped.
                    Some(Err(err)) => {
                        tracing::debug!(%err, session = %authed.id, "web access: socket error");
                        break Some(close(1009, "message too big or malformed"));
                    }
                    None => break None,
                },
                outgoing = waiting.next() => match outgoing {
                    Some(mut waiting) => {
                        let json = std::mem::take(&mut waiting.bytes);
                        let Some(message) = to_message(json, deflate) else { continue };
                        let writing = Instant::now();
                        if sink.send(message).await.is_err() {
                            break None;
                        }
                        // Nothing was read meanwhile.
                        heard += writing.elapsed();
                    }
                    // The connection handler finished (a fatal handshake error
                    // was already sent as a message), or a message was too large
                    // to send: the browser would miss it without knowing, so it
                    // starts over (it reconnects and takes fresh snapshots).
                    None => break Some(close(1000, "bye")),
                },
                _ = ping.tick() => {
                    // While nothing is read, nothing is heard.
                    if place.is_some() && heard.elapsed() > DEAD_AFTER {
                        break None;
                    }
                    if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                        break None;
                    }
                }
            }
        }
    };
    // Heard of while a large message is on its way, too.
    let over = async {
        loop {
            tokio::select! {
                revoked = revocations.recv() => {
                    let ended = match revoked {
                        Ok(Revoked::All) => true,
                        Ok(Revoked::One(id)) => id == authed.id,
                        // Missed some: ask directly.
                        Err(broadcast::error::RecvError::Lagged(_)) => !ctx.web.auth.is_live(&authed.id),
                        Err(broadcast::error::RecvError::Closed) => true,
                    };
                    if ended {
                        break close(CLOSE_SIGNED_OUT, "signed out");
                    }
                }
                _ = tokio::time::sleep_until(expires) => {
                    break close(CLOSE_SIGNED_OUT, "session expired");
                }
                _ = super::raised(&mut stop) => break close(1001, "web access turned off"),
                _ = super::raised(&mut shutdown) => break close(1001, "restarting"),
            }
        }
    };
    let farewell = tokio::select! {
        farewell = talk => farewell,
        farewell = over => Some(farewell),
    };
    if let Some(farewell) = farewell {
        let _ = tokio::time::timeout(Duration::from_secs(2), sink.send(farewell)).await;
    }
    // The handler ends once its input does (cleaning up after itself).
    drop(frames_tx);
    drop(waiting);
    let abort = serving.abort_handle();
    if tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .is_err()
    {
        abort.abort();
    }
    tracing::info!(session = %authed.id, "web access: disconnected");
}

/// An mpsc receiver as a `Stream` (without pulling in `tokio-stream`).
fn tokio_stream_from(
    mut rx: mpsc::Receiver<Bytes>,
) -> impl futures::Stream<Item = Bytes> + Unpin + Send {
    Box::pin(futures::stream::poll_fn(move |cx| rx.poll_recv(cx)))
}
