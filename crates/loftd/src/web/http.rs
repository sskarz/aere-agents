// Changed for Aere Agents.
//! One HTTP request to the web listener (ADR-0016): which names it may be
//! addressed to, where it may come from, who it is, and what it gets.
//!
//! Every request passes, in order:
//! 1. **Host**: only an IP literal, `localhost`, or a configured name. A
//!    page on an attacker's domain that re-points its DNS at this machine
//!    (DNS rebinding) still sends its own name here, and is refused.
//! 2. **Origin** (state-changing requests and the WebSocket): must be this
//!    very origin. Another site, or another port on this machine, can make a
//!    browser send our cookie, but not forge where the request came from.
//! 3. **Session**: everything except the page shell and pairing needs one.
//!
//! Responses never carry CORS headers, so no other origin can read them,
//! and always carry a strict Content-Security-Policy. No page may frame
//! them.

use super::auth::{Authed, Opened, PairError, Shown};
use super::{Inner, MAX_PAIR_BODY, bundle};
use bytes::Bytes;
use futures::TryStreamExt as _;
use http_body_util::{BodyExt as _, Full, Limited, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use loft_config::WebPlan;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;

pub(crate) type Body = BoxBody<Bytes, std::io::Error>;

/// What a request handler knows about its connection.
#[derive(Clone)]
pub(crate) struct Ctx {
    pub web: Arc<Inner>,
    pub plan: Arc<WebPlan>,
    pub peer: SocketAddr,
    /// This listener serves HTTPS itself.
    pub tls: bool,
    /// Flips when the listener is stopped.
    pub stop: watch::Receiver<bool>,
}

const COOKIE: &str = "aere_agents_session";
/// The header our page sends its page key in (`auth.rs`).
const PAGE_KEY: header::HeaderName = header::HeaderName::from_static("x-aere-agents-key");
/// How long the body of `POST /api/pair` may take.
const PAIR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// The `__Host-` prefix makes browsers refuse the cookie unless it is
/// Secure, has `Path=/` and no `Domain`: it can't be set from a subdomain
/// or over plain HTTP.
const SECURE_COOKIE: &str = "__Host-aere_agents_session";

fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into())
        .map_err(|never| match never {})
        .boxed()
}

