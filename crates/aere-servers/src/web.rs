//! A tool at a web address, for an agent that talks over input and output: MCP's "Streamable HTTP" transport (specification 2025-11-25,
//! transports). Each line of the agent's is one POST. An answer is one JSON message, or a stream of them.
//!
//! - The session id and the version that the server names in its answer to `initialize` go with every later POST.
//! - `initialize` and notifications are sent one after the other, before anything that follows them; requests run side by side.
//! - A server that forgot the session (404) gets a new one, once, and the request is sent again.
//! - A request that can't be answered gets an error of its own, in words, so no agent waits for ever.
//! - A redirect to another site isn't followed: the key would go with it.
//! - A sign-in that ran out (401) is renewed, once for each request, and the request is sent again. So it is when the person signed in
//!   anew since: for the first time, or to allow more (403).
//! - When `initialize` doesn't work, the agent has a server with no tools here that says why.
//!
//! Not done: the separate GET stream (a server's messages outside any request), and picking a broken stream up again.

use crate::events::Events;
use crate::without::{self, Peek};
use crate::{Heard, Hooks, MAX_MESSAGE, Problem, address, launch, words};
use bytes::Bytes;
use serde::de::{Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use ureq::http::{self, HeaderName, HeaderValue, Response, header};
use url::Url;

/// How long a server may be silent in the middle of a request: tools can take minutes.
const REQUEST: Duration = Duration::from_secs(600);
const SHORT: Duration = Duration::from_secs(60);
/// For all of `initialize`, however often it is sent: with a sign-in that is renewed on the way, under the 30 s an agent gets to open a
/// session.
const HELLO: Duration = Duration::from_secs(18);
/// What follows a notification waits for it this long, and no longer.
const IN_ORDER: Duration = Duration::from_secs(10);
/// In a list of them, as an older server may send.
const MAX_LISTED: usize = 1000;
/// What isn't an answer is read this far, to say what it was.
const MAX_ERROR: usize = 1024 * 1024;
/// Of requests side by side. One more is refused: waiting, it would hold up what cancels another.
const MAX_RUNNING: usize = 32;
/// Of notifications: more than one only when the server doesn't end its answer to one.
const MAX_TOLD: usize = 8;
const MAX_HOPS: usize = 3;
const SESSION: HeaderName = HeaderName::from_static("mcp-session-id");
const VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");

/// The person's sign-in, for a server at a web address.
pub struct Renew {
    /// The headers it begins with have one.
    pub is_signed_in: bool,
    /// Asks for the next. It may take a while.
    pub ask: Box<dyn Fn(Ask) -> Renewal + Send + Sync>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// The one that was used ran out: a newer one, renewed if there is none yet.
    Renewed,
    /// It is good, but not enough: only if the person signed in again since.
    Newer,
}

/// What came of asking for the next sign-in.
#[derive(Clone, PartialEq, Eq)]
pub enum Renewal {
    /// The headers with it.
    Headers(BTreeMap<String, String>),
    /// There is none: the person has to sign in again.
    Over,
    /// It didn't work this time, and that says nothing about the sign-in: why, in a sentence.
    Later(String),
}

/// A sign-in that a server wants.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wanted {
    /// Where it describes its sign-in, by its own word.
    pub metadata: Option<String>,
    /// What to ask for, when it says.
    pub scope: Option<String>,
    /// It knows who is asking, and wants more allowed.
    pub more: bool,
}

impl Wanted {
    /// `None`: the answer is about something else. `said`: its `WWW-Authenticate`.
    pub fn of(status: u16, said: Option<&str>) -> Option<Self> {
        let said = parameters(said.unwrap_or_default());
        let get = |name: &str| said.get(name).filter(|value| !value.is_empty()).cloned();
        let error = get("error").unwrap_or_default();
        let more = status == 403 && error.eq_ignore_ascii_case("insufficient_scope");
        (status == 401 || more).then(|| Self {
            metadata: get("resource_metadata"),
            scope: get("scope"),
            more,
        })
    }
}

