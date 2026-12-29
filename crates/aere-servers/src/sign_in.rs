//! Signing in to a tool at a web address, as MCP's authorization specification has it for an app on the person's own computer:
//!
//! 1. The tool answers 401, usually saying where its description is ([`Wanted`]).
//! 2. That description (RFC 9728) names the sign-in service, which describes itself too (RFC 8414, or OpenID's).
//! 3. Aere introduces itself there (dynamic client registration, RFC 7591), afresh for each sign-in: nothing about Aere is kept at a
//!    service nobody signed in to, and the answer always comes back to the address the service was told.
//! 4. The person signs in on the service's page ([`Waiting::page`]). The answer comes back to this computer only, and counts only with
//!    this sign-in's `state`, from the service it was asked of (`iss`, RFC 9207), and with PKCE's S256.
//! 5. The code becomes an [`Account`], which [`renewed`] keeps alive.
//!
//! What a tool says about its sign-in is only its word, so: only https is asked (http on this computer or the home network, and those only
//! for a tool that is there itself: [`address::may_ask`]), the description has to be about the tool's own address, and the service has to
//! name itself as it was named. A token is only ever sent to the address it was made for.
//!
//! A service that takes no introductions can't be signed in to: it lets in only apps it knows, and Aere never passes itself off as one.

use crate::web::{Wanted, agent};
use crate::{Stop, address, words};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::http::{Request, StatusCode, header};
use url::Url;
use url::form_urlencoded;

/// How long the page may take: a person may have to find a password, or wait for a code.
pub const PAGE_TIME: Duration = Duration::from_secs(900);
const BACK: &str = "/aere/signed-in";
/// Of a service's answer: a real one has a few kilobytes.
const MAX_ANSWER: u64 = 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
/// Of what waits at our own address.
const MAX_CALLS: usize = 32;
const CALL_TIME: Duration = Duration::from_secs(10);
/// For one answer of a service.
const ANSWER_TIME: Duration = Duration::from_secs(30);
/// The same while an agent waits for its tools.
const RENEW_TIME: Duration = Duration::from_secs(10);
/// Of the names of what to ask for, together.
const MAX_SCOPE: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// It wants something, but has no sign-in page that can be found.
    #[error("{0} wants a key, and has no sign-in page Aere can find.")]
    NoPage(String),
    #[error("{0} only lets in apps it knows, and Aere isn’t one of them yet.")]
    OnlyKnownApps(String),
    /// It can't be trusted, or doesn't do what an app has to insist on.
    #[error("{0}")]
    Unsafe(String),
    /// The person has to do it again.
    #[error("{0} wants you to sign in again.")]
    SignedOut(String),
    #[error("The sign-in was cancelled.")]
    Cancelled,
    #[error("Nobody signed in, so Aere stopped waiting.")]
    TimedOut,
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Proof {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "client_secret_post")]
    Post,
    #[serde(rename = "client_secret_basic")]
    Basic,
}

/// Who Aere is to a service.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Client {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    proof: Proof,
}

/// The person's sign-in to one tool. As JSON it is what is kept, and it is all secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The tool's address: the only one the token is sent to.
    pub address: String,
    /// What the service knows that address as.
    resource: String,
    token_endpoint: Url,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revocation_endpoint: Option<Url>,
    client: Client,
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at_ms: Option<u64>,
    /// What was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Account")
    }
}

impl Account {
    pub fn parse(kept: &str) -> Option<Self> {
        serde_json::from_str(kept).ok()
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// For the `Authorization` header.
    pub fn header(&self) -> String {
        format!("Bearer {}", self.access_token)
    }

    /// Whether it should be renewed before it is used: it is about to run out.
    pub fn is_old(&self) -> bool {
        let early = if self.refresh_token.is_some() {
            120_000
        } else {
            0
        };
        (self.expires_at_ms).is_some_and(|at| at <= now_ms().saturating_add(early))
    }

    pub fn is_over(&self) -> bool {
        self.expires_at_ms.is_some_and(|at| at <= now_ms())
    }

    fn take(&mut self, token: Token) {
        self.access_token = token.access;
        // (One that isn't replaced goes on.)
        self.refresh_token = token.refresh.or(self.refresh_token.take());
        self.expires_at_ms = (token.lasts).map(|lasts| {
            let lasts = u64::try_from(lasts.as_millis()).unwrap_or(u64::MAX);
            now_ms().saturating_add(lasts)
        });
    }

    fn host(&self) -> String {
        let url = Url::parse(&self.address).ok();
        url.as_ref().map_or("It", address::host).to_owned()
    }
}

fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// 244 random bits, as 64 letters and digits.
fn random() -> String {
    let id = || uuid::Uuid::new_v4().simple().to_string();
    id() + &id()
}

fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}