fn text(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(full(message));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn json(status: StatusCode, value: serde_json::Value) -> Response<Body> {
    let mut response = Response::new(full(value.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// A `Host` or `Origin` authority as (name, port). The name is lowercased,
/// IPv6 keeps its brackets. Anything with characters that don't belong in a
/// host name is refused outright.
pub(crate) fn split_authority(authority: &str) -> Option<(String, Option<u16>)> {
    let ok = !authority.is_empty()
        && authority.len() <= 255
        && authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if !ok {
        return None;
    }
    let (name, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']')?;
        addr.parse::<std::net::Ipv6Addr>().ok()?;
        let port = match tail {
            "" => None,
            tail => Some(tail.strip_prefix(':')?.parse().ok()?),
        };
        (format!("[{}]", addr.to_ascii_lowercase()), port)
    } else {
        match authority.rsplit_once(':') {
            Some((name, port)) => (name.to_ascii_lowercase(), Some(port.parse().ok()?)),
            None => (authority.to_ascii_lowercase(), None),
        }
    };
    let name = name.trim_end_matches('.').to_owned();
    let valid = name.starts_with('[') || (!name.is_empty() && !name.contains([':', '[', ']']));
    valid.then_some((name, port))
}

/// Whether a browser may address the listener as `host` (the `Host`
/// header). IP literals and `localhost` can't be re-pointed by someone
/// else's DNS; any other name has to be listed in `allowed_hosts`.
pub(crate) fn host_allowed(host: &str, allowed_hosts: &[String]) -> bool {
    let Some((name, port)) = split_authority(host) else {
        return false;
    };
    if name.starts_with('[') || name.parse::<std::net::Ipv4Addr>().is_ok() || name == "localhost" {
        return true;
    }
    allowed_hosts.iter().any(|entry| {
        split_authority(entry).is_some_and(|(allowed, allowed_port)| {
            allowed == name && (allowed_port.is_none() || allowed_port == port)
        })
    })
}

/// Whether `origin` (the `Origin` header) is the origin the request was
/// addressed to (`host`). The scheme is not compared: a reverse proxy may
/// terminate TLS in front of us.
pub(crate) fn same_origin(origin: &str, host: &str) -> bool {
    let (default_port, authority) = if let Some(rest) = origin.strip_prefix("https://") {
        (443, rest)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        (80, rest)
    } else {
        // `null`, `file://`, extensions…
        return false;
    };
    let (Some((o_name, o_port)), Some((h_name, h_port))) =
        (split_authority(authority), split_authority(host))
    else {
        return false;
    };
    o_name == h_name
        && match (o_port, h_port) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            (Some(port), None) | (None, Some(port)) => port == default_port,
        }
}

/// The one value of a header that must not repeat.
fn single(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// The values of the cookies called `name`: another server on this computer
/// can add one with a longer path, and browsers send that one first.
fn cookies<'a>(headers: &'a HeaderMap, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(move |(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// How a request proved its session.
#[derive(Clone, Copy, PartialEq)]
enum Proof {
    /// A browser's cookie: sent automatically, so the request's origin
    /// matters.
    Cookie,
    /// `Authorization: Bearer`, set deliberately by a non-browser client.
    Bearer,
}

fn session_cookies(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    [SECURE_COOKIE, COOKIE]
        .into_iter()
        .flat_map(|name| cookies(headers, name))
}

/// The page key in a request (`auth.rs`): a header, or in the address where
/// a browser takes no header (`<video>`).
fn page_key<'a>(headers: &'a HeaderMap, query: Option<&'a str>) -> Option<&'a str> {
    single(headers, PAGE_KEY).or_else(|| parameter(query?, "key"))
}

fn parameter<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
    pairs.find(|(key, _)| *key == name).map(|(_, value)| value)
}

fn session(ctx: &Ctx, headers: &HeaderMap, key: Option<&str>) -> Option<(Authed, Proof)> {
    if let Some(bearer) = single(headers, header::AUTHORIZATION)
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
    {
        return ctx
            .web
            .auth
            .authenticate(Shown::Bearer(bearer))
            .map(|a| (a, Proof::Bearer));
    }
    session_cookies(headers)
        .find_map(|secret| ctx.web.auth.authenticate(Shown::Cookie { secret, key }))
        .map(|a| (a, Proof::Cookie))
}

/// Whether a request comes from somebody signed in, by a cookie without its
/// page key too.
fn has_session(ctx: &Ctx, headers: &HeaderMap) -> bool {
    session_cookies(headers).any(|secret| ctx.web.auth.has_cookie(secret))
        || session(ctx, headers, None).is_some()
}

/// Who is asking to open the WebSocket.
pub(crate) enum WsCaller {
    Known(Authed),
    /// Whoever has the page key to one of these cookies' secrets. It comes
    /// as the first message: a browser can't put it anywhere else.
    Cookies(Vec<String>),
}

/// Who asks for the WebSocket, and whether from our own page (or a program
/// that isn't a browser, which has a bearer session and no cookie). `None`:
/// nobody who is signed in.
pub(crate) fn ws_caller(ctx: &Ctx, headers: &HeaderMap, host: &str) -> Option<(WsCaller, bool)> {
    let caller = match session(ctx, headers, None) {
        Some((authed, _)) => WsCaller::Known(authed),
        None => {
            let cookies: Vec<_> = session_cookies(headers)
                .filter(|secret| ctx.web.auth.has_cookie(secret))
                .map(str::to_owned)
                .collect();
            if cookies.is_empty() {
                return None;
            }
            WsCaller::Cookies(cookies)
        }
    };
    let cookie = matches!(caller, WsCaller::Cookies(_));
    Some((caller, from_our_origin(headers, host, cookie)))
}

/// A request that changes something (or opens the WebSocket) must come from
/// our own page. `require` is set when the session came from a cookie.
fn from_our_origin(headers: &HeaderMap, host: &str, require: bool) -> bool {
    // Browsers say outright when another site is asking.
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && !matches!(site, "same-origin" | "none")
    {
        return false;
    }
    match single(headers, header::ORIGIN) {
        Some(origin) => same_origin(origin, host),
        None => !require && headers.get(header::ORIGIN).is_none(),
    }
}

fn set_cookie(secret: &str, max_age_secs: u64, secure: bool) -> Option<HeaderValue> {
    let value = if secure {
        format!(
            "{SECURE_COOKIE}={secret}; Path=/; Max-Age={max_age_secs}; HttpOnly; Secure; SameSite=Strict"
        )
    } else {
        format!("{COOKIE}={secret}; Path=/; Max-Age={max_age_secs}; HttpOnly; SameSite=Strict")
    };
    HeaderValue::from_str(&value).ok()
}

/// Headers every response carries.
fn harden(response: &mut Response<Body>, host: Option<&str>, tls: bool) {
    let headers = response.headers_mut();
    // `connect-src 'self'` covers the WebSocket in current browsers; older
    // Safari wants the ws: origin spelled out. `host` was validated above:
    // it holds nothing but host-name characters.
    let ws = host
        .map(|h| format!(" ws://{h} wss://{h}"))
        .unwrap_or_default();
    // Style *attributes* are allowed because GPUI sizes its canvas and its
    // hidden text input with them; scripts and stylesheets are ours only.
    let csp = format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
         style-src-attr 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self'; \
         font-src 'self'; \
         connect-src 'self'{ws}; worker-src 'self' blob:; manifest-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    if let Ok(csp) = HeaderValue::from_str(&csp) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    for (name, value) in [
        // For browsers that predate `frame-ancestors`.
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (
            header::HeaderName::from_static("cross-origin-opener-policy"),
            "same-origin",
        ),
        (
            header::HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
        (
            header::HeaderName::from_static("permissions-policy"),
            // The microphone is for dictation into the composer, by this
            // page itself.
            "camera=(), microphone=(self), geolocation=(), payment=(), usb=()",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if tls {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
}

pub(crate) async fn handle(request: Request<Incoming>, ctx: Ctx) -> Response<Body> {
    // 1. Host: an IP, localhost or a configured name.
    let host = single(request.headers(), header::HOST)
        .filter(|h| host_allowed(h, &ctx.plan.allowed_hosts))
        .map(str::to_owned);
    let mut response = match &host {
        Some(host) => route(request, &ctx, host).await,
        None => {
            tracing::warn!(peer = %ctx.peer, "web access: refused a request for an unknown host");
            text(StatusCode::FORBIDDEN, "This host name isn't allowed.\n")
        }
    };
    harden(&mut response, host.as_deref(), ctx.tls);
    response
}

async fn route(request: Request<Incoming>, ctx: &Ctx, host: &str) -> Response<Body> {
    let path = request.uri().path().to_owned();
    match (request.method().clone(), path.as_str()) {
        (Method::GET, "/api/session") => {
            match session(ctx, request.headers(), page_key(request.headers(), None)) {
                Some((authed, _)) => json(
                    StatusCode::OK,
                    serde_json::json!({
                        "authenticated": true,
                        "expires_ms": authed.expires_ms,
                    }),
                ),
                None => json(
                    StatusCode::UNAUTHORIZED,
                    serde_json::json!({ "authenticated": false, "pairing": true }),
                ),
            }
        }
        (Method::POST, "/api/pair") => pair(request, ctx, host).await,
        (Method::POST, "/api/logout") => logout(request, ctx, host),
        (Method::GET, "/ws") => super::ws::upgrade(request, ctx, host),
        (Method::GET | Method::HEAD, "/api/file") => file(request, ctx, host).await,
        (Method::GET | Method::HEAD, _) => asset(request, ctx, &path).await,
        // No CORS preflight is ever answered, and nothing else is offered.
        _ => text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed.\n"),
    }
}

/// `POST /api/pair` `{"token": "…"}`: trade the pairing token for a session
/// cookie and its page key.
async fn pair(request: Request<Incoming>, ctx: &Ctx, host: &str) -> Response<Body> {
    let headers = request.headers();
    if !from_our_origin(headers, host, false) {
        return text(StatusCode::FORBIDDEN, "Cross-site request refused.\n");
    }
    // JSON only: a cross-site form can't send it without a preflight, and
    // preflights go unanswered.
    let is_json = single(headers, header::CONTENT_TYPE)
        .is_some_and(|t| t.split(';').next().unwrap_or("").trim() == "application/json");
    if !is_json {
        return text(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Send JSON.\n");
    }
    let secure = ctx.tls
        || single(headers, header::ORIGIN).is_some_and(|origin| origin.starts_with("https://"));
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let addr = ctx.peer.ip();
    let wants_bearer;
    let token = {
        let body = Limited::new(request.into_body(), MAX_PAIR_BODY).collect();
        let body = match tokio::time::timeout(PAIR_TIMEOUT, body).await {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(_)) => return text(StatusCode::PAYLOAD_TOO_LARGE, "Request too large.\n"),
            Err(_) => return text(StatusCode::REQUEST_TIMEOUT, "Too slow.\n"),
        };
        #[derive(serde::Deserialize)]
        struct Pair {
            token: String,
            /// A non-browser client asks for the session in the reply
            /// instead of a cookie.
            #[serde(default)]
            bearer: bool,
        }
        match serde_json::from_slice::<Pair>(&body) {
            Ok(pair) => {
                wants_bearer = pair.bearer;
                pair.token
            }
            Err(_) => return text(StatusCode::BAD_REQUEST, "Bad request.\n"),
        }
    };
    let ttl = ctx.plan.session_ttl;
    match ctx
        .web
        .auth
        .pair(&token, addr, &user_agent, ttl, wants_bearer)
    {
        Ok(Opened {
            secret,
            key,
            session,
        }) => {
            let mut body = serde_json::json!({ "ok": true, "expires_ms": session.expires_ms });
            let mut cookie = None;
            match key {
                Some(key) => {
                    body["key"] = key.into();
                    cookie = set_cookie(&secret, ttl.as_secs(), secure);
                }
                None => body["session"] = secret.into(),
            }
            let mut response = json(StatusCode::OK, body);
            if let Some(cookie) = cookie {
                response.headers_mut().insert(header::SET_COOKIE, cookie);
            }
            response
        }
        Err(PairError::Invalid) => json(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({ "ok": false, "error": "invalid" }),
        ),
        Err(PairError::RateLimited(wait)) => too_many(wait),
        Err(PairError::Internal(err)) => {
            tracing::error!(%err, "web access: pairing failed");
            text(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.\n")
        }
    }
}

fn too_many(wait: std::time::Duration) -> Response<Body> {
    let secs = wait.as_secs().max(1);
    let mut response = json(
        StatusCode::TOO_MANY_REQUESTS,
        serde_json::json!({ "ok": false, "error": "rate_limited", "retry_after": secs }),
    );
    if let Ok(value) = HeaderValue::from_str(&secs.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// `POST /api/logout`: end this browser's session.
fn logout(request: Request<Incoming>, ctx: &Ctx, host: &str) -> Response<Body> {
    let headers = request.headers();
    let Some((authed, proof)) = session(ctx, headers, page_key(headers, None)) else {
        return json(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({ "authenticated": false }),
        );
    };
    if !from_our_origin(headers, host, proof == Proof::Cookie) {
        return text(StatusCode::FORBIDDEN, "Cross-site request refused.\n");
    }
    ctx.web.auth.revoke(&authed.id);
    let mut response = json(StatusCode::OK, serde_json::json!({ "ok": true }));
    // Clear both names.
    for secure in [true, false] {
        if let Some(value) = set_cookie("", 0, secure) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// What a browser is told a file is (for `<video>`, which needs to know;
/// it plays sound files too).
fn media_type(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("flac") => "audio/flac",
        Some("aif" | "aiff") => "audio/aiff",
        Some("caf") => "audio/x-caf",
        _ => "application/octet-stream",
    }
}

/// A `Range: bytes=…` header as the span it asks for in a file of `len`
/// bytes (one range only; what a `<video>` sends to seek). `None`: the
/// whole file. `Err`: a range past the end.
fn byte_range(header: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    if spec.contains(',') {
        // Several ranges: the whole file is a fine answer.
        return Ok(None);
    }
    let (start, end) = spec.split_once('-').ok_or(())?;
    let (start, end) = match (start.trim(), end.trim()) {
        ("", "") => return Err(()),
        // The last `n` bytes.
        ("", n) => {
            let n: u64 = n.parse().map_err(|_| ())?;
            (len.saturating_sub(n), len.checked_sub(1).ok_or(())?)
        }
        (s, "") => (s.parse().map_err(|_| ())?, len.checked_sub(1).ok_or(())?),
        (s, e) => {
            let (s, e): (u64, u64) = (s.parse().map_err(|_| ())?, e.parse().map_err(|_| ())?);
            (s, e.min(len.saturating_sub(1)))
        }
    };
    if start >= len || start > end {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// `GET /api/file?path=…`: a file of the daemon's machine, streamed (and
/// in ranges, so a `<video>` can seek): a video in the web client. Only
/// what a browser session may read (`Core::file_for_remote`), only for our
/// own page.
async fn file(request: Request<Incoming>, ctx: &Ctx, host: &str) -> Response<Body> {
    let headers = request.headers();
    let query = request.uri().query();
    let revocations = ctx.web.auth.revocations();
    let Some((authed, _)) = session(ctx, headers, page_key(headers, query)) else {
        return text(StatusCode::UNAUTHORIZED, "Sign in first.\n");
    };
    // Another site can't make a browser fetch it with our cookie (it is
    // SameSite=Strict), but say no outright when the browser says who asks.
    if !from_our_origin(headers, host, false) {
        return text(StatusCode::FORBIDDEN, "Cross-site request refused.\n");
    }
    let Some(path) = query
        .and_then(|query| parameter(query, "path"))
        .and_then(percent_decode)
    else {
        return text(StatusCode::BAD_REQUEST, "Which file?\n");
    };
    let core = ctx.web.core.clone();
    let found = tokio::task::spawn_blocking(move || core.file_for_remote(&path))
        .await
        .ok()
        .flatten();
    let Some(path) = found else {
        return text(StatusCode::NOT_FOUND, "Not found.\n");
    };
    let Ok(mut file) = tokio::fs::File::open(&path).await else {
        return text(StatusCode::NOT_FOUND, "Not found.\n");
    };
    let Ok(len) = file.metadata().await.map(|m| m.len()) else {
        return text(StatusCode::NOT_FOUND, "Not found.\n");
    };
    let range = byte_range(
        headers.get(header::RANGE).and_then(|v| v.to_str().ok()),
        len,
    );
    let mut response = Response::new(full(Bytes::new()));
    let out = response.headers_mut();
    out.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(media_type(&path)),
    );
    out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let (start, count) = match range {
        Err(()) => {
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{len}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            return response;
        }
        Ok(None) => (0, len),
        Ok(Some((start, end))) => {
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            (start, end - start + 1)
        }
    };
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    if request.method() == Method::HEAD {
        return response;
    }
    use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
    if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return text(StatusCode::NOT_FOUND, "Not found.\n");
    }
    let stream = tokio_util::io::ReaderStream::with_capacity(file.take(count), 256 * 1024);
    // A long one ends with its session.
    let auth = ctx.web.auth.clone();
    let over = async move {
        auth.over(revocations, &authed).await;
    };
    let stream = futures::StreamExt::take_until(stream, Box::pin(over));
    *response.body_mut() = StreamBody::new(stream.map_ok(Frame::data)).boxed();
    response
}

/// `%XX` escapes (and `+` for a space) undone; `None` if what they spell
/// isn't UTF-8.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// A file of the web client.
async fn asset(request: Request<Incoming>, ctx: &Ctx, path: &str) -> Response<Body> {
    let headers = request.headers();
    asset_response(
        request.method(),
        headers,
        &ctx.web.bundle,
        || has_session(ctx, headers),
        path,
    )
    .await
}

async fn asset_response(
    method: &Method,
    headers: &HeaderMap,
    bundle: &bundle::Bundle,
    is_authed: impl FnOnce() -> bool,
    path: &str,
) -> Response<Body> {
    let Some(asset) = bundle.get(path) else {
        if path == "/" {
            let mut response = Response::new(full(bundle::MISSING_PAGE));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            return response;
        }
        return text(StatusCode::NOT_FOUND, "Not found.\n");
    };
    // A script can't be loaded with a header, and the app's own files are no
    // secret: the cookie will do.
    if !asset.public && !is_authed() {
        return text(StatusCode::UNAUTHORIZED, "Sign in first.\n");
    }

    let accept = bundle::AcceptEncoding::parse(
        headers
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .filter_map(|v| v.to_str().ok()),
    );
    let delivery = match asset.select(accept) {
        bundle::Selection::Deliver(delivery) => delivery,
        bundle::Selection::NotAcceptable => {
            return text(StatusCode::NOT_ACCEPTABLE, "Encoding not acceptable.\n");
        }
    };

    let mut response = Response::new(full(Bytes::new()));
    let out = response.headers_mut();
    out.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    // Always revalidate: a rebuilt client is picked up at once, and an
    // unchanged file costs one small 304.
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(etag) = HeaderValue::from_str(delivery.etag()) {
        out.insert(header::ETAG, etag);
    }
    out.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if let Some(size) = delivery.decoded_len() {
        // The size once decoded, so the page can show how far a download has
        // got (it reads the decoded bytes; Content-Length counts compressed).
        out.insert(
            header::HeaderName::from_static("x-aere-agents-size"),
            HeaderValue::from(size),
        );
    }
    let unchanged = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|tags| bundle::if_none_match(tags, delivery.etag()));
    if unchanged {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return response;
    }

    if let Some(coding) = delivery.encoding() {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static(coding));
    }
    match &delivery {
        bundle::Delivery::File { content_len, .. } => {
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, HeaderValue::from(*content_len));
        }
        // On HEAD, report the precomputed decoded size when available; on GET,
        // stream chunked without Content-Length so a concurrent file swap on
        // disk can never disagree with a declared length.
        bundle::Delivery::DecompressBrotli {
            decoded_len: Some(len),
            ..
        } if *method == Method::HEAD => {
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, HeaderValue::from(*len));
        }
        bundle::Delivery::DecompressBrotli { .. } => {}
    }
    if *method == Method::HEAD {
        return response;
    }
    let Ok(file) = tokio::fs::File::open(delivery.path()).await else {
        return text(StatusCode::NOT_FOUND, "Not found.\n");
    };
    *response.body_mut() = match delivery {
        bundle::Delivery::File { .. } => {
            // Streamed from disk: the app is tens of megabytes.
            let stream = tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024);
            StreamBody::new(stream.map_ok(Frame::data)).boxed()
        }
        bundle::Delivery::DecompressBrotli { .. } => {
            let Some(permit) = bundle.try_acquire_decoder() else {
                let mut busy = text(StatusCode::SERVICE_UNAVAILABLE, "Busy; try again.\n");
                busy.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                return busy;
            };
            let rx = bundle::decode_brotli_channel(file.into_std().await, permit);
            let stream = futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            });
            StreamBody::new(stream.map_ok(Frame::data)).boxed()
        }
    };
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn host_must_be_an_address_localhost_or_a_listed_name() {
        for host in [
            "127.0.0.1:4780",
            "127.0.0.1",
            "localhost:4780",
            "LOCALHOST:4780",
            "localhost.:4780",
            "[::1]:4780",
            "192.168.1.20:4780",
            "10.0.0.7",
        ] {
            assert!(host_allowed(host, &[]), "{host}");
        }
        // A rebinding page still announces its own name.
        for host in [
            "evil.example:4780",
            "evil.example",
            "127.0.0.1.evil.example:4780",
            "localhost.evil.example",
            "sub.localhost",
            "",
            "127.0.0.1:4780@evil.example",
            "evil.example/127.0.0.1",
            "127.0.0.1:notaport",
            "[::1",
            "[nonsense]:80",
            "local host",
            "localhost:4780\r\nX-Injected: 1",
        ] {
            assert!(!host_allowed(host, &[]), "{host:?}");
        }
    }

    #[test]
    fn listed_names_are_allowed_with_or_without_a_port() {
        let any_port = allowed(&["desk.vpn.example"]);
        assert!(host_allowed("desk.vpn.example", &any_port));
        assert!(host_allowed("Desk.VPN.example:8443", &any_port));
        assert!(!host_allowed("other.vpn.example", &any_port));
        assert!(!host_allowed("desk.vpn.example.evil.example", &any_port));

        let one_port = allowed(&["desk.example:8443"]);
        assert!(host_allowed("desk.example:8443", &one_port));
        assert!(!host_allowed("desk.example:9000", &one_port));
        assert!(!host_allowed("desk.example", &one_port));
    }

    #[test]
    fn origin_must_be_the_addressed_origin() {
        assert!(same_origin("http://127.0.0.1:4780", "127.0.0.1:4780"));
        assert!(same_origin("http://localhost:4780", "LocalHost:4780"));
        assert!(same_origin("http://[::1]:4780", "[::1]:4780"));
        // TLS ended by a proxy in front: the scheme differs, the origin's
        // name and port still match.
        assert!(same_origin("https://desk.example", "desk.example"));
        assert!(same_origin("https://desk.example", "desk.example:443"));
        assert!(same_origin("https://desk.example:443", "desk.example"));
        assert!(same_origin("http://desk.example", "desk.example:80"));

        for (origin, host) in [
            // Another site.
            ("https://evil.example", "127.0.0.1:4780"),
            // Another port on this machine (a dev server, an agent's preview).
            ("http://127.0.0.1:3000", "127.0.0.1:4780"),
            ("http://localhost:4780", "127.0.0.1:4780"),
            // Look-alikes.
            ("http://127.0.0.1:4780.evil.example", "127.0.0.1:4780"),
            ("http://127.0.0.1:4780@evil.example", "127.0.0.1:4780"),
            ("http://evil.example/127.0.0.1:4780", "127.0.0.1:4780"),
            ("https://desk.example:8443", "desk.example"),
            ("http://desk.example", "desk.example:443"),
            // Sandboxed frames, files, extensions.
            ("null", "127.0.0.1:4780"),
            ("file://", "127.0.0.1:4780"),
            ("chrome-extension://abcdef", "127.0.0.1:4780"),
            ("", "127.0.0.1:4780"),
        ] {
            assert!(!same_origin(origin, host), "{origin:?} vs {host:?}");
        }
    }

    #[test]
    fn ranges_are_read_the_way_a_video_asks() {
        assert_eq!(byte_range(None, 100), Ok(None));
        assert_eq!(byte_range(Some("bytes=0-"), 100), Ok(Some((0, 99))));
        assert_eq!(byte_range(Some("bytes=10-19"), 100), Ok(Some((10, 19))));
        assert_eq!(byte_range(Some("bytes=90-500"), 100), Ok(Some((90, 99))));
        assert_eq!(byte_range(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(byte_range(Some("bytes=0-1,5-6"), 100), Ok(None));
        assert_eq!(byte_range(Some("bytes=100-"), 100), Err(()));
        assert_eq!(byte_range(Some("bytes=5-2"), 100), Err(()));
        assert_eq!(byte_range(Some("bytes=x-"), 100), Err(()));
        assert_eq!(byte_range(Some("bytes=0-"), 0), Err(()));
        assert_eq!(
            percent_decode("%2FUsers%2Fme%2Fmy%20reel.mp4").as_deref(),
            Some("/Users/me/my reel.mp4")
        );
        assert_eq!(percent_decode("a+b").as_deref(), Some("a b"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%2"), Some("%2".into()));
    }

    #[test]
    fn cookies_are_read_by_exact_name() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static(
                "theme=dark; aere_agents_session=abc; xaere_agents_session=no",
            ),
        );
        let first = |name| cookies(&headers, name).next();
        assert_eq!(first(COOKIE), Some("abc"));
        assert_eq!(first(SECURE_COOKIE), None);
        assert_eq!(first("session"), None);

        // One planted by somebody else doesn't hide ours.
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("aere_agents_session=planted; aere_agents_session=ours"),
        );
        assert_eq!(
            cookies(&headers, COOKIE).collect::<Vec<_>>(),
            ["planted", "ours"]
        );
    }

    #[test]
    fn session_cookies_are_httponly_and_strict() {
        let plain = set_cookie("s3cret", 60, false).unwrap();
        let plain = plain.to_str().unwrap();
        assert!(plain.starts_with("aere_agents_session=s3cret;"));
        for attr in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=60"] {
            assert!(plain.contains(attr), "{attr}");
        }
        assert!(!plain.contains("Secure"));
        assert!(!plain.contains("Domain"));

        let secure = set_cookie("s3cret", 60, true).unwrap();
        let secure = secure.to_str().unwrap();
        assert!(secure.starts_with("__Host-aere_agents_session=s3cret;"));
        assert!(secure.contains("; Secure"));
        assert!(secure.contains("HttpOnly") && secure.contains("SameSite=Strict"));
    }

    async fn read_body(response: Response<Body>) -> Vec<u8> {
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec()
    }

    fn req_headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.append(
                header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        map
    }

    #[tokio::test]
    async fn release_brotli_only_asset_negotiation_head_etag_and_bounds() {
        // RFC 7932 uncompressed Brotli metablock encoding b"\0asm-only" (9 bytes).
        const BROTLI_WASM: &[u8] = &[
            0x80, 0x00, 0x10, 0x00, b'a', b's', b'm', b'-', b'o', b'n', b'l', b'y', 0x03,
        ];
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(web.join("loft_web_bg.wasm.br"), BROTLI_WASM).unwrap();
        std::fs::write(web.join("loft_web_bg.wasm.br.size"), "9\n").unwrap();
        let bundle = bundle::Bundle::at(vec![web]);

        // Unauthenticated requests are rejected for private assets.
        let unauth = asset_response(
            &Method::GET,
            &HeaderMap::new(),
            &bundle,
            || false,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // br accepted: serves raw `.br` with Content-Encoding: br and sidecar decoded size.
        let br_res = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "gzip, br")]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(br_res.status(), StatusCode::OK);
        assert_eq!(
            br_res.headers().get(header::CONTENT_ENCODING).unwrap(),
            "br"
        );
        assert_eq!(
            br_res.headers().get(header::CONTENT_LENGTH).unwrap(),
            &BROTLI_WASM.len().to_string()
        );
        assert_eq!(br_res.headers().get("x-aere-agents-size").unwrap(), "9");
        let br_etag = br_res
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(read_body(br_res).await, BROTLI_WASM);

        // gzip-only client: falls back to on-the-fly Brotli decompression (chunked, no Content-Length).
        let gz_res = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "gzip")]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(gz_res.status(), StatusCode::OK);
        assert!(gz_res.headers().get(header::CONTENT_ENCODING).is_none());
        assert!(gz_res.headers().get(header::CONTENT_LENGTH).is_none());
        assert_eq!(gz_res.headers().get("x-aere-agents-size").unwrap(), "9");
        let id_etag = gz_res
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_ne!(br_etag, id_etag);
        assert_eq!(read_body(gz_res).await, b"\0asm-only");

        // Absent Accept-Encoding: decodes identity on the fly.
        let bare_res = asset_response(
            &Method::GET,
            &HeaderMap::new(),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(bare_res.status(), StatusCode::OK);
        assert_eq!(read_body(bare_res).await, b"\0asm-only");

        // HEAD for br and identity both succeed without body and report expected lengths.
        let head_br = asset_response(
            &Method::HEAD,
            &req_headers(&[("accept-encoding", "br")]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(head_br.status(), StatusCode::OK);
        assert_eq!(
            head_br.headers().get(header::CONTENT_LENGTH).unwrap(),
            &BROTLI_WASM.len().to_string()
        );
        assert!(read_body(head_br).await.is_empty());

        let head_id = asset_response(
            &Method::HEAD,
            &HeaderMap::new(),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(head_id.status(), StatusCode::OK);
        assert_eq!(head_id.headers().get(header::CONTENT_LENGTH).unwrap(), "9");
        assert!(read_body(head_id).await.is_empty());

        // Conditional requests validate the negotiated representation, never cross-matching encodings.
        let hit_br = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "br"), ("if-none-match", &br_etag)]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(hit_br.status(), StatusCode::NOT_MODIFIED);

        let miss_cross = asset_response(
            &Method::GET,
            &req_headers(&[("if-none-match", &br_etag)]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(miss_cross.status(), StatusCode::OK);
        assert_eq!(read_body(miss_cross).await, b"\0asm-only");

        let hit_id = asset_response(
            &Method::GET,
            &req_headers(&[("if-none-match", &id_etag)]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(hit_id.status(), StatusCode::NOT_MODIFIED);

        // Explicit identity exclusion with no supported coding returns 406 Not Acceptable.
        let not_acc = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "gzip, identity;q=0")]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(not_acc.status(), StatusCode::NOT_ACCEPTABLE);

        // Saturating fallback decoder slots returns 503 for identity while `br` still succeeds.
        let _permits: Vec<_> = (0..bundle::MAX_BROTLI_DECODERS)
            .map(|_| bundle.try_acquire_decoder().unwrap())
            .collect();
        let busy = asset_response(
            &Method::GET,
            &HeaderMap::new(),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(busy.headers().get(header::RETRY_AFTER).unwrap(), "1");
        let br_still_ok = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "br")]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(br_still_ok.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn debug_plain_and_gzip_assets_still_serve_with_distinct_etags() {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(web.join("loft_web_bg.wasm"), b"\0asm-debug").unwrap();
        std::fs::write(web.join("loft_web_bg.wasm.gz"), b"gz-debug").unwrap();
        let bundle = bundle::Bundle::at(vec![web]);

        let plain = asset_response(
            &Method::GET,
            &HeaderMap::new(),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(plain.status(), StatusCode::OK);
        assert!(plain.headers().get(header::CONTENT_ENCODING).is_none());
        let plain_etag = plain
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(read_body(plain).await, b"\0asm-debug");

        let gz = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "gzip")]),
            &bundle,
            || true,
            "/loft_web_bg.wasm",
        )
        .await;
        assert_eq!(gz.status(), StatusCode::OK);
        assert_eq!(gz.headers().get(header::CONTENT_ENCODING).unwrap(), "gzip");
        let gz_etag = gz
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert_ne!(plain_etag, gz_etag);
        assert_eq!(read_body(gz).await, b"gz-debug");

        // Plain-only public file refuses identity;q=0 with 406.
        let not_acc = asset_response(
            &Method::GET,
            &req_headers(&[("accept-encoding", "identity;q=0")]),
            &bundle,
            || false,
            "/index.html",
        )
        .await;
        assert_eq!(not_acc.status(), StatusCode::NOT_ACCEPTABLE);
    }
}
