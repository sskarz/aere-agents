// Changed for Aere Agents: new here.
//! Connecting OpenRouter: the person says yes on OpenRouter's page in their
//! browser, which sends the browser back to an address on this computer with
//! a code, and for that code OpenRouter gives a key.
//!
//! The code comes to `127.0.0.1`, to a port and a path made for this one
//! time. Nobody else knows the path, and the code is worth nothing without
//! the word it was asked with (PKCE), which stays here.

use super::{Found, Kept, Keys, STOPPED};
use crate::asks::{self, Ask, NoAnswer, Web};
use crate::lock;
use loft_protocol::{KeyService, SecretString};
use sha2::{Digest as _, Sha256};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle};

const PAGE: &str = "https://openrouter.ai/auth";
const KEYS: &str = "https://openrouter.ai/api/v1/auth/keys";
/// What the key may spend, in dollars, and for how long. The person can
/// change both on that page.
const LIMIT: &str = "10";
const DAYS: i64 = 30;
/// How long the person has.
const WITHIN: Duration = Duration::from_secs(300);
/// So many programs of this computer are heard at a time, each so long. Of
/// more the first goes: a crowd of them can't keep the browser out.
pub(super) const MOST_CALLERS: usize = 32;
const CALLER_WITHIN: Duration = Duration::from_secs(10);
const LONGEST_HEAD: usize = 16 * 1024;
const LONGEST_CODE: usize = 4096;

/// Waits for the person to be done on the page, until it is dropped.
pub(super) struct Waiting {
    done: watch::Receiver<Option<Result<(), String>>>,
    waits: JoinHandle<()>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.waits.abort();
    }
}

/// 244 bits of the system's randomness, in letters that an address takes as
/// they are.
fn secret() -> SecretString {
    let half = || uuid::Uuid::new_v4().simple().to_string();
    SecretString::new(half() + &half())
}

fn hashed(word: &SecretString) -> String {
    use base64::Engine as _;
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    engine.encode(Sha256::digest(word.expose()))
}

impl Keys {
    /// The page the person says yes on. From now on their browser is waited
    /// for.
    pub(super) async fn connect(self: &Arc<Self>) -> Result<String, String> {
        let round = self.begin(None);
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await;
        let listener = listener.and_then(|on| Ok((on.local_addr()?.port(), on)));
        let (port, listener) = listener.map_err(|err| {
            tracing::warn!(%err, "no port for OpenRouter's answer");
            "Aere couldn't wait for OpenRouter's answer. Try again.".to_owned()
        })?;
        let (word, path) = (secret(), format!("/openrouter/{}", secret().expose()));
        let until = chrono::Utc::now() + chrono::Duration::days(DAYS);
        let page = url::Url::parse_with_params(
            PAGE,
            [
                ("callback_url", &*format!("http://127.0.0.1:{port}{path}")),
                ("code_challenge", &*hashed(&word)),
                ("code_challenge_method", "S256"),
                ("limit", LIMIT),
                (
                    "expires_at",
                    &*until.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                ),
            ],
        );
        let page = page.map_err(|err| err.to_string())?;
        let (say, done) = watch::channel(None);
        let keys = Arc::downgrade(self);
        let web = self.web.clone();
        let waits = tokio::spawn(async move {
            let code = tokio::time::timeout(WITHIN, code(listener, &path)).await;
            let key = match code {
                Ok(Some(code)) => key(&web, &code, &word).await,
                Ok(None) => Err("The sign-in was declined in the browser.".into()),
                Err(_) => Err("The sign-in took too long and was stopped. Try again.".into()),
            };
            let Some(keys) = keys.upgrade() else { return };
            let kept = match key {
                Ok(key) => keys.connected_with(round, key).await,
                Err(why) => Err(why),
            };
            say.send_replace(Some(kept));
        });
        let waiting = Waiting { done, waits };
        let mut place = lock(&self.waiting);
        // (Pressed Cancel already.)
        if !self.is_on(None, round) {
            return Err(STOPPED.into());
        }
        *place = Some(waiting);
        Ok(page.into())
    }

    /// Once the person is done there.
    pub(super) async fn connected(&self) -> Result<(), String> {
        let done = lock(&self.waiting).as_ref().map(|w| w.done.clone());
        let Some(mut done) = done else {
            return Err(STOPPED.into());
        };
        let said = done.wait_for(Option::is_some).await;
        said.ok()
            .and_then(|said| said.clone())
            .unwrap_or_else(|| Err(STOPPED.into()))
    }

    /// OpenRouter made `key`. Unless it refuses that itself it is kept, also
    /// when it can't be asked: it would be live there and nowhere here.
    async fn connected_with(&self, round: u64, key: SecretString) -> Result<(), String> {
        let found = self.check_key(KeyService::OpenRouter, &key).await;
        if found == Found::Refused {
            let why = found.why_not("OpenRouter");
            return Err(why.map(|(why, _)| why).unwrap_or_default());
        }
        let one = Kept {
            key: Some(key),
            is_connected: true,
            check: Some(found.check()),
            ..Kept::default()
        };
        self.keep(round, KeyService::OpenRouter, one)
    }
}