/// Where a tool's sign-in is, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Service {
    resource: String,
    issuer: String,
    authorize: Url,
    token: Url,
    registration: Option<Url>,
    revocation: Option<Url>,
    /// What the tool, or its description, says to ask for.
    scope: Option<String>,
    /// Its answer always says who it is from.
    says_issuer: bool,
    proofs: Option<Vec<String>>,
}

impl Service {
    fn host(&self) -> String {
        address::host(&self.authorize).to_owned()
    }
}

/// A sign-in whose page is to be shown.
pub struct Waiting {
    /// The service's page, for the person's browser. Good for this one sign-in only.
    pub page: Url,
    address: Url,
    service: Service,
    client: Client,
    listener: TcpListener,
    back: String,
    verifier: String,
    state: String,
}

impl fmt::Debug for Waiting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Waiting")
    }
}

/// Finds the sign-in page of the tool at `address`. `keep`: what an earlier sign-in asked for, which this one asks for too.
pub fn begin(
    address: &Url,
    wanted: &Wanted,
    keep: Option<&str>,
    stop: &Stop,
) -> Result<Waiting, Refused> {
    let mut service = service_for(address, wanted, stop)?;
    service.scope = both(service.scope.as_deref(), keep);
    let no_room = |_| Refused::Failed("Aere couldn’t wait for the sign-in page’s answer.".into());
    // On this computer only.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(no_room)?;
    let port = listener.local_addr().map_err(no_room)?.port();
    let back = format!("http://127.0.0.1:{port}{BACK}");
    let client = register(&service, &back)?;
    if stop.is_stopped() {
        return Err(Refused::Cancelled);
    }
    let (verifier, state) = (random(), random());
    let page = page(&service, &client, &back, &challenge_of(&verifier), &state);
    Ok(Waiting {
        page,
        address: address.clone(),
        service,
        client,
        listener,
        back,
        verifier,
        state,
    })
}

impl Waiting {
    /// Whose page it is: "accounts.example.com".
    pub fn host(&self) -> String {
        self.service.host()
    }

    /// Until the person is done on the page. `stop`: set from another thread, it is over.
    pub fn finish(self, time: Duration, stop: &Stop) -> Result<Account, Refused> {
        let code = self.wait(time, stop)?;
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &self.back),
            ("code_verifier", &self.verifier),
            ("resource", &self.service.resource),
        ];
        let host = self.service.host();
        let to = &self.service.token;
        let token = ask(to, &fields, &self.client, &host, ANSWER_TIME)?;
        let mut account = Account {
            address: self.address.into(),
            resource: self.service.resource,
            token_endpoint: self.service.token,
            revocation_endpoint: self.service.revocation,
            client: self.client,
            access_token: String::new(),
            refresh_token: None,
            expires_at_ms: None,
            scope: self.service.scope,
        };
        account.take(token);
        Ok(account)
    }

    /// The code of the one answer that counts. Anything else that knocks doesn't end the wait.
    fn wait(&self, time: Duration, stop: &Stop) -> Result<String, Refused> {
        let failed =
            |_| Refused::Failed("Aere couldn’t wait for the sign-in page’s answer.".into());
        let (says, hears) = mpsc::channel();
        let stopped = says.clone();
        stop.wakes(move || drop(stopped.send(Err(Refused::Cancelled))));
        let listener = self.listener.try_clone().map_err(failed)?;
        let at = listener.local_addr().map_err(failed)?;
        let counts = Arc::new(Counts {
            state: self.state.clone(),
            issuer: self.service.issuer.clone(),
            says_issuer: self.service.says_issuer,
        });
        let is_over = Arc::new(AtomicBool::new(false));
        let accepts = {
            let is_over = is_over.clone();
            move || {
                let mut open = VecDeque::<TcpStream>::new();
                for stream in listener.incoming() {
                    if is_over.load(Ordering::Relaxed) {
                        return;
                    }
                    // (Each caller has a thread for its few seconds: one that says nothing holds nobody up. The one that is there longest
                    // makes room.)
                    let Ok(stream) = stream else { continue };
                    if open.len() == MAX_CALLS
                        && let Some(oldest) = open.pop_front()
                    {
                        let _ = oldest.shutdown(std::net::Shutdown::Both);
                    }
                    open.extend(stream.try_clone());
                    let (says, counts) = (says.clone(), counts.clone());
                    let hear = move || {
                        if let Some(said) = answer_call(stream, &counts) {
                            let _ = says.send(said);
                        }
                    };
                    let _ = named("signed-in").spawn(hear);
                }
            }
        };
        named("sign-in-page").spawn(accepts).map_err(failed)?;
        let said = hears.recv_timeout(time);
        is_over.store(true, Ordering::Relaxed);
        // (It waits for the next caller: that is us.)
        let _ = TcpStream::connect_timeout(&at, Duration::from_secs(1));
        said.unwrap_or(Err(Refused::TimedOut))
    }
}

