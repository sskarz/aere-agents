use crate::Stop;
use crate::sign_in::{Account, PAGE_TIME, Refused, Waiting, begin, end, renewed};
use crate::tests::{Asked, JSON, site, write};
use crate::web::Wanted;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

type Told = Arc<Mutex<Vec<(String, String)>>>;

/// A tool and its sign-in service at one address. `change`: what is different about the service's description, `answers` about what it says
/// when it is sent something.
fn service(
    change: impl Fn(&str, &mut Value) + Send + Sync + 'static,
    answers: impl Fn(&Asked) -> Option<(&'static str, String)> + Send + Sync + 'static,
) -> (Url, Told) {
    let told = Told::default();
    let tells = told.clone();
    let there = site(move |asked, stream| {
        let origin = format!("http://{}", asked.headers["host"]);
        let mut document = match asked.path.as_str() {
            "/.well-known/oauth-protected-resource/mcp" => json!({
                "resource": format!("{origin}/mcp"), "authorization_servers": [format!("{origin}/")],
                "scopes_supported": ["read", "write"],
            }),
            "/.well-known/oauth-authorization-server" => json!({
                "issuer": origin, "authorization_endpoint": format!("{origin}/sign-in?tenant=a%20b"),
                "token_endpoint": format!("{origin}/token"), "registration_endpoint": format!("{origin}/register"),
                "revocation_endpoint": format!("{origin}/revoke"), "code_challenge_methods_supported": ["S256"],
                "scopes_supported": ["read", "offline_access"],
                "authorization_response_iss_parameter_supported": true,
            }),
            _ if asked.method == "GET" => return write(stream, "404 Not Found", "", ""),
            path => {
                tells
                    .lock()
                    .unwrap()
                    .push((path.into(), asked.body.clone()));
                let (status, body) = answers(&asked).unwrap_or_else(|| {
                    let body = match path {
                        "/register" => json!({ "client_id": "us" }),
                        "/token" => json!({ "access_token": "one", "refresh_token": "more", "expires_in": "60" }),
                        _ => json!({}),
                    };
                    ("200 OK", body.to_string())
                });
                return write(stream, status, JSON, &body);
            }
        };
        change(&origin, &mut document);
        write(stream, "200 OK", JSON, &document.to_string());
    });
    (there, told)
}

fn usual() -> (Url, Told) {
    service(|_, _| {}, |_| None)
}

fn began(there: &Url) -> Result<Waiting, Refused> {
    begin(there, &Wanted::default(), None, &Stop::default())
}

fn items(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}

/// What the page's service has the person's browser ask for.
fn comes_back(page: &Url, with: &[(&str, &str)]) -> String {
    let back = Url::parse(&items(page)["redirect_uri"]).unwrap();
    let mut to = back.clone();
    to.query_pairs_mut().extend_pairs(with);
    let mut stream = TcpStream::connect(("127.0.0.1", back.port().unwrap())).unwrap();
    let query = to.query().unwrap_or_default();
    write!(
        stream,
        "GET {}?{query} HTTP/1.1\r\nHost: x\r\n\r\n",
        to.path()
    )
    .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

fn finished(
    waiting: Waiting,
    person: impl FnOnce(Url) + Send + 'static,
) -> Result<Account, Refused> {
    let page = waiting.page.clone();
    let person = std::thread::spawn(move || person(page));
    let done = waiting.finish(Duration::from_secs(20), &Stop::default());
    person.join().unwrap();
    done
}

/// The usual service, and the person says yes.
fn signed_in(there: &Url) -> Account {
    let issuer = there.origin().ascii_serialization();
    let done = finished(began(there).unwrap(), move |page| {
        let state = &items(&page)["state"];
        let answer = comes_back(
            &page,
            &[("code", "c 1"), ("state", state), ("iss", &issuer)],
        );
        assert!(answer.contains("You are signed in."), "{answer}");
    });
    done.unwrap()
}

#[test]
fn a_person_signs_in_and_the_sign_in_is_renewed_and_ended() {
    let (there, told) = usual();
    let waiting = began(&there).unwrap();
    let page = waiting.page.clone();
    let asks = items(&page);
    assert_eq!(page.path(), "/sign-in");
    assert_eq!(asks["tenant"], "a b");
    assert_eq!(asks["client_id"], "us");
    assert_eq!(asks["resource"], there.as_str());
    assert_eq!(asks["scope"], "read write offline_access");
    assert_eq!(asks["prompt"], "consent");
    assert_eq!(asks["code_challenge_method"], "S256");
    assert!(!page.query().unwrap().contains('+'));
    drop(waiting);

    let account = signed_in(&there);
    assert_eq!(account.header(), "Bearer one");
    assert!(account.is_old() && !account.is_over());
    assert_eq!(format!("{account:?}"), "Account");
    let kept = Account::parse(&account.to_text()).unwrap();
    assert_eq!(kept, account);

    let sent = told.lock().unwrap().last().unwrap().clone();
    let sent: HashMap<_, _> = url::form_urlencoded::parse(sent.1.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(
        (&*sent["code"], &*sent["resource"]),
        ("c 1", there.as_str())
    );
    let verifier = &sent["code_verifier"];
    assert!((43..=128).contains(&verifier.len()));
    assert_ne!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)),
        asks["code_challenge"],
        "each sign-in has its own"
    );

    assert_eq!(renewed(&account).unwrap().header(), "Bearer one");
    end(&account);
    let told = told.lock().unwrap();
    let (path, sent) = &told[told.len() - 2];
    assert_eq!(path, "/token");
    assert!(sent.contains("grant_type=refresh_token&refresh_token=more"));
    let (path, sent) = told.last().unwrap();
    assert_eq!(path, "/revoke");
    assert!(sent.contains("token=more"));
}