/// The code the browser brings to `path`. `None`: the person said no there.
async fn code(listener: TcpListener, path: &str) -> Option<SecretString> {
    let (say, mut heard) = mpsc::channel::<Option<SecretString>>(1);
    let mut callers: VecDeque<AbortHandle> = VecDeque::new();
    let code = loop {
        tokio::select! {
            Some(code) = heard.recv() => break code,
            came = listener.accept() => {
                let Ok((caller, _)) = came else {
                    // (No file left for one more, say.)
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                callers.retain(|one| !one.is_finished());
                if callers.len() >= MOST_CALLERS
                    && let Some(first) = callers.pop_front()
                {
                    first.abort();
                }
                let (path, say) = (path.to_owned(), say.clone());
                let hears = async move {
                    let answer = tokio::time::timeout(CALLER_WITHIN, answer(caller, &path)).await;
                    if let Ok(Some(code)) = answer {
                        let _ = say.try_send(code);
                    }
                };
                callers.push_back(tokio::spawn(hears).abort_handle());
            }
        }
    };
    for caller in callers {
        caller.abort();
    }
    code
}

/// Hear one caller out and answer it. `None`: it isn't the browser with what
/// is waited for.
async fn answer(mut caller: TcpStream, path: &str) -> Option<Option<SecretString>> {
    let mut head = Vec::new();
    let mut some = [0; 4096];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = caller.read(&mut some).await.ok()?;
        if read == 0 || head.len() + read > LONGEST_HEAD {
            return None;
        }
        head.extend(&some[..read]);
    }
    let said = brought(&head, path);
    let (status, words) = match &said {
        Some(Some(_)) => ("200 OK", "Done. You can go back to Aere."),
        Some(None) => ("200 OK", "Nothing was connected. You can go back to Aere."),
        None => ("404 Not Found", "There is nothing here."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Aere</title>\
         <p style=\"font:16px system-ui;margin:20vh auto;text-align:center\">{words}"
    );
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = caller.write_all(answer.as_bytes()).await;
    let _ = caller.shutdown().await;
    said
}

/// What is in a request for `path`: a code, or that there is none.
fn brought(head: &[u8], path: &str) -> Option<Option<SecretString>> {
    let head = std::str::from_utf8(head).ok()?;
    let mut line = head.lines().next()?.split(' ');
    let (method, asked) = (line.next()?, line.next()?);
    let (at, with) = asked.split_once('?')?;
    if method != "GET" || at != path {
        return None;
    }
    let mut with = url::form_urlencoded::parse(with.as_bytes());
    let code = with.find(|(name, _)| matches!(&**name, "code" | "error"))?;
    match &*code.0 {
        "code" if !code.1.is_empty() && code.1.len() <= LONGEST_CODE => {
            Some(Some(SecretString::new(code.1)))
        }
        "code" => None,
        _ => Some(None),
    }
}

/// The key OpenRouter gives for `code`.
async fn key(
    web: &Option<Arc<dyn Web>>,
    code: &SecretString,
    word: &SecretString,
) -> Result<SecretString, String> {
    let body = serde_json::json!({
        "code": code.expose(),
        "code_verifier": word.expose(),
        "code_challenge_method": "S256",
    });
    let ask = Ask {
        method: "POST",
        address: KEYS.into(),
        headers: Vec::new(),
        body: Some(SecretString::new(body.to_string())),
        within: super::SERVICE_WITHIN,
    };
    let answer = asks::ask(web, ask).await.map_err(|err| match err {
        NoAnswer::Silence => "Aere couldn't reach OpenRouter. Check your connection and try again.",
        NoAnswer::TooLong => "OpenRouter sent an answer Aere couldn't read.",
    })?;
    if !answer.is_ok() {
        return Err(format!(
            "OpenRouter answered with a problem ({}). Try again later.",
            answer.status
        ));
    }
    let answer = answer.json();
    let key = answer
        .as_ref()
        .and_then(|answer| answer.get("key")?.as_str());
    let is_one = |key: &&str| super::wrong_with(key, KeyService::OpenRouter).is_none();
    key.filter(is_one)
        .map(SecretString::new)
        .ok_or_else(|| "OpenRouter sent an answer Aere couldn't read.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_browser_with_a_code_is_heard() {
        let heard = |line: &str| {
            let head = format!("{line}\r\nHost: 127.0.0.1\r\n\r\n");
            brought(head.as_bytes(), "/openrouter/abc")
                .map(|code| code.map(|code| code.expose().to_owned()))
        };
        let code = |code: &str| Some(Some(code.to_owned()));
        assert_eq!(
            heard("GET /openrouter/abc?code=x%2By HTTP/1.1"),
            code("x+y")
        );
        assert_eq!(heard("GET /openrouter/abc?a=1&code=2 HTTP/1.1"), code("2"));
        assert_eq!(heard("GET /openrouter/abc?error=no HTTP/1.1"), Some(None));
        for line in [
            "GET /openrouter/abd?code=x HTTP/1.1",
            "GET /openrouter/abc/?code=x HTTP/1.1",
            "GET /openrouter/abc HTTP/1.1",
            "GET /openrouter/abc?code= HTTP/1.1",
            "POST /openrouter/abc?code=x HTTP/1.1",
            "GET",
            "",
        ] {
            assert_eq!(heard(line), None, "{line}");
        }
        let long = "x".repeat(LONGEST_CODE + 1);
        let line = format!("GET /openrouter/abc?code={long} HTTP/1.1");
        assert_eq!(heard(&line), None);
    }

    #[test]
    fn no_two_secrets_are_the_same_and_an_address_takes_them() {
        let (one, two) = (secret(), secret());
        assert_ne!(one, two);
        assert_eq!(one.expose().len(), 64);
        assert!(one.expose().bytes().all(|b| b.is_ascii_alphanumeric()));
        // From RFC 7636.
        let word = SecretString::new("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(hashed(&word), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }
}