fn named(name: &str) -> std::thread::Builder {
    std::thread::Builder::new().name(name.into())
}

/// What makes an answer this sign-in's.
struct Counts {
    state: String,
    issuer: String,
    says_issuer: bool,
}

/// `None`: it wasn't the answer.
fn answer_call(mut stream: TcpStream, counts: &Counts) -> Option<Result<String, Refused>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(CALL_TIME));
    let head = read_head(&mut stream)?;
    let (status, words, said) = counts.read(&head);
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Aere</title>\
         <body style=\"font:16px system-ui,sans-serif;margin:3em auto;max-width:28em\"><p>{words}</p></body>"
    );
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = stream.write_all(answer.as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Write);
    said
}

fn read_head(stream: &mut TcpStream) -> Option<String> {
    let (end, mut head, mut piece) = (Instant::now() + CALL_TIME, Vec::new(), [0; 4096]);
    loop {
        let left = end.checked_duration_since(Instant::now())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let read = stream.read(&mut piece).ok().filter(|read| *read > 0)?;
        head.extend_from_slice(&piece[..read]);
        if head.windows(4).any(|four| four == b"\r\n\r\n") {
            return String::from_utf8(head).ok();
        }
        if head.len() > 16 * 1024 {
            return None;
        }
    }
}

type Said = Option<Result<String, Refused>>;

impl Counts {
    fn read(&self, head: &str) -> (&'static str, &'static str, Said) {
        const BAD: &str = "400 Bad Request";
        let unread = (BAD, "That request was not understood.", None);
        let mut line = head.lines().next().unwrap_or_default().split(' ');
        let (Some("GET"), Some(target)) = (line.next(), line.next()) else {
            return unread;
        };
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != BACK {
            return ("404 Not Found", "Nothing here.", None);
        }
        let items: Vec<_> = form_urlencoded::parse(query.as_bytes()).collect();
        let names: HashSet<_> = items.iter().map(|(name, _)| name).collect();
        // One that is there twice could mean either.
        if names.len() != items.len() {
            return unread;
        }
        let item = |named: &str| {
            let item = items.iter().find(|(name, _)| name == named);
            item.map(|(_, value)| value.as_ref())
        };
        if item("state") != Some(&self.state) {
            let other = "This sign-in link does not match. Go back to Aere and start again.";
            return (BAD, other, None);
        }
        // Also before an error is believed. The state was right, so this is the sign-in's one answer.
        let is_theirs = item("iss").map_or(!self.says_issuer, |iss| iss == self.issuer);
        if !is_theirs {
            let why =
                "The answer came from another sign-in service, so Aere didn’t take it. Try again.";
            let words =
                "This answer is from another sign-in service. Go back to Aere and start again.";
            return (BAD, words, Some(Err(Refused::Unsafe(why.into()))));
        }
        if let Some(error) = item("error").filter(|error| !error.is_empty()) {
            let why = match error {
                "access_denied" => Refused::Cancelled,
                _ => Refused::Failed(format!("The sign-in page said no ({}).", short(error, 80))),
            };
            let words = "Sign-in was cancelled. You can close this tab.";
            return ("200 OK", words, Some(Err(why)));
        }
        match item("code").filter(|code| !code.is_empty() && code.len() <= 4096) {
            Some(code) => (
                "200 OK",
                "You are signed in. You can close this tab and go back to Aere.",
                Some(Ok(code.to_owned())),
            ),
            None => (
                BAD,
                "No code arrived. Go back to Aere and start again.",
                None,
            ),
        }
    }
}