/// `name=value` and `name="value"`, the first of each name.
fn parameters(header: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    if header.len() > 16 * 1024 {
        return found;
    }
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut rest = header;
    while let Some(at) = rest.find('=') {
        let before = rest[..at].trim_end();
        let name = before.rsplit(|c| !is_name(c)).next().unwrap_or_default();
        let name = name.to_ascii_lowercase();
        rest = rest[at + 1..].trim_start();
        let mut value = String::new();
        if let Some(quoted) = rest.strip_prefix('"') {
            let mut chars = quoted.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => value.extend(chars.next()),
                    c => value.push(c),
                }
            }
            rest = chars.as_str();
        } else {
            let end = rest.find(|c: char| c == ',' || c == '"' || c.is_whitespace());
            let (plain, after) = rest.split_at(end.unwrap_or(rest.len()));
            value.push_str(plain);
            rest = after;
        }
        if !name.is_empty() {
            found.entry(name).or_insert(value);
        }
    }
    found
}

pub struct Web(Arc<Shared>);

struct Shared {
    url: Url,
    agent: ureq::Agent,
    hooks: Hooks,
    hello: Duration,
    state: Mutex<State>,
    /// Requests, and notifications.
    running: Mutex<[usize; 2]>,
    /// One session is opened again at a time, and one sign-in renewed.
    reopening: Mutex<()>,
    renewing: Mutex<()>,
}

#[derive(Default)]
struct State {
    headers: BTreeMap<String, String>,
    /// The person's sign-in is among them.
    is_signed_in: bool,
    /// How often they were replaced.
    headers_count: u32,
    /// The last try that brought none: also the answer for what was under way with the same ones.
    not_renewed: Option<(u32, Instant, Renewal)>,
    session: Option<String>,
    version: Option<String>,
    hello: Option<Bytes>,
    /// Lets [`Web::say`] go on, which waits for this one.
    waits: Option<mpsc::Sender<()>>,
    /// Why `initialize` didn't work.
    failure: Option<String>,
    /// The person was told of it: a sign-in it wants, one that allows more.
    asked_for: [bool; 2],
    is_over: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Hello,
    /// The session's opening once more: its answer isn't the agent's.
    Again,
    Request,
    /// A notification, or the agent's answer to a request of the server's.
    Told,
}

/// What came of one POST.
#[derive(Default)]
struct Came {
    /// 0: nothing did.
    status: u16,
    /// The server's `WWW-Authenticate`.
    wants: Option<String>,
    /// The request's answer was passed on.
    is_answered: bool,
    /// The server's own words, when they are the answer to `initialize` and a no.
    refusal: Option<String>,
    /// An error page.
    page: Vec<u8>,
    failure: Option<Failure>,
    /// With what it was sent.
    session: Option<String>,
    headers_count: u32,
}

enum Failure {
    /// Where it was sent on to.
    SentOn(Option<Url>),
    Http(ureq::Error),
    BadKey,
    BrokeOff,
    TooLong,
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn agent(for_url: &Url) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    // Cargo.toml picks the TLS stack per platform; ureq has to be told which, and whom to trust (see loftd's http.rs).
    let (provider, roots) = if cfg!(any(target_os = "macos", windows)) {
        (TlsProvider::NativeTls, RootCerts::PlatformVerifier)
    } else {
        (TlsProvider::Rustls, RootCerts::WebPki)
    };
    let tls = TlsConfig::builder().provider(provider).root_certs(roots);
    let is_near = address::is_nearby(for_url);
    ureq::Agent::config_builder()
        .tls_config(tls.build())
        // (No proxy reaches what is at home.)
        .proxy(if is_near {
            None
        } else {
            ureq::Proxy::try_from_env()
        })
        .https_only(!is_near)
        .http_status_as_error(false)
        // Never by itself: it would turn some into a GET, which loses the message.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .user_agent("Aere")
        .build()
        .into()
}