#[test]
fn the_code_goes_with_what_the_page_was_told() {
    let (there, told) = usual();
    let issuer = there.origin().ascii_serialization();
    let waiting = began(&there).unwrap();
    let challenge = items(&waiting.page)["code_challenge"].clone();
    finished(waiting, move |page| {
        let state = &items(&page)["state"];
        comes_back(&page, &[("code", "c"), ("state", state), ("iss", &issuer)]);
    })
    .unwrap();
    let sent = told.lock().unwrap().last().unwrap().1.clone();
    let sent: HashMap<_, _> = url::form_urlencoded::parse(sent.as_bytes())
        .into_owned()
        .collect();
    let of = URL_SAFE_NO_PAD.encode(Sha256::digest(&sent["code_verifier"]));
    assert_eq!(of, challenge);
}

#[test]
fn only_the_one_right_answer_ends_the_wait() {
    let (there, _) = usual();
    let issuer = there.origin().ascii_serialization();
    let account = finished(began(&there).unwrap(), move |page| {
        let state = items(&page)["state"].clone();
        let port = Url::parse(&items(&page)["redirect_uri"]).unwrap().port();
        // Many who say nothing.
        let silent = || TcpStream::connect(("127.0.0.1", port.unwrap())).unwrap();
        let _silent: Vec<_> = (0..40).map(|_| silent()).collect();
        let wrong = comes_back(
            &page,
            &[("code", "x"), ("state", "other"), ("iss", &issuer)],
        );
        assert!(wrong.starts_with("HTTP/1.1 400"), "{wrong}");
        let twice = [("code", "x"), ("code", "y"), ("state", &state)];
        assert!(comes_back(&page, &twice).starts_with("HTTP/1.1 400"));
        let none = [("state", &*state), ("iss", &issuer)];
        assert!(comes_back(&page, &none).contains("No code arrived"));
        let right = [("code", "c"), ("state", &*state), ("iss", &issuer)];
        assert!(comes_back(&page, &right).starts_with("HTTP/1.1 200"));
    });
    assert_eq!(account.unwrap().header(), "Bearer one");
}

#[test]
fn an_answer_of_another_service_is_not_taken() {
    for iss in [Some("https://evil.example"), None] {
        let (there, told) = usual();
        let refused = finished(began(&there).unwrap(), move |page| {
            let state = &items(&page)["state"];
            let mut answer = vec![("code", "c"), ("state", state)];
            answer.extend(iss.map(|iss| ("iss", iss)));
            comes_back(&page, &answer);
        });
        assert!(matches!(refused, Err(Refused::Unsafe(_))), "{refused:?}");
        let told = told.lock().unwrap();
        assert!(told.iter().all(|(path, _)| path != "/token"));
    }
}

#[test]
fn a_person_who_says_no_or_stops_or_is_gone_ends_it() {
    let (there, _) = usual();
    let issuer = there.origin().ascii_serialization();
    let refused = finished(began(&there).unwrap(), move |page| {
        let state = &items(&page)["state"];
        let no = [
            ("error", "access_denied"),
            ("state", state),
            ("iss", &*issuer),
        ];
        comes_back(&page, &no);
    });
    assert_eq!(refused, Err(Refused::Cancelled));

    let waiting = began(&there).unwrap();
    let stopped = Stop::default();
    let refused = std::thread::scope(|scope| {
        let waits = scope.spawn(|| waiting.finish(PAGE_TIME, &stopped));
        stopped.stop();
        waits.join().unwrap()
    });
    assert_eq!(refused, Err(Refused::Cancelled));

    let waiting = began(&there).unwrap();
    let refused = waiting.finish(Duration::ZERO, &Stop::default());
    assert_eq!(refused, Err(Refused::TimedOut));
}