/// A service's own words, for a sentence of ours.
fn short(text: &str, longest: usize) -> String {
    words::seen(text).take(longest).collect()
}

/// Both lists of what to ask for, each once.
fn both(first: Option<&str>, second: Option<&str>) -> Option<String> {
    let (mut all, mut length) = (Vec::new(), 0);
    let lists = [first, second].into_iter().flatten();
    for scope in lists.flat_map(str::split_whitespace) {
        length += scope.len() + 1;
        if length <= MAX_SCOPE && !all.contains(&scope) {
            all.push(scope);
        }
    }
    (!all.is_empty()).then(|| all.join(" "))
}

fn page(service: &Service, client: &Client, back: &str, challenge: &str, state: &str) -> Url {
    let mut items = vec![
        ("response_type", "code"),
        ("client_id", &client.id),
        ("redirect_uri", back),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("resource", &service.resource),
    ];
    if let Some(scope) = &service.scope {
        items.push(("scope", scope));
        // (OpenID: a sign-in that lasts has to be agreed to on the page.)
        if scope.split(' ').any(|scope| scope == "offline_access") {
            items.push(("prompt", "consent"));
        }
    }
    let is_ours = |name: &str| items.iter().any(|(ours, _)| *ours == name);
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.extend_pairs((service.authorize.query_pairs()).filter(|(name, _)| !is_ours(name)));
    query.extend_pairs(&items);
    let mut url = service.authorize.clone();
    // (Not every page takes a plus for a space.)
    url.set_query(Some(&query.finish().replace('+', "%20")));
    url
}

/// The same sign-in with a new token. [`Refused::SignedOut`]: the service won't have it any more. Anything else may pass.
pub fn renewed(account: &Account) -> Result<Account, Refused> {
    let host = account.host();
    let Some(refresh) = &account.refresh_token else {
        return Err(Refused::SignedOut(host));
    };
    let fields = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("resource", &account.resource),
    ];
    let (to, client) = (&account.token_endpoint, &account.client);
    let token = ask(to, &fields, client, &host, RENEW_TIME)?;
    let mut account = account.clone();
    account.take(token);
    Ok(account)
}

/// Tells the service that the sign-in is over, if it has a way to. It is forgotten here either way.
pub fn end(account: &Account) {
    let Some(url) = &account.revocation_endpoint else {
        return;
    };
    let (token, kind) = match &account.refresh_token {
        Some(refresh) => (refresh, "refresh_token"),
        None => (&account.access_token, "access_token"),
    };
    let fields = [("token", token.as_str()), ("token_type_hint", kind)];
    let _ = post_form(url, &fields, &account.client, ANSWER_TIME);
}

struct Token {
    access: String,
    refresh: Option<String>,
    lasts: Option<Duration>,
}

fn ask(
    url: &Url,
    fields: &[(&str, &str)],
    as_: &Client,
    host: &str,
    time: Duration,
) -> Result<Token, Refused> {
    let (status, answer) = post_form(url, fields, as_, time)?;
    if !status.is_success() {
        let said = error_in(&answer, status);
        let is_over = ["invalid_grant", "invalid_client", "unauthorized_client"];
        return Err(match is_over.contains(&said.as_str()) {
            true => Refused::SignedOut(host.to_owned()),
            false => Refused::Failed(format!("{host} didn’t finish the sign-in ({said}).")),
        });
    }
    let answer: Map<String, Value> = serde_json::from_slice(&answer).unwrap_or_default();
    let text = |name| {
        let text = answer.get(name).and_then(Value::as_str);
        // (It goes into a header.)
        let is_fine = |text: &&str| !text.is_empty() && text.chars().all(|c| c.is_ascii_graphic());
        text.filter(is_fine).map(str::to_owned)
    };
    let Some(access) = text("access_token") else {
        let why = "The sign-in service sent an answer Aere could not read.";
        return Err(Refused::Failed(why.into()));
    };
    let seconds = answer.get("expires_in").and_then(|seconds| {
        let typed = seconds.as_str().and_then(|text| text.parse().ok());
        seconds.as_f64().or(typed)
    });
    let seconds = seconds.filter(|seconds| seconds.is_finite());
    Ok(Token {
        access,
        refresh: text("refresh_token"),
        // (Ten years are for ever.)
        lasts: seconds.map(|seconds| Duration::from_secs_f64(seconds.clamp(0.0, 315_360_000.0))),
    })
}