impl Web {
    pub(crate) fn new(url: Url, headers: BTreeMap<String, String>, hooks: Hooks) -> Self {
        Self::patient(url, headers, hooks, HELLO)
    }

    /// `hello`: how long all of `initialize` may take.
    pub(crate) fn patient(
        url: Url,
        headers: BTreeMap<String, String>,
        hooks: Hooks,
        hello: Duration,
    ) -> Self {
        let is_signed_in = (hooks.renew.as_ref()).is_some_and(|renew| renew.is_signed_in);
        Self(Arc::new(Shared {
            agent: agent(&url),
            url,
            hooks,
            hello,
            state: Mutex::new(State {
                headers,
                is_signed_in,
                ..State::default()
            }),
            running: Mutex::default(),
            reopening: Mutex::new(()),
            renewing: Mutex::new(()),
        }))
    }

    pub fn say(&self, line: Bytes) {
        let shared = &self.0;
        let name = address::host(&shared.url);
        let Some(peek) = Peek::at(&line) else {
            return shared.hear_if(without::answer(&line, name, ""));
        };
        let id = peek.id().filter(|_| peek.method.is_some());
        let kind = match (peek.method.as_deref(), &id) {
            (Some("initialize"), Some(_)) => Kind::Hello,
            (_, Some(_)) => Kind::Request,
            _ => Kind::Told,
        };
        {
            let mut state = lock(&shared.state);
            if kind == Kind::Hello {
                // (A copy: a message has its place among the agent's until it is dropped.)
                state.hello = Some(Bytes::copy_from_slice(&line));
                (state.session, state.version, state.failure) = (None, None, None);
            } else if let Some(why) = &state.failure {
                let answer = without::answer(&line, name, why);
                drop(state);
                return shared.hear_if(answer);
            }
        }
        match shared.begin(kind) {
            Some(true) => {}
            Some(false) => {
                if let Some(id) = &id {
                    shared.hear(without::error(id, "Too many calls run at once. Try again."));
                }
                return;
            }
            None => return,
        }
        let (done, is_done) = mpsc::channel::<()>();
        lock(&shared.state).waits = (kind != Kind::Request).then(|| done.clone());
        let work = {
            let shared = shared.clone();
            let id = id.clone();
            move || {
                shared.serve(kind, &line, id.as_ref());
                shared.finish_one(kind);
                let _ = done.send(());
            }
        };
        if thread::Builder::new()
            .name("tool-call".into())
            .spawn(work)
            .is_err()
        {
            shared.finish_one(kind);
            if let Some(id) = &id {
                shared.hear(without::error(id, "This computer is too busy."));
            }
            return;
        }
        // (In order, as the protocol wants it; but a server that never ends its answer to a notification can't hold the rest.)
        match kind {
            Kind::Hello | Kind::Again => drop(is_done.recv()),
            Kind::Told => drop(is_done.recv_timeout(IN_ORDER)),
            Kind::Request => {}
        }
    }

    pub fn end(&self) {
        self.0.end();
    }

    pub fn ender(&self) -> impl Fn() + Send + Sync + 'static {
        let shared = Arc::downgrade(&self.0);
        move || {
            if let Some(shared) = shared.upgrade() {
                shared.end();
            }
        }
    }
}

impl Shared {
    /// Tells the server that the session is over, which ends what it still sends. (A call that it leaves in silence has its thread until
    /// [`REQUEST`] is over.)
    fn end(&self) {
        let session = {
            let mut state = lock(&self.state);
            if std::mem::replace(&mut state.is_over, true) {
                return;
            }
            if let Some(waits) = state.waits.take() {
                let _ = waits.send(());
            }
            state.session.take()
        };
        (self.hooks.heard)(Heard::Over);
        if let Some(session) = session {
            let request = http::Request::delete(self.url.as_str()).body(&[][..]);
            if let Ok(mut request) = request
                && self.head(&mut request, Some(&session)).is_some()
            {
                let request = self.agent.configure_request(request);
                let request = request.timeout_global(Some(Duration::from_secs(2)));
                let _ = self.agent.run(request.build());
            }
        }
    }