#[test]
fn what_a_service_says_of_itself_is_checked() {
    type Change = fn(&str, &mut Value);
    type IsRight = fn(&Refused) -> bool;
    let cases: [(&str, Change, IsRight); 7] = [
        (
            "another tool's",
            |_, d| {
                if d.get("resource").is_some() {
                    d["resource"] = json!("https://other.example/mcp");
                }
            },
            |r| matches!(r, Refused::Unsafe(_)),
        ),
        (
            "a path beside it",
            |origin, d| {
                if d.get("resource").is_some() {
                    d["resource"] = json!(format!("{origin}/mc"));
                }
            },
            |r| matches!(r, Refused::Unsafe(_)),
        ),
        (
            "no https",
            |_, d| {
                if d.get("resource").is_some() {
                    d["authorization_servers"] = json!(["http://plain.example"]);
                }
            },
            |r| matches!(r, Refused::Unsafe(_)),
        ),
        (
            "a page without https",
            |_, d| {
                if d.get("issuer").is_some() {
                    d["authorization_endpoint"] = json!("http://plain.example/in");
                }
            },
            |r| matches!(r, Refused::Unsafe(_)),
        ),
        (
            "no PKCE",
            |_, d| {
                d["code_challenge_methods_supported"] = json!(["plain"]);
            },
            |r| matches!(r, Refused::Unsafe(_)),
        ),
        (
            "another name",
            |_, d| {
                if d.get("issuer").is_some() {
                    d["issuer"] = json!("https://evil.example");
                }
            },
            |r| matches!(r, Refused::NoPage(_)),
        ),
        (
            "no introductions",
            |_, d| {
                d["registration_endpoint"] = Value::Null;
            },
            |r| matches!(r, Refused::OnlyKnownApps(_)),
        ),
    ];
    for (what, change, is_right) in cases {
        let (there, told) = service(change, |_| None);
        let refused = began(&there).unwrap_err();
        assert!(is_right(&refused), "{what}: {refused:?}");
        assert!(told.lock().unwrap().is_empty(), "{what}");
    }
}

#[test]
fn a_secret_a_service_insists_on_is_sent_as_it_wants() {
    let insists = |_: &str, d: &mut Value| {
        d["token_endpoint_auth_methods_supported"] = json!(["client_secret_basic"]);
    };
    let (there, told) = service(insists, |asked| {
        if asked.path == "/token" {
            assert_eq!(asked.headers["authorization"], "Basic dXM6cyUzQXQ=");
        }
        let given = json!({ "client_id": "us", "client_secret": "s:t" });
        (asked.path == "/register").then(|| ("201 Created", given.to_string()))
    });
    signed_in(&there);
    let sent = told.lock().unwrap().last().unwrap().1.clone();
    assert!(!sent.contains("s%3At"), "{sent}");
}

#[test]
fn a_sign_in_that_is_over_and_a_service_that_is_down_are_told_apart() {
    let account = |status, body: &'static str| {
        let (there, _) = service(
            |_, _| {},
            move |asked| {
                let is_renewal = asked.body.contains("refresh_token=more");
                is_renewal.then(|| (status, body.to_owned()))
            },
        );
        signed_in(&there)
    };
    let over = renewed(&account("400 Bad Request", r#"{"error":"invalid_grant"}"#));
    assert_eq!(over, Err(Refused::SignedOut("127.0.0.1".into())));
    let down = renewed(&account("503 Service Unavailable", ""));
    let why = "127.0.0.1 didn’t finish the sign-in (HTTP 503).";
    assert_eq!(down, Err(Refused::Failed(why.into())));
    // Nothing is followed with a token in hand.
    let elsewhere = renewed(&account("307 Temporary Redirect", ""));
    assert!(
        matches!(elsewhere, Err(Refused::Failed(_))),
        "{elsewhere:?}"
    );
}

#[test]
fn a_description_that_is_too_long_isnt_read() {
    let (there, _) = service(
        |_, document| document["padding"] = json!("x".repeat(3 * 1024 * 1024)),
        |_| None,
    );
    assert!(matches!(began(&there), Err(Refused::Failed(_))));
}