fn post_form(
    url: &Url,
    fields: &[(&str, &str)],
    client: &Client,
    time: Duration,
) -> Result<(StatusCode, Vec<u8>), Refused> {
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(fields);
    let mut proof = None;
    match (client.proof, &client.secret) {
        (Proof::Basic, Some(secret)) => {
            let part = |text: &str| -> String {
                form_urlencoded::byte_serialize(text.as_bytes()).collect()
            };
            let both = format!("{}:{}", part(&client.id), part(secret));
            proof = Some(format!("Basic {}", STANDARD.encode(both)));
        }
        (Proof::Post, Some(secret)) => {
            form.extend_pairs([("client_id", &client.id), ("client_secret", secret)]);
        }
        _ => {
            form.append_pair("client_id", &client.id);
        }
    }
    let form = form.finish().into_bytes();
    post(url, "application/x-www-form-urlencoded", form, proof, time)
}

/// Follows nothing: a service that is told a secret never sends one on, and whoever it named would get it.
fn post(
    url: &Url,
    kind: &str,
    body: Vec<u8>,
    proof: Option<String>,
    time: Duration,
) -> Result<(StatusCode, Vec<u8>), Refused> {
    let mut request = Request::post(url.as_str())
        .header(header::CONTENT_TYPE, kind)
        .header(header::ACCEPT, "application/json");
    if let Some(proof) = proof {
        request = request.header(header::AUTHORIZATION, proof);
    }
    let request = request.body(body).map_err(|_| unreached())?;
    let agent = agent(url);
    let request = agent.configure_request(request);
    let request = request.timeout_global(Some(time)).build();
    let mut answer = agent.run(request).map_err(|_| unreached())?;
    Ok((answer.status(), body_of(&mut answer)?))
}

fn unreached() -> Refused {
    Refused::Failed("The sign-in service could not be reached.".into())
}

fn body_of(answer: &mut ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, Refused> {
    let mut body = Vec::new();
    // (ureq's own limit counts what is still packed.)
    let read = answer.body_mut().as_reader().take(MAX_ANSWER + 1);
    { read }.read_to_end(&mut body).map_err(|_| unreached())?;
    if body.len() as u64 > MAX_ANSWER {
        return Err(Refused::Failed(
            "The sign-in service sent too much data.".into(),
        ));
    }
    Ok(body)
}

/// What a failed answer calls it. Never what was asked.
fn error_in(answer: &[u8], status: StatusCode) -> String {
    let answer: Value = serde_json::from_slice(answer).unwrap_or_default();
    let error = &answer["error"];
    match error.as_str().or_else(|| error["message"].as_str()) {
        Some(error) => short(error, 120),
        None => format!("HTTP {}", status.as_u16()),
    }
}

enum Described {
    As(Map<String, Value>),
    Not,
    /// It didn't answer, or has a problem of its own.
    Down,
}

/// The JSON object at `url`, for the tool at `server`.
fn described(url: &Url, server: &Url) -> Described {
    let mut url = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        let request = Request::get(url.as_str()).header(header::ACCEPT, "application/json");
        let Ok(request) = request.body(()) else {
            return Described::Not;
        };
        let agent = agent(&url);
        let request = agent.configure_request(request);
        let request = request.timeout_global(Some(ANSWER_TIME)).build();
        let Ok(mut answer) = agent.run(request) else {
            return Described::Down;
        };
        let status = answer.status();
        if status.is_redirection() {
            let to = answer.headers().get(header::LOCATION);
            let to = to.and_then(|to| url.join(to.to_str().ok()?).ok());
            let Some(to) = to.filter(|to| address::may_ask(to, server)) else {
                return Described::Not;
            };
            url = to;
            continue;
        }
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            return Described::Down;
        }
        if !status.is_success() {
            return Described::Not;
        }
        let Ok(answer) = body_of(&mut answer) else {
            return Described::Down;
        };
        return serde_json::from_slice(&answer).map_or(Described::Not, Described::As);
    }
    Described::Not
}