    fn is_over(&self) -> bool {
        lock(&self.state).is_over
    }

    fn hear(&self, line: Vec<u8>) {
        if self.is_over() {
            return;
        }
        if !(self.hooks.heard)(Heard::Line(line)) {
            lock(&self.state).is_over = true;
        }
    }

    fn hear_if(&self, line: Option<Vec<u8>>) {
        if let Some(line) = line {
            self.hear(line);
        }
    }

    /// Whether another may run. `None`: the agent is gone.
    fn begin(&self, kind: Kind) -> Option<bool> {
        if self.is_over() {
            return None;
        }
        let (at, most) = match kind {
            Kind::Told => (1, MAX_TOLD),
            _ => (0, MAX_RUNNING),
        };
        let running = &mut lock(&self.running)[at];
        let may = *running < most;
        *running += usize::from(may);
        Some(may)
    }

    fn finish_one(&self, kind: Kind) {
        lock(&self.running)[usize::from(kind == Kind::Told)] -= 1;
    }

    /// One message of the agent's, from its POST to its answer.
    fn serve(&self, kind: Kind, line: &[u8], id: Option<&Value>) {
        let (mut may_reopen, mut may_renew) = (kind != Kind::Hello, self.hooks.renew.is_some());
        let mut later = None;
        let by = (kind == Kind::Hello).then(|| Instant::now() + self.hello);
        let came = loop {
            let begun = Instant::now();
            let came = self.post(kind, line, id, by);
            if self.is_over() {
                return;
            }
            if came.status == 404 && may_reopen && came.session.is_some() {
                may_reopen = false;
                let _alone = lock(&self.reopening);
                if lock(&self.state).session == came.session {
                    let begun = Instant::now();
                    let refused = self.reopen();
                    // (Its sign-in may have run out while the server was away.)
                    if let Some(refused) = refused.filter(|refused| refused.status == 401)
                        && may_renew
                        && self.newer_headers(&refused, begun, Ask::Renewed) == Ok(true)
                    {
                        may_renew = false;
                        self.reopen();
                    }
                }
                continue;
            }
            let asks = match Wanted::of(came.status, came.wants.as_deref()) {
                Some(wanted) if wanted.more => Some(Ask::Newer),
                Some(_) => Some(Ask::Renewed),
                None => None,
            };
            if let Some(asks) = asks.filter(|_| may_renew) {
                may_renew = false;
                match self.newer_headers(&came, begun, asks) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(why) => later = Some(why),
                }
            }
            break came;
        };
        if let (Some(id), false) = (id, came.is_answered) {
            self.explain(kind, line, id, came, later);
        }
    }

    /// The headers a request goes with. `None`: one of the person's can't be sent.
    fn head<T>(
        &self,
        request: &mut http::Request<T>,
        session: Option<&str>,
    ) -> Option<(Option<String>, u32)> {
        let state = lock(&self.state);
        let session = session.map(str::to_owned).or_else(|| state.session.clone());
        let headers = request.headers_mut();
        for (name, value) in &state.headers {
            let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
            let mut value = HeaderValue::from_bytes(value.as_bytes()).ok()?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        for (name, value) in [(SESSION, &session), (VERSION, &state.version)] {
            if let Some(value) = value {
                headers.insert(name, HeaderValue::from_bytes(value.as_bytes()).ok()?);
            }
        }
        Some((session, state.headers_count))
    }

    /// `by`: when it is over, answered or not.
    fn post(&self, kind: Kind, line: &[u8], id: Option<&Value>, by: Option<Instant>) -> Came {
        let mut came = Came::default();
        let mut to = self.url.clone();
        for hop in 0..=MAX_HOPS {
            let response = match self.send(&to, kind, line, by, &mut came) {
                Ok(response) => response,
                Err(failure) => {
                    came.failure = Some(failure);
                    return came;
                }
            };
            let status = response.status();
            came.status = status.as_u16();
            let said = |name: HeaderName| {
                let value = response.headers().get(name)?;
                Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
            };
            if status.is_redirection() {
                let next = said(header::LOCATION).and_then(|place| to.join(&place).ok());
                let same = next.as_ref().is_some_and(|next| {
                    next.host_str() == self.url.host_str()
                        && next.port() == self.url.port()
                        && (next.scheme() == self.url.scheme() || next.scheme() == "https")
                });
                match next {
                    Some(next)
                        if same
                            && hop < MAX_HOPS
                            && matches!(came.status, 301 | 302 | 307 | 308) =>
                    {
                        to = next;
                        continue;
                    }
                    next => {
                        came.failure = Some(Failure::SentOn(next));
                        return came;
                    }
                }
            }
            came.wants = said(header::WWW_AUTHENTICATE);
            if status.is_success() && matches!(kind, Kind::Hello | Kind::Again) {
                let session = said(SESSION).filter(|session| !session.is_empty());
                if session.is_some() {
                    lock(&self.state).session = session;
                }
            }
            let is_stream = said(header::CONTENT_TYPE)
                .is_some_and(|kind| kind.to_ascii_lowercase().starts_with("text/event-stream"));
            self.read(
                response,
                status.is_success(),
                is_stream,
                kind,
                id,
                &mut came,
            );
            return came;
        }
        came
    }

    fn send(
        &self,
        to: &Url,
        kind: Kind,
        line: &[u8],
        by: Option<Instant>,
        came: &mut Came,
    ) -> Result<Response<ureq::Body>, Failure> {
        let first = self.sends(to, kind, line, by, came);
        match first {
            // (The system can fail to check a certificate just then. Nothing was said yet, so it is asked once more.)
            Err(Failure::Http(err)) if system_refused(&err).is_some() => {
                std::thread::sleep(Duration::from_millis(500));
                self.sends(to, kind, line, by, came)
            }
            first => first,
        }
    }

    fn sends(
        &self,
        to: &Url,
        kind: Kind,
        line: &[u8],
        by: Option<Instant>,
        came: &mut Came,
    ) -> Result<Response<ureq::Body>, Failure> {
        let request = http::Request::post(to.as_str()).body(line);
        let mut request = request.map_err(|err| Failure::Http(err.into()))?;
        (came.session, came.headers_count) =
            self.head(&mut request, None).ok_or(Failure::BadKey)?;
        let headers = request.headers_mut();
        let json = HeaderValue::from_static("application/json");
        headers.insert(header::CONTENT_TYPE, json);
        let takes = HeaderValue::from_static("application/json, text/event-stream");
        headers.insert(header::ACCEPT, takes);
        let silence = match kind {
            Kind::Hello | Kind::Again => self.hello,
            Kind::Request => REQUEST,
            Kind::Told => SHORT,
        };
        let request = self.agent.configure_request(request);
        let left = |by: Instant| by.saturating_duration_since(Instant::now());
        let all = by.map(|by| left(by).max(Duration::from_secs(1)));
        let request = request
            .timeout_global(all)
            .timeout_send_body(Some(SHORT))
            .timeout_recv_response(Some(silence))
            .timeout_per_read(Some(silence));
        self.agent.run(request.build()).map_err(Failure::Http)
    }

    /// Passes on what the answer has in it.
    fn read(
        &self,
        mut response: Response<ureq::Body>,
        is_fine: bool,
        is_stream: bool,
        kind: Kind,
        id: Option<&Value>,
        came: &mut Came,
    ) {
        let mut body = response.body_mut().as_reader();
        let mut chunk = vec![0; 16 * 1024];
        if !(is_fine && is_stream) {
            let most = if is_fine { MAX_MESSAGE } else { MAX_ERROR };
            let (mut page, begun) = (Vec::new(), Instant::now());
            // (A little at a time: one that never ends is let go of.)
            let is_whole = loop {
                if self.is_over() || begun.elapsed() > REQUEST {
                    break false;
                }
                match body.read(&mut chunk) {
                    Ok(0) => break true,
                    Ok(read) => page.extend_from_slice(&chunk[..read]),
                    Err(_) => break false,
                }
                if page.len() > most {
                    break false;
                }
            };
            if !is_fine {
                came.page = page;
            } else if page.len() > most {
                came.failure = Some(Failure::TooLong);
            } else if !is_whole {
                came.failure = Some(Failure::BrokeOff);
            } else {
                self.take_all(&page, kind, id, came);
            }
            return;
        }
        let mut events = Events::default();
        // (What comes after the answer belongs to no request.)
        while !came.is_answered && came.refusal.is_none() && !self.is_over() {
            match body.read(&mut chunk) {
                Ok(0) => return,
                Ok(read) => match events.add(&chunk[..read]) {
                    Ok(events) => {
                        for event in events {
                            self.take_all(&event, kind, id, came);
                        }
                    }
                    Err(()) => {
                        came.failure = Some(Failure::TooLong);
                        return;
                    }
                },
                Err(_) => {
                    came.failure = Some(Failure::BrokeOff);
                    return;
                }
            }
        }
    }

    /// A message, or, from an older server, a list of them. (A list in a list is none.)
    fn take_all(&self, said: &[u8], kind: Kind, id: Option<&Value>, came: &mut Came) {
        let first = said.iter().find(|byte| !byte.is_ascii_whitespace());
        if first != Some(&b'[') {
            return self.take(said, kind, id, came);
        }
        let list = serde_json::from_slice::<Listed>(said);
        for one in list.map(|list| list.0).unwrap_or_default() {
            self.take(one.get().as_bytes(), kind, id, came);
        }
    }

    fn take(&self, message: &[u8], kind: Kind, id: Option<&Value>, came: &mut Came) {
        let Some(peek) = Peek::at(message) else {
            return;
        };
        if id.is_some_and(|id| peek.answers(id)) {
            if matches!(kind, Kind::Hello | Kind::Again) {
                // Its own no, in its own words.
                if let Some(error) = peek.error {
                    came.refusal = Some(message_of(error.get()));
                    return;
                }
                #[derive(Deserialize)]
                struct Hello {
                    #[serde(rename = "protocolVersion")]
                    version: Option<String>,
                }
                let result = peek.result.map(|result| result.get()).unwrap_or_default();
                let hello: Option<Hello> = serde_json::from_str(result).ok();
                lock(&self.state).version = hello.and_then(|hello| hello.version);
            }
            came.is_answered = true;
        }
        if kind != Kind::Again {
            self.hear(one_line(message.to_owned()));
        }
    }

    /// The same `initialize` again, and what follows it. What came when it didn't work: then the old session stays, for the next request to
    /// find out about.
    fn reopen(&self) -> Option<Came> {
        let (hello, session, version) = {
            let mut state = lock(&self.state);
            let hello = state.hello.clone()?;
            (hello, state.session.take(), state.version.take())
        };
        let id = Peek::at(&hello).and_then(|peek| peek.id());
        // (Others wait for this: it ends in time whatever the server does.)
        let by = Some(Instant::now() + self.hello);
        let came = self.post(Kind::Again, &hello, id.as_ref(), by);
        if came.is_answered {
            let ready = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
            self.post(Kind::Told, ready, None, by);
            return None;
        }
        let mut state = lock(&self.state);
        (state.session, state.version) = (session, version);
        Some(came)
    }

    /// One after the other: of several requests that were refused together, the first gets the next sign-in for all. `Err`: it can't be had just
    /// now, in a sentence.
    fn newer_headers(&self, came: &Came, begun: Instant, asks: Ask) -> Result<bool, String> {
        let _alone = lock(&self.renewing);
        let known = {
            let state = lock(&self.state);
            if state.headers_count > came.headers_count {
                return Ok(true);
            }
            let last = state.not_renewed.as_ref();
            last.filter(|_| asks == Ask::Renewed)
                .filter(|(count, at, _)| *count == state.headers_count && *at > begun)
                .map(|(_, _, renewal)| renewal.clone())
        };
        let renewal = known.unwrap_or_else(|| match &self.hooks.renew {
            Some(renew) => (renew.ask)(asks),
            None => Renewal::Over,
        });
        let mut state = lock(&self.state);
        if let Renewal::Headers(headers) = renewal {
            state.headers = headers;
            state.is_signed_in = true;
            state.headers_count += 1;
            state.asked_for = [false; 2];
            return Ok(true);
        }
        if asks == Ask::Renewed {
            state.not_renewed = Some((state.headers_count, Instant::now(), renewal.clone()));
        }
        match renewal {
            Renewal::Later(why) => Err(why),
            _ => Ok(false),
        }
    }

    /// Whether a sign-in is what the server wants, rather than another key than the one that was typed.
    fn sign_in(&self, came: &Came) -> Option<Wanted> {
        let wanted = Wanted::of(came.status, came.wants.as_deref())?;
        let state = lock(&self.state);
        if state.is_signed_in {
            return Some(wanted);
        }
        let has_own = (state.headers.keys()).any(|name| name.eq_ignore_ascii_case("authorization"));
        (state.headers.is_empty() || (wanted.metadata.is_some() && !has_own)).then_some(wanted)
    }

    /// Says why a request has no answer.
    fn explain(&self, kind: Kind, line: &[u8], id: &Value, came: Came, later: Option<String>) {
        if kind == Kind::Again {
            return;
        }
        let host = address::host(&self.url);
        let wanted = later.is_none().then(|| self.sign_in(&came)).flatten();
        let (is_signed_in, mut secrets) = {
            let state = lock(&self.state);
            let keys: Vec<String> = state.headers.values().cloned().collect();
            (state.is_signed_in, keys)
        };
        let has_key = !secrets.is_empty();
        launch::of_address(&self.url, &mut secrets);
        // An error page that is itself the answer to the request.
        let own = Peek::at(&came.page).filter(|peek| peek.answers(id) && peek.error.is_some());
        if wanted.is_none()
            && later.is_none()
            && kind == Kind::Request
            && own.is_some()
            && came.failure.is_none()
        {
            return self.hear(one_line(came.page));
        }
        let own = own.and_then(|own| own.error.map(|error| message_of(error.get())));
        let own = came.refusal.as_ref().or(own.as_ref());
        let own = own.map(|own| words::sentence(own, &secrets));
        let why = if let Some(wanted) = &wanted {
            let again = if is_signed_in { " again" } else { "" };
            if wanted.more {
                format!("{host} needs you to sign in again and allow more.")
            } else {
                format!("{host} wants you to sign in{again}.")
            }
        } else if let Some(later) = later {
            later
        } else if let Some(own) = own {
            if own.is_empty() {
                format!("{host} answered with an error.")
            } else {
                own
            }
        } else {
            why(&came, host, has_key)
        };
        let problem = Problem {
            why: why.clone(),
            is_open: kind == Kind::Request,
            sign_in: wanted,
        };
        if kind == Kind::Hello {
            let said = format!("This tool couldn’t start: {why}");
            let is_first = lock(&self.state).failure.replace(said.clone()).is_none();
            if is_first {
                (self.hooks.told)(problem);
            }
            return self.hear_if(without::answer(line, host, &said));
        }
        let is_new = problem.sign_in.as_ref().is_some_and(|wanted| {
            let asked = &mut lock(&self.state).asked_for[usize::from(wanted.more)];
            !std::mem::replace(asked, true)
        });
        // (First, so that whoever tries the tool knows it before the answer.)
        if is_new {
            (self.hooks.told)(problem);
        }
        self.hear(without::error(id, &why));
    }
}