fn service_for(server: &Url, wanted: &Wanted, stop: &Stop) -> Result<Service, Refused> {
    let host = address::host(server).to_owned();
    if !address::may_reach(server) {
        return Err(Refused::NoPage(host));
    }
    let not_secure = || {
        Refused::Unsafe(format!(
            "{host}’s sign-in page isn’t at a secure address, so Aere stopped."
        ))
    };
    let asked = |text: &str| {
        let url = Url::parse(text).ok()?;
        address::may_ask(&url, server).then_some(url)
    };
    // Something on the way couldn't be reached: then nothing is said about whether there is a page.
    let mut is_down = false;
    let mut read = |url: &Url| {
        if stop.is_stopped() {
            return Err(Refused::Cancelled);
        }
        Ok(match described(url, server) {
            Described::As(document) => Some(document),
            Described::Not => None,
            Described::Down => {
                is_down = true;
                None
            }
        })
    };
    // The tool's own description: where it said, else where it belongs.
    let (mut resource, mut issuer) = (address::origin(server) + path_of(server), None);
    let mut listed = None;
    let said = wanted.metadata.as_deref().and_then(asked);
    let places = said
        .into_iter()
        .chain(well_known("oauth-protected-resource", server));
    for place in places {
        let Some(document) = read(&place)? else {
            continue;
        };
        if let Some(named) = document.get("resource").and_then(Value::as_str) {
            if !covers(named, server) {
                return Err(Refused::Unsafe(format!(
                    "{host} describes the sign-in of another address, so Aere stopped."
                )));
            }
            resource = named.to_owned();
        }
        let services = texts(&document, "authorization_servers").unwrap_or_default();
        if !services.is_empty() {
            let mut fine = services.into_iter().filter(|one| asked(one).is_some());
            issuer = Some(fine.next().ok_or_else(not_secure)?);
        }
        listed = texts(&document, "scopes_supported").map(|scopes| scopes.join(" "));
        break;
    }
    // (With no description, the tool is its own service: servers from before there was one.)
    let issuer = issuer.unwrap_or_else(|| address::origin(server));
    let named = Url::parse(&issuer).map_err(|_| Refused::NoPage(host.clone()))?;
    for place in service_places(&named) {
        let Some(document) = read(&place)? else {
            continue;
        };
        let own = document.get("issuer").and_then(Value::as_str);
        // It has to be about the service that was asked for. (Many write their name with and without a slash at the end, and it names the
        // same place.)
        let is_it = |own: &&str| own.trim_end_matches('/') == issuer.trim_end_matches('/');
        let Some(own) = own.filter(is_it) else {
            continue;
        };
        let at = |name: &str| document.get(name).and_then(Value::as_str).and_then(asked);
        let (Some(authorize), Some(token)) = (at("authorization_endpoint"), at("token_endpoint"))
        else {
            return Err(not_secure());
        };
        let has = |name: &str, one: &str| {
            texts(&document, name).is_some_and(|all| all.iter().any(|this| this == one))
        };
        if !has("code_challenge_methods_supported", "S256") {
            return Err(Refused::Unsafe(format!(
                "{host}’s sign-in lacks a protection Aere insists on (PKCE), so Aere stopped."
            )));
        }
        let scope = wanted.scope.clone().or(listed);
        let lasts = has("scopes_supported", "offline_access").then_some("offline_access");
        let says_issuer = document.get("authorization_response_iss_parameter_supported");
        return Ok(Service {
            resource,
            issuer: own.to_owned(),
            authorize,
            token,
            registration: at("registration_endpoint"),
            revocation: at("revocation_endpoint"),
            scope: both(scope.as_deref(), lasts),
            says_issuer: says_issuer.and_then(Value::as_bool).unwrap_or(false),
            proofs: texts(&document, "token_endpoint_auth_methods_supported"),
        });
    }
    Err(match is_down {
        true => Refused::Failed(format!(
            "{host}’s sign-in can’t be reached right now. Try again in a little while."
        )),
        false => Refused::NoPage(host),
    })
}