/// The first messages of a list.
struct Listed<'a>(Vec<&'a RawValue>);

impl<'de> Deserialize<'de> for Listed<'de> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Reads;
        impl<'de> Visitor<'de> for Reads {
            type Value = Listed<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a list")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
                let mut first = Vec::new();
                while let Some(one) = list.next_element()? {
                    if first.len() < MAX_LISTED {
                        first.push(one);
                    }
                }
                Ok(Listed(first))
            }
        }
        from.deserialize_seq(Reads)
    }
}

/// The words in a JSON-RPC error.
fn message_of(error: &str) -> String {
    #[derive(Deserialize)]
    struct Error {
        message: String,
    }
    serde_json::from_str::<Error>(error).map_or_else(|_| String::new(), |error| error.message)
}

/// JSON has line breaks only between its parts (one in a string is written `\n`), so a space can stand for each.
fn one_line(mut message: Vec<u8>) -> Vec<u8> {
    for byte in &mut message {
        if matches!(byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
    message
}

/// In a sentence for the agent and the person.
fn why(came: &Came, host: &str, has_key: bool) -> String {
    match (&came.failure, came.status) {
        // (Never the address itself: some have a key in them.)
        (Some(Failure::SentOn(to)), _) => match to.as_ref().and_then(Url::host_str) {
            Some(to) if to.eq_ignore_ascii_case(host) => {
                format!(
                    "{host} sends this address on to another one of its own. Use that one instead."
                )
            }
            to => format!(
                "{host} sends this address on to {}. Aere doesn’t follow, because the key would go there too.",
                to.unwrap_or("another site")
            ),
        },
        (Some(Failure::BadKey), _) => {
            "A key has a character in it that can’t be sent. Paste it again.".into()
        }
        (Some(Failure::TooLong), _) => format!("{host} answered with more than Aere can take."),
        (Some(Failure::BrokeOff), _) => format!("{host} stopped answering halfway."),
        (Some(Failure::Http(err)), _) => unreachable_why(err, host),
        (None, 401 | 403) if has_key => format!("{host} refused the key ({}).", came.status),
        (None, 401 | 403) => format!("{host} doesn’t let Aere in ({}).", came.status),
        (None, 404 | 405) => format!(
            "There is no MCP server at this address ({host} answered {}).",
            came.status
        ),
        (None, 429) => {
            format!("{host} says there were too many requests. Try again in a little while.")
        }
        (None, 500..) => format!("{host} has a problem of its own ({}).", came.status),
        (None, 400..) => format!("{host} refused the request ({}).", came.status),
        (None, _) => format!("{host} didn’t answer the way an MCP server does."),
    }
}

/// What macOS or Windows said when no secure connection came to be: its words, and with its number. Before that nothing was sent.
fn system_refused(err: &ureq::Error) -> Option<(String, String)> {
    match err {
        #[cfg(any(target_os = "macos", windows))]
        ureq::Error::NativeTls(err) => Some((err.to_string(), format!("{err:?}"))),
        _ => None,
    }
}

/// The line was cut while the two were still agreeing on how to talk (macOS' numbers): that says nothing about how safe it is.
fn was_cut(with_number: &str) -> bool {
    ["-9805", "-9806", "-9816"]
        .iter()
        .any(|number| with_number.contains(number))
}

pub(crate) fn unreachable_why(err: &ureq::Error, host: &str) -> String {
    if let Some((words, with_number)) = system_refused(err) {
        let words: String = words
            .trim()
            .trim_end_matches('.')
            .chars()
            .take(120)
            .collect();
        return match was_cut(&with_number) {
            true => format!("{host} hung up before the connection was secure."),
            false => format!("The connection to {host} isn’t secure: {words}."),
        };
    }
    let is_unsafe = match err {
        #[cfg(not(any(target_os = "macos", windows)))]
        ureq::Error::Rustls(_) => true,
        ureq::Error::Tls(_) => true,
        // (Rustls' own come wrapped in this one.)
        ureq::Error::Io(err) => err.kind() == std::io::ErrorKind::InvalidData,
        _ => false,
    };
    match err {
        _ if is_unsafe => format!("The connection to {host} isn’t secure."),
        ureq::Error::Timeout(_) => format!("{host} didn’t answer in time."),
        ureq::Error::HostNotFound => format!("There is no site called {host}."),
        _ => format!("{host} can’t be reached."),
    }
}