fn texts(document: &Map<String, Value>, name: &str) -> Option<Vec<String>> {
    let all = document.get(name)?.as_array()?.iter();
    Some(
        all.filter_map(|one| one.as_str().map(str::to_owned))
            .collect(),
    )
}

/// Without a slash at its end: "" for the root.
fn path_of(url: &Url) -> &str {
    url.path().strip_suffix('/').unwrap_or(url.path())
}

/// Whether the description of `resource` is about `server`: the same site, and its path or one above it.
fn covers(resource: &str, server: &Url) -> bool {
    let Ok(named) = Url::parse(resource) else {
        return false;
    };
    let rest = path_of(server).strip_prefix(path_of(&named));
    named.fragment().is_none()
        && named.origin() == server.origin()
        && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `/.well-known/<name>/path`, then `/.well-known/<name>`.
fn well_known(name: &str, of: &Url) -> Vec<Url> {
    let (origin, path) = (address::origin(of), path_of(of));
    let mut places = vec![format!("{origin}/.well-known/{name}{path}")];
    if !path.is_empty() {
        places.push(format!("{origin}/.well-known/{name}"));
    }
    places
        .iter()
        .filter_map(|place| Url::parse(place).ok())
        .collect()
}

/// Where a service describes itself, in the order the specification has them.
fn service_places(issuer: &Url) -> Vec<Url> {
    let (origin, path) = (address::origin(issuer), path_of(issuer));
    let mut places = vec![
        format!("{origin}/.well-known/oauth-authorization-server{path}"),
        format!("{origin}/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        places.push(format!("{origin}{path}/.well-known/openid-configuration"));
    }
    places
        .iter()
        .filter_map(|place| Url::parse(place).ok())
        .collect()
}

fn register(service: &Service, back: &str) -> Result<Client, Refused> {
    let host = service.host();
    let Some(url) = &service.registration else {
        return Err(Refused::OnlyKnownApps(host));
    };
    // An app can't keep a secret from the owner of the computer, so it asks for none. A service may insist.
    let takes =
        |proof: &str| (service.proofs.as_ref()).is_some_and(|all| all.iter().any(|p| p == proof));
    let proof = match () {
        () if service.proofs.is_none() || takes("none") => Proof::None,
        () if takes("client_secret_post") => Proof::Post,
        () => Proof::Basic,
    };
    let mut about = json!({
        "client_name": "Aere Agents", "redirect_uris": [back], "response_types": ["code"],
        "grant_types": ["authorization_code", "refresh_token"], "application_type": "native",
        "token_endpoint_auth_method": proof,
    });
    if let Some(scope) = &service.scope {
        about["scope"] = json!(scope);
    }
    let about = about.to_string().into_bytes();
    let (status, answer) = post(url, "application/json", about, None, ANSWER_TIME)?;
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Err(Refused::OnlyKnownApps(host));
    }
    #[derive(Deserialize)]
    struct Given {
        client_id: String,
        client_secret: Option<String>,
        token_endpoint_auth_method: Option<Value>,
    }
    let given = serde_json::from_slice::<Given>(&answer).ok();
    let given = given.filter(|given| status.is_success() && !given.client_id.is_empty());
    let Some(given) = given else {
        let why = error_in(&answer, status);
        return Err(Refused::Failed(format!(
            "{host} didn’t let Aere introduce itself ({}).",
            words::sentence(&why, &[]).trim_end_matches('.')
        )));
    };
    let secret = given.client_secret.filter(|secret| !secret.is_empty());
    let named = given.token_endpoint_auth_method;
    let named = named.and_then(|named| serde_json::from_value(named).ok());
    let otherwise = match proof {
        Proof::None => Proof::Post,
        proof => proof,
    };
    let proof = match secret {
        None => Proof::None,
        Some(_) => named.unwrap_or(otherwise),
    };
    Ok(Client {
        id: given.client_id,
        secret,
        proof,
    })
}
