use super::*;
use crate::check::{Checked, check};
use crate::events::Events;
use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;
use url::Url;

const LONG: Duration = Duration::from_secs(30);

pub(crate) fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

#[test]
fn a_tool_is_at_https_or_nearby() {
    for (address, expected) in [
        ("https://example.com/mcp", true),
        ("http://example.com/mcp", false),
        ("http://localhost:3000", true),
        ("http://127.0.0.1:3000", true),
        ("http://[::1]:3000", true),
        ("http://nas.local/mcp", true),
        ("http://192.168.1.4", true),
        ("http://10.0.0.1", true),
        ("http://172.16.0.1", true),
        ("http://172.32.0.1", false),
        ("http://169.254.1.1", true),
        ("http://8.8.8.8", false),
        ("http://localhost.example.com", false),
        ("http://notlocal", false),
        ("http://[2001:db8::1]", false),
        ("http://[fd00::1]", true),
        ("http://[::ffff:8.8.8.8]", false),
    ] {
        assert_eq!(address::may_reach(&url(address)), expected, "{address}");
    }
    for (text, is_web) in [
        ("https://example.com/mcp", true),
        (" HTTP://example.com ", true),
        ("npx -y some-server", false),
        ("https://example.com and more", false),
        ("httpsé", false),
    ] {
        assert_eq!(address::looks_like_web(text), is_web, "{text}");
    }
    assert!(address::web("ftp://example.com").is_none());
    assert!(address::web("https://").is_none());
}

#[test]
fn a_tool_sends_nobody_to_a_home_that_isnt_its_own() {
    let far = url("https://example.com/mcp");
    let near = url("http://192.168.1.4:8080/mcp");
    let office = url("https://tools.corp/mcp");
    for (to, from_far, from_near, from_office) in [
        ("https://login.example.com/", true, true, true),
        ("http://login.example.com/", false, false, false),
        ("http://127.0.0.1:9000/", false, true, false),
        ("https://192.168.1.1/", false, true, false),
        ("https://router/", false, true, true),
        ("https://login.corp/", false, true, true),
        ("https://100.100.1.1/", false, true, true),
        ("https://0.0.0.0/", false, true, true),
        ("https://2130706433/", false, true, false),
        ("https://0x7f000001/", false, true, false),
        ("https://[::ffff:127.0.0.1]/", false, true, false),
        ("https://me@example.com/", false, false, false),
        ("https://example.com/#there", false, false, false),
        ("file:///etc/passwd", false, false, false),
    ] {
        let asks = [&far, &near, &office].map(|server| address::may_ask(&url(to), server));
        assert_eq!(asks, [from_far, from_near, from_office], "{to}");
    }
}

#[test]
fn a_command_is_split_as_a_shell_would() {
    let split = |line| words::split(line, Some(std::path::Path::new("/home/me")));
    let words = |list: &[&str]| {
        Some(
            list.iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>(),
        )
    };
    if cfg!(unix) {
        assert_eq!(
            split(r#"npx  -y "a b" 'c "d"' e\ f"#),
            words(&["npx", "-y", "a b", "c \"d\"", "e f"])
        );
        assert_eq!(split(r#"x "\d+" "\"" ''"#), words(&["x", r"\d+", "\"", ""]));
        assert_eq!(
            split("~/bin/tool ~ ~other a~"),
            words(&["/home/me/bin/tool", "/home/me", "~other", "a~"])
        );
    }
    assert_eq!(
        words::shell_words(r#"C:\Tools\a.exe "D:\My files" \"x"#, true),
        [r"C:\Tools\a.exe", r"D:\My files", "\"x"]
    );
    for nothing in ["", "   ", "''", "\"\" x"] {
        assert_eq!(split(nothing), None, "{nothing:?}");
    }
}

#[test]
fn a_program_is_found_by_its_name_or_its_whole_path_only() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir
        .path()
        .join(if cfg!(windows) { "tool.exe" } else { "tool" });
    std::fs::write(&file, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = dir.path().to_str();
    assert!(launch::program("tool", path).is_some());
    assert!(launch::program(file.to_str().unwrap(), Some("")).is_some());
    for not in ["./tool", "sub/tool", "", "other"] {
        assert_eq!(launch::program(not, path), None, "{not}");
    }
    assert_eq!(launch::program("tool", Some(".")), None);
}

#[test]
fn what_is_started_never_prints_a_key() {
    let keys = BTreeMap::from([("TOKEN".to_owned(), "secret-token".to_owned())]);
    let program = Launch::Program {
        command: "npx".into(),
        args: vec!["secret-token".into()],
        keys: keys.clone(),
        path: None,
        folder: None,
        vars: BTreeMap::new(),
        secrets: Vec::new(),
    };
    let web = Launch::Web {
        url: url("https://example.com/secret-token"),
        headers: keys,
        secrets: Vec::new(),
    };
    for launch in [program, web] {
        let printed = format!("{launch:?}");
        assert!(
            !printed.contains("secret-token") && printed.contains("TOKEN"),
            "{printed}"
        );
        assert_eq!(launch.secrets(), ["secret-token"]);
    }
}

#[test]
fn a_sentence_has_no_key_in_it() {
    let secrets = [
        "Bearer abcdef-1".to_owned(),
        "short".to_owned(),
        "abcdef-1234".to_owned(),
    ];
    for (text, expected) in [
        ("bad Bearer abcdef-1", "bad •••"),
        ("used abcdef-1", "used •••"),
        ("used abcdef-1234!", "used •••!"),
        ("a\nb\t\u{202e}c\u{0}", "a b c"),
        ("short stays", "short stays"),
    ] {
        assert_eq!(words::sentence(text, &secrets), expected, "{text}");
    }
    assert_eq!(words::sentence(&"x".repeat(500), &[]).chars().count(), 201);
}

#[test]
fn events_come_out_whole_however_they_are_cut() {
    let stream = b": hello\r\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata:{\"b\":2}\n\nid: 3\n\ndata: cut";
    for size in [1, 2, 7, 1000] {
        let mut events = Events::default();
        let mut found = Vec::new();
        for chunk in stream.chunks(size) {
            found.extend(events.add(chunk).unwrap());
        }
        assert_eq!(
            found,
            [&b"{\"a\":\n1}"[..], b"{\"b\":2}"],
            "{size} bytes at a time"
        );
    }
    let mut events = Events::default();
    let chunk = vec![b'x'; 1024 * 1024];
    let taken = (0..40).take_while(|_| events.add(&chunk).is_ok()).count();
    assert_eq!(taken, 32, "one that never ends is given up");
}

#[test]
fn a_wish_for_a_sign_in_is_read() {
    let wanted = |status, said| Wanted::of(status, Some(said));
    let is = |metadata: Option<&str>, scope: Option<&str>, more| {
        Some(Wanted {
            metadata: metadata.map(Into::into),
            scope: scope.map(Into::into),
            more,
        })
    };
    let there = "https://a.example/.well-known/oauth-protected-resource";
    let said =
        format!(r#"Bearer realm="a, b=\"c\"", resource_metadata="{there}", scope="read write""#);
    assert_eq!(
        wanted(401, &said),
        is(Some(there), Some("read write"), false)
    );
    assert_eq!(
        wanted(401, "Bearer scope=read,error=x"),
        is(None, Some("read"), false)
    );
    assert_eq!(
        wanted(403, r#"Bearer error="insufficient_scope", scope="all""#),
        is(None, Some("all"), true)
    );
    assert_eq!(wanted(403, "Bearer"), None);
    assert_eq!(wanted(200, &said), None);
    assert_eq!(Wanted::of(401, None), Some(Wanted::default()));
    let long = "=".repeat(20_000);
    assert_eq!(wanted(401, &long), Some(Wanted::default()));
    assert_eq!(wanted(401, "a=\"unfinished \\"), Some(Wanted::default()));
}

// A server that is asked by hand.

struct Heads {
    hears: Receiver<Heard>,
    told: Arc<Mutex<Vec<Problem>>>,
}

impl Heads {
    /// The next message.
    fn line(&self) -> serde_json::Value {
        match self.hears.recv_timeout(LONG).expect("an answer") {
            Heard::Line(line) => serde_json::from_slice(&line).unwrap(),
            Heard::Over => panic!("it is over"),
        }
    }
    fn told(&self) -> Vec<Problem> {
        self.told.lock().unwrap().clone()
    }
}

/// The person is signed in.
fn signed_in(ask: impl Fn(Ask) -> Renewal + Send + Sync + 'static) -> Option<Renew> {
    Some(Renew {
        is_signed_in: true,
        ask: Box::new(ask),
    })
}

fn bearer(key: &str) -> Renewal {
    let headers = [("Authorization".to_owned(), format!("Bearer {key}"))];
    Renewal::Headers(headers.into())
}

fn hooks(renew: Option<Renew>) -> (Hooks, Heads) {
    let (says, hears) = channel();
    let told = Arc::new(Mutex::new(Vec::new()));
    let tells = told.clone();
    let hooks = Hooks {
        heard: Box::new(move |heard| says.send(heard).is_ok()),
        told: Box::new(move |problem| tells.lock().unwrap().push(problem)),
        renew,
    };
    (hooks, Heads { hears, told })
}

const HELLO: &[u8] =
    br#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#;
const READY: &[u8] = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

fn call(id: u32) -> Vec<u8> {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"x"}}}}"#)
        .into_bytes()
}

#[cfg(unix)]
mod programs {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    fn sh(script: &str) -> Launch {
        Launch::Program {
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            keys: BTreeMap::from([("TOKEN".into(), "secret-token".into())]),
            path: Some("/usr/bin:/bin".into()),
            folder: None,
            vars: BTreeMap::new(),
            secrets: Vec::new(),
        }
    }

    fn env() -> HashMap<String, String> {
        HashMap::from([("FROM_THE_PERSON".to_owned(), "yes".to_owned())])
    }

    fn tried(script: &str, time: Duration) -> Checked {
        check("Tool", sh(script), &env(), None, time, &Stop::default())
    }

    const SAYS_HELLO: &str = r#"read a; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25"}}'; read b; read c; "#;

    #[test]
    fn a_check_lists_every_page_of_tools() {
        let pages = tried(
            &(SAYS_HELLO.to_owned()
                + r#"echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"send"},{"name":"read"}],"nextCursor":"n"}}'; read d; case "$d" in *cursor*) echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"last"}]}}';; esac; read e"#),
            LONG,
        );
        assert_eq!(
            pages,
            Checked {
                tools: ["send", "read", "last"].map(Into::into).into(),
                ..Checked::default()
            }
        );
    }

    #[test]
    fn a_check_says_what_went_wrong_without_the_key() {
        for (script, expected) in [
            (SAYS_HELLO.to_owned() + r#"echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[]}}'; read d"#, "It started, but it has no tools."),
            (r#"read a; echo '{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"no secret-token here"}}'; read b"#.into(), "no ••• here"),
            (r#"echo "npm notice new" >&2; echo "Error: $TOKEN is wrong" >&2; echo "   at main (index.js:3)" >&2; exit 1"#.into(), "It stopped right after it started: Error: ••• is wrong"),
            ("exit 0".into(), "It stopped right after it started."),
            (SAYS_HELLO.to_owned() + "exit 1", "It stopped before it said what it can do."),
        ] {
            assert_eq!(tried(&script, LONG).problem.as_deref(), Some(expected), "{script}");
        }
        let silent = tried("exec sleep 60", Duration::from_secs(1));
        assert_eq!(
            silent.problem.as_deref(),
            Some("It didn’t answer within 1 second.")
        );
        let gone = Launch::Program {
            command: "no-such-tool".into(),
            args: vec![],
            keys: BTreeMap::new(),
            path: None,
            folder: None,
            vars: BTreeMap::new(),
            secrets: Vec::new(),
        };
        let gone = check("Tool", gone, &env(), None, LONG, &Stop::default());
        assert_eq!(
            gone.problem.as_deref(),
            Some("There is no program called no-such-tool on this computer.")
        );
    }

    /// Whether the program that wrote its number there still runs.
    fn runs(file: &Path) -> bool {
        let pid = std::fs::read_to_string(file).unwrap();
        // (A zombie that nobody waited for yet is over too.)
        let stat = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&stat.stdout).trim().to_owned();
        !stat.is_empty() && !stat.starts_with('Z')
    }

    fn until(what: impl Fn() -> bool) {
        let end = Instant::now() + LONG;
        while !what() {
            assert!(Instant::now() < end, "it never came");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_check_that_is_stopped_ends_the_program_and_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("started");
        let stop = Stop::default();
        let script = format!(
            "sleep 600 & echo $! > '{0}.new'; mv '{0}.new' '{0}'; wait",
            mark.display()
        );
        let begun = Instant::now();
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                check(
                    "Tool",
                    sh(&script),
                    &env(),
                    None,
                    Duration::from_secs(600),
                    &stop,
                )
            });
            until(|| mark.exists());
            assert!(runs(&mark));
            stop.stop();
            assert_eq!(
                task.join().unwrap().problem.as_deref(),
                Some("It was stopped.")
            );
        });
        assert!(begun.elapsed() < LONG);
        until(|| !runs(&mark));
    }

    #[test]
    fn an_agent_talks_with_the_program_itself() {
        let (hooks, heads) = hooks(None);
        let script = r#"echo "Welcome to the tool"; read a; echo '{"jsonrpc":"2.0","id":0,"result":{}}'; read b; printf '%s\n' "$b"; echo "{\"env\":\"$FROM_THE_PERSON $TOKEN $PATH\",\"at\":\"$PWD\"}"; exit 0"#;
        let server = Server::open("Tool", sh(script), &env(), hooks);
        server.say(HELLO);
        assert_eq!(heads.line()["id"], 0);
        server.say(call(7));
        assert_eq!(heads.line()["id"], 7, "a line goes as it is");
        let last = heads.line();
        assert_eq!(last["env"], "yes secret-token /usr/bin:/bin");
        let home = std::env::home_dir().unwrap().canonicalize().unwrap();
        assert_eq!(last["at"], home.to_str().unwrap());
        assert_eq!(heads.hears.recv_timeout(LONG), Ok(Heard::Over));
        assert!(heads.told().is_empty());
        server.end();
    }

    #[test]
    fn one_that_doesnt_start_is_a_server_without_tools_that_says_why() {
        // (It may stop before or after the agent's first word.)
        for script in [
            "echo 'Error: bad secret-token' >&2; exit 1",
            "read a; echo 'Error: bad secret-token' >&2; exit 1",
        ] {
            let (hooks, heads) = hooks(None);
            let server = Server::open("Tool", sh(script), &env(), hooks);
            server.say(HELLO);
            let hello = heads.line();
            assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
            let why = "Tool couldn’t start: It stopped right after it started: Error: bad •••";
            assert_eq!(hello["result"]["instructions"], why);
            server.say(READY);
            server.say(&br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#[..]);
            assert_eq!(heads.line()["result"]["tools"], serde_json::json!([]));
            server.say(call(2));
            assert_eq!(heads.line()["error"]["message"], why);
            let told = heads.told();
            assert_eq!(told.len(), 1);
            assert_eq!(
                (told[0].why.as_str(), told[0].is_open),
                ("It stopped right after it started: Error: bad •••", false)
            );
        }
    }

    /// One that never reads what it is told, and doesn't end when it is asked to.
    #[test]
    fn a_program_that_doesnt_listen_ends_with_its_agent() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("pid");
        let (hooks, _heads) = hooks(None);
        let script = format!(
            "trap '' TERM; echo $$ > '{0}.new'; mv '{0}.new' '{0}'; while :; do sleep 1; done",
            mark.display()
        );
        let server = Server::open("Tool", sh(&script), &env(), hooks);
        until(|| mark.exists());
        std::thread::scope(|scope| {
            let (says, begins) = channel();
            let server = &server;
            let waits = scope.spawn(move || {
                says.send(()).unwrap();
                server.say(vec![b'x'; 4 * 1024 * 1024]);
            });
            begins.recv().unwrap();
            std::thread::sleep(Duration::from_millis(100));
            assert!(!waits.is_finished() && runs(&mark));
            server.end();
            waits.join().unwrap();
        });
        until(|| !runs(&mark));
    }
}

/// What npm puts beside a program: a script that isn't one, for Windows. It is asked one thing at a time, since a batch file that reads a line
/// takes every line that waits already.
#[cfg(windows)]
#[test]
fn a_tool_may_be_a_batch_file() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        "@echo off",
        "set /p a=",
        r#"echo {"jsonrpc":"2.0","id":1,"result":{}}"#,
        "set /p b=",
        r#"echo {"jsonrpc":"2.0","id":2,"result":{}}"#,
        "set /p c=",
    ];
    std::fs::write(dir.path().join("some-tool.cmd"), script.join("\r\n")).unwrap();
    let launch = Launch::Program {
        command: "some-tool".into(),
        args: vec![],
        keys: BTreeMap::new(),
        path: Some(dir.path().to_string_lossy().into_owned()),
        folder: None,
        vars: BTreeMap::new(),
        secrets: Vec::new(),
    };
    let env = std::env::vars().collect();
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", launch, &env, hooks);
    for id in [1, 2] {
        server.say(call(id));
        assert_eq!(heads.line()["id"], id);
    }
}

// A web address.

pub(crate) struct Asked {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: String,
}

fn asked(stream: &TcpStream) -> Option<Asked> {
    let mut lines = BufReader::new(stream);
    let mut line = String::new();
    lines.read_line(&mut line).ok().filter(|read| *read > 0)?;
    let mut first = line.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        lines.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(':') else {
            break;
        };
        headers.insert(name.to_lowercase(), value.trim().to_owned());
    }
    let length = headers
        .get("content-length")
        .and_then(|length| length.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    lines.read_exact(&mut body).ok()?;
    Some(Asked {
        method,
        path,
        headers,
        body: String::from_utf8(body).unwrap(),
    })
}

/// A site on this computer: `answers` says what to write back (with the headers), or nothing to hang up.
pub(crate) fn site(answers: impl Fn(Asked, &mut TcpStream) + Send + Sync + 'static) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let there = url(&format!("http://{}/mcp", listener.local_addr().unwrap()));
    let answers = Arc::new(answers);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, answers) = (stream.unwrap(), answers.clone());
            std::thread::spawn(move || {
                if let Some(asked) = asked(&stream) {
                    answers(asked, &mut stream);
                }
            });
        }
    });
    there
}

pub(crate) fn write(stream: &mut TcpStream, status: &str, headers: &str, body: &str) {
    let length = body.len();
    let text = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    );
    let _ = stream.write_all(text.as_bytes());
}

pub(crate) const JSON: &str = "Content-Type: application/json\r\n";

/// The answer an MCP server gives to `asked`, when nothing is wrong with it.
fn works(asked: &Asked, stream: &mut TcpStream) {
    let said: serde_json::Value = serde_json::from_str(&asked.body).unwrap_or_default();
    let id = &said["id"];
    match said["method"].as_str() {
        Some("initialize") => write(
            stream,
            "200 OK",
            &format!("{JSON}Mcp-Session-Id: s1\r\n"),
            &format!(
                "{{\"jsonrpc\":\"2.0\",\r\n\"id\":{id},\"result\":{{\"protocolVersion\":\"2025-06-18\"}}}}"
            ),
        ),
        Some("tools/list") => write(
            stream,
            "200 OK",
            JSON,
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[{{"name":"one"}}]}}}}"#),
        ),
        Some(_) if !id.is_null() => write(
            stream,
            "200 OK",
            JSON,
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"went":true}}}}"#),
        ),
        _ => write(stream, "202 Accepted", "", ""),
    }
}

fn web(there: &Url, headers: &[(&str, &str)]) -> Launch {
    let headers = headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
    Launch::Web {
        url: there.clone(),
        headers: headers.collect(),
        secrets: Vec::new(),
    }
}

fn tried(launch: Launch) -> Checked {
    check(
        "Tool",
        launch,
        &HashMap::new(),
        None,
        LONG,
        &Stop::default(),
    )
}

#[test]
fn the_session_the_version_and_the_key_go_with_every_request() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sees = seen.clone();
    let there = site(move |asked, stream| {
        let header = |name: &str| asked.headers.get(name).cloned().unwrap_or_default();
        let said = (
            asked.method.clone(),
            header("x-key"),
            header("mcp-session-id"),
            header("mcp-protocol-version"),
        );
        sees.lock().unwrap().push(said);
        works(&asked, stream);
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open(
        "Tool",
        web(&there, &[("X-Key", "secret-token")]),
        &HashMap::new(),
        hooks,
    );
    server.say(HELLO);
    assert_eq!(
        heads.line()["result"]["protocolVersion"],
        "2025-06-18",
        "on one line, though it came on two"
    );
    server.say(READY);
    server.say(call(5));
    assert_eq!(heads.line()["result"]["went"], true);
    server.end();
    let said = |method: &str, session: &str, version: &str| {
        (
            method.to_owned(),
            "secret-token".to_owned(),
            session.to_owned(),
            version.to_owned(),
        )
    };
    let all = [
        said("POST", "", ""),
        said("POST", "s1", "2025-06-18"),
        said("POST", "s1", "2025-06-18"),
        said("DELETE", "s1", "2025-06-18"),
    ];
    assert_eq!(*seen.lock().unwrap(), all);
    assert!(heads.told().is_empty());
}

#[test]
fn a_stream_is_passed_on_until_its_answer() {
    let there = site(|asked, stream| {
        if !asked.body.contains("tools/call") {
            return works(&asked, stream);
        }
        let said = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n: hi\n\ndata: {\"method\":\"notifications/progress\"}\n\ndata: {\"id\":4,\ndata: \"result\":{}}\n\n";
        let _ = stream.write_all(said.as_bytes());
        // It never ends its answer.
        std::thread::sleep(LONG);
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(4));
    assert_eq!(heads.line()["method"], "notifications/progress");
    assert_eq!(heads.line()["id"], 4);
    server.say(&br#"{"jsonrpc":"2.0","id":"x","method":"ping"}"#[..]);
    assert_eq!(heads.line()["id"], "x");
}

#[test]
fn requests_run_side_by_side() {
    let both = Arc::new(Barrier::new(2));
    let there = site(move |asked, stream| {
        if asked.body.contains("tools/call") {
            both.wait();
        }
        works(&asked, stream);
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    server.say(call(2));
    let mut ids = [heads.line()["id"].as_i64(), heads.line()["id"].as_i64()];
    ids.sort_unstable();
    assert_eq!(ids, [Some(1), Some(2)]);
}

#[test]
fn a_forgotten_session_is_opened_again_once() {
    let hellos = Arc::new(Mutex::new(0));
    let (counts, forgets) = (hellos.clone(), Arc::new(AtomicBool::new(true)));
    let there = site(move |asked, stream| {
        if asked.body.contains("initialize\"") {
            *counts.lock().unwrap() += 1;
        } else if asked.body.contains("tools/call")
            && (forgets.swap(false, Ordering::SeqCst) || asked.body.contains("\"id\":9"))
        {
            return write(stream, "404 Not Found", "", "");
        }
        works(&asked, stream);
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    assert_eq!(heads.line()["result"]["went"], true);
    assert_eq!(*hellos.lock().unwrap(), 2, "and the agent didn’t see it");
    server.say(call(9));
    let error = heads.line();
    let error = error["error"]["message"].as_str().unwrap();
    assert!(
        error.starts_with("There is no MCP server at this address"),
        "{error}"
    );
}

#[test]
fn a_redirect_is_followed_at_the_same_site_only() {
    let other_heard = Arc::new(AtomicBool::new(false));
    let hears = other_heard.clone();
    let other = site(move |_, _| hears.store(true, Ordering::SeqCst));
    let there = site(move |asked, stream| match asked.path.as_str() {
        "/mcp" => write(stream, "307 Temporary Redirect", "Location: /real\r\n", ""),
        "/round" => write(stream, "302 Found", "Location: /round\r\n", ""),
        "/away" => write(
            stream,
            "307 Temporary Redirect",
            &format!("Location: {other}\r\n"),
            "",
        ),
        _ => works(&asked, stream),
    });
    let key = [("X-Key", "secret-token")];
    assert_eq!(tried(web(&there, &key)).tools, ["one"]);
    let away = tried(web(&there.join("/away").unwrap(), &key))
        .problem
        .unwrap();
    // (Another port is another site, though it is called the same.)
    assert!(
        away.contains("sends this address on to another one of its own"),
        "{away}"
    );
    assert!(!other_heard.load(Ordering::SeqCst));
    let round = tried(web(&there.join("/round").unwrap(), &key))
        .problem
        .unwrap();
    assert!(round.contains("sends this address on"), "{round}");
}

#[test]
fn an_address_that_has_no_server_says_so() {
    for (status, body, expected) in [
        ("401 Unauthorized", "", "127.0.0.1 refused the key (401)."),
        (
            "500 Oops",
            "<html>",
            "127.0.0.1 has a problem of its own (500).",
        ),
        (
            "404 Not Found",
            "",
            "There is no MCP server at this address (127.0.0.1 answered 404).",
        ),
        (
            "429 Slow",
            "",
            "127.0.0.1 says there were too many requests. Try again in a little while.",
        ),
        (
            "200 OK",
            "<html>",
            "127.0.0.1 didn’t answer the way an MCP server does.",
        ),
        (
            "400 Bad",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"secret-token is old"}}"#,
            "••• is old",
        ),
        (
            "200 OK",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":""}}"#,
            "127.0.0.1 answered with an error.",
        ),
    ] {
        let there = site(move |_, stream| write(stream, status, "", body));
        let found = tried(web(&there, &[("Authorization", "Bearer secret-token")]));
        assert_eq!(found, Checked::problem(expected));
    }
    let found = tried(web(&url("http://127.0.0.1:1/"), &[]));
    assert_eq!(found, Checked::problem("127.0.0.1 can’t be reached."));
    let found = tried(web(
        &site(|_, stream| write(stream, "200 OK", "", "")),
        &[("X-Key", "a\nb")],
    ));
    assert_eq!(
        found,
        Checked::problem("A key has a character in it that can’t be sent. Paste it again.")
    );
}

const WANTS: &str = "WWW-Authenticate: Bearer resource_metadata=\"https://a.example/x\"\r\n";

#[test]
fn an_address_that_wants_a_sign_in_says_so() {
    let there = site(|_, stream| write(stream, "401 Unauthorized", WANTS, ""));
    let wanted = Some(Wanted {
        metadata: Some("https://a.example/x".into()),
        ..Wanted::default()
    });
    let found = tried(web(&there, &[]));
    assert_eq!(
        (found.problem.as_deref(), found.sign_in),
        (Some("127.0.0.1 wants you to sign in."), wanted.clone())
    );
    // Another key of its own is typed: then it is that one.
    assert_eq!(
        tried(web(&there, &[("Authorization", "Bearer secret-token")])).sign_in,
        None
    );

    // One that opens, and wants it for its calls.
    let there = site(|asked, stream| {
        if asked.body.contains("tools/") {
            write(stream, "401 Unauthorized", WANTS, "")
        } else {
            works(&asked, stream)
        }
    });
    assert_eq!(tried(web(&there, &[])).sign_in, wanted.clone());
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    for id in [1, 2] {
        server.say(call(id));
        assert_eq!(
            heads.line()["error"]["message"],
            "127.0.0.1 wants you to sign in."
        );
    }
    let told = heads.told();
    assert_eq!(told.len(), 1, "once");
    assert!(told[0].is_open && told[0].sign_in == wanted);
}

#[test]
fn a_sign_in_that_ran_out_is_renewed_once_for_all() {
    let both = Barrier::new(2);
    let there = site(move |asked, stream| {
        let is_old = asked.headers.get("authorization").map(String::as_str) != Some("Bearer new");
        if is_old && asked.body.contains("tools/call") {
            // (Both are refused before either comes again.)
            both.wait();
            return write(stream, "401 Unauthorized", "", "");
        }
        works(&asked, stream);
    });
    let asked = Arc::new(Mutex::new(0));
    let asks = asked.clone();
    let (hooks, heads) = hooks(signed_in(move |_| {
        *asks.lock().unwrap() += 1;
        bearer("new")
    }));
    let server = Server::open(
        "Tool",
        web(&there, &[("Authorization", "Bearer old")]),
        &HashMap::new(),
        hooks,
    );
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    server.say(call(2));
    for _ in 0..2 {
        assert_eq!(heads.line()["result"]["went"], true);
    }
    assert_eq!(*asked.lock().unwrap(), 1);
}

#[test]
fn a_sign_in_that_cant_be_renewed_says_why() {
    for (renewal, expected, wants) in [
        (Renewal::Over, "127.0.0.1 wants you to sign in again.", true),
        (
            Renewal::Later("Try again later.".into()),
            "Try again later.",
            false,
        ),
    ] {
        let there = site(|_, stream| write(stream, "401 Unauthorized", "", ""));
        let launch = web(&there, &[("Authorization", "Bearer old")]);
        let renew = signed_in(move |_| renewal.clone());
        let found = check(
            "Tool",
            launch,
            &HashMap::new(),
            renew,
            LONG,
            &Stop::default(),
        );
        assert_eq!(
            (found.problem.as_deref(), found.sign_in.is_some()),
            (Some(expected), wants)
        );
    }
}

#[test]
fn what_cant_be_read_is_answered_and_nothing_more() {
    let (hooks, heads) = hooks(None);
    let server = Server::without("Tool", "It is off.", hooks);
    server.say(&b"not json"[..]);
    assert_eq!(heads.line()["error"]["code"], -32700);
    server.say(READY);
    server.say(&br#"{"id":1,"result":{}}"#[..]);
    server.say(&br#"{"id":2,"method":"ping"}"#[..]);
    assert_eq!(heads.line()["id"], 2);
}

#[test]
fn what_looks_like_a_key_is_one() {
    let program = |args: &[&str]| Launch::Program {
        command: "x".into(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        keys: BTreeMap::new(),
        path: None,
        folder: None,
        vars: BTreeMap::new(),
        secrets: Vec::new(),
    };
    for (args, secret) in [
        (&["--api-key", "hunter22"][..], "hunter22"),
        (&["--token=hunter22"], "hunter22"),
        (&["API_KEY=hunter22"], "hunter22"),
        (&["--header", "Authorization: Bearer hunter22"], "hunter22"),
        (&["https://me:hunter22@example.com/"], "hunter22"),
        (&["--url=https://example.com/?k=hunter22"], "hunter22"),
        (&["-e", "DB_URL=postgres://me:hunter22@db/x"], "hunter22"),
        (
            &["https://hunter22hunter22@example.com/"],
            "hunter22hunter22",
        ),
        (&["ID=a1b2c3d4e5f6a7b8c9d0"], "a1b2c3d4e5f6a7b8c9d0"),
        (&["sk0live1abcdefghij2klmnop"], "sk0live1abcdefghij2klmnop"),
        (
            &[
                "mcp-remote",
                "https://example.com/s/a1b2c3d4e5f6a7b8c9d0/mcp",
            ],
            "a1b2c3d4e5f6a7b8c9d0",
        ),
    ] {
        let said = words::sentence(&format!("no {secret} here"), &program(args).secrets());
        assert_eq!(said, "no ••• here", "{args:?}");
    }
    let plain = [
        "-y",
        "@modelcontextprotocol/server-filesystem@2026.10.12",
        "--path",
        "/home/me/a-folder-with-a-long-name",
        "--keep",
        "documents",
    ];
    assert_eq!(program(&plain).secrets(), Vec::<String>::new());
    let there = url("https://example.com/mcp?key=hunter22");
    assert_eq!(web(&there, &[]).secrets()[0], "hunter22");
}

#[test]
fn a_call_too_many_is_refused_and_holds_nothing_up() {
    let (lets_go, waits) = channel::<()>();
    let waits = Mutex::new(waits);
    let there = site(move |asked, stream| {
        if asked.body.contains("tools/call") {
            // (All of them, once the sender is gone.)
            let _ = waits.lock().unwrap().recv();
        }
        if asked.body.contains("notifications/cancelled") {
            return write(stream, "200 OK", JSON, r#"{"method":"heard/it"}"#);
        }
        works(&asked, stream);
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    for id in 1..=33 {
        server.say(call(id));
    }
    let refused = heads.line();
    assert_eq!(refused["id"], 33);
    let why = "Too many calls run at once. Try again.";
    assert_eq!(refused["error"]["message"], why);
    server.say(&br#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#[..]);
    assert_eq!(heads.line()["method"], "heard/it");
    drop(lets_go);
    let mut ids: Vec<_> = (1..=32)
        .map(|_| heads.line()["id"].as_i64().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, (1..=32).collect::<Vec<_>>());
}

#[test]
fn one_that_is_ended_lets_go_of_whoever_waits() {
    let (says, begun) = channel();
    let says = Mutex::new(says);
    // Neither the server nor the wait for it ends by itself before the test gives up.
    let (held, never) = channel::<()>();
    let never = Mutex::new(never);
    let there = site(move |_, _| {
        says.lock().unwrap().send(()).unwrap();
        _ = never.lock().unwrap().recv();
    });
    let (hooks, heads) = hooks(None);
    let web = web::Web::patient(there, BTreeMap::new(), hooks, LONG * 10);
    let server = Server::Web(web);
    let ends = server.ender().unwrap();
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| server.say(HELLO));
        begun.recv().unwrap();
        ends();
        let (done, is_done) = channel();
        scope.spawn(move || {
            waits.join().unwrap();
            done.send(()).unwrap();
        });
        is_done.recv_timeout(LONG).unwrap();
    });
    assert_eq!(heads.hears.recv_timeout(LONG), Ok(Heard::Over));
    server.say(call(1));
    drop(server);
    drop(held);
    // Nothing came after it, and nobody is left who could say something.
    let after = heads.hears.recv_timeout(LONG);
    assert_eq!(after, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
}

#[test]
fn one_that_wants_more_allowed_says_so() {
    const MORE: &str =
        "WWW-Authenticate: Bearer error=\"insufficient_scope\", scope=\"mail.send\"\r\n";
    let there = site(|asked, stream| {
        if asked.body.contains("tools/call") {
            write(stream, "403 Forbidden", MORE, "")
        } else {
            works(&asked, stream)
        }
    });
    let (hooks, heads) = hooks(signed_in(|asks| {
        assert_eq!(asks, Ask::Newer, "it isn’t old");
        Renewal::Over
    }));
    let launch = web(&there, &[("Authorization", "Bearer it")]);
    let server = Server::open("Tool", launch, &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    let why = "127.0.0.1 needs you to sign in again and allow more.";
    assert_eq!(heads.line()["error"]["message"], why);
    let wanted = heads.told()[0].sign_in.clone().unwrap();
    assert_eq!(
        (wanted.scope.as_deref(), wanted.more),
        (Some("mail.send"), true)
    );
}

/// An open chat has it with its next call, without a new start.
#[test]
fn who_signs_in_later_needs_no_new_chat() {
    let there = site(|asked, stream| {
        let key = asked.headers.get("authorization").cloned();
        match key.as_deref() {
            _ if !asked.body.contains("tools/call") => works(&asked, stream),
            None => write(stream, "401 Unauthorized", WANTS, ""),
            Some("Bearer little") => {
                let more = "WWW-Authenticate: Bearer error=\"insufficient_scope\"\r\n";
                write(stream, "403 Forbidden", more, "");
            }
            Some(_) => works(&asked, stream),
        }
    });
    let (says, is_signed_in) = channel();
    let is_signed_in = Mutex::new(is_signed_in);
    let ask = move |asks| match is_signed_in.lock().unwrap().try_recv() {
        Ok((expected, key)) if expected == asks => bearer(key),
        _ => Renewal::Over,
    };
    let (hooks, heads) = hooks(Some(Renew {
        is_signed_in: false,
        ask: Box::new(ask),
    }));
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    let wants = "127.0.0.1 wants you to sign in.";
    assert_eq!(heads.line()["error"]["message"], wants);
    says.send((Ask::Renewed, "little")).unwrap();
    server.say(call(2));
    let more = "127.0.0.1 needs you to sign in again and allow more.";
    assert_eq!(heads.line()["error"]["message"], more);
    says.send((Ask::Newer, "enough")).unwrap();
    server.say(call(3));
    assert_eq!(heads.line()["result"]["went"], true);
}

#[test]
fn a_key_that_is_renewed_on_the_way_isnt_said_either() {
    let there = site(|asked, stream| {
        if asked.headers["authorization"] == "Bearer old-token" {
            return write(stream, "401 Unauthorized", "", "");
        }
        if !asked.body.contains("tools/list") {
            return works(&asked, stream);
        }
        let error =
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":1,"message":"no fresh-token here"}}"#;
        write(stream, "200 OK", JSON, error);
    });
    let launch = web(&there, &[("Authorization", "Bearer old-token")]);
    let renew = signed_in(|_| bearer("fresh-token"));
    let env = HashMap::new();
    let found = check("Tool", launch, &env, renew, LONG, &Stop::default());
    assert_eq!(found.problem.as_deref(), Some("no ••• here"));
}

#[test]
fn a_list_is_taken_apart_once() {
    let there = site(|asked, stream| {
        let said: serde_json::Value = serde_json::from_str(&asked.body).unwrap_or_default();
        let answer = match said["id"].as_i64() {
            Some(1) => r#"[{"method":"a/b"}, 7, {"id":1,"result":1}]"#.to_owned(),
            Some(2) => format!("{}{}", "[".repeat(500_000), "]".repeat(500_000)),
            Some(3) => format!("[{}{{\"id\":3,\"result\":1}}]", "7,".repeat(2_000)),
            _ => return works(&asked, stream),
        };
        write(stream, "200 OK", JSON, &answer);
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    assert_eq!(heads.line()["method"], "a/b");
    assert_eq!(heads.line()["result"], 1);
    for id in [2, 3] {
        server.say(call(id));
        let line = heads.line();
        assert!(line["id"] == id && line["error"].is_object(), "{line}");
    }
}

#[test]
fn an_answer_that_never_ends_is_let_go_of() {
    let (says, over) = channel();
    let says = Mutex::new(says);
    let there = site(move |asked, stream| {
        if !asked.body.contains("tools/call") {
            return works(&asked, stream);
        }
        let head = format!("HTTP/1.1 200 OK\r\n{JSON}Content-Length: 1000000\r\n\r\n");
        let mut goes_on = stream.write_all(head.as_bytes()).is_ok();
        says.lock().unwrap().send(false).unwrap();
        while goes_on {
            std::thread::sleep(Duration::from_millis(5));
            goes_on = stream.write_all(b" ").is_ok();
        }
        says.lock().unwrap().send(true).unwrap();
    });
    let (hooks, heads) = hooks(None);
    let server = Server::open("Tool", web(&there, &[]), &HashMap::new(), hooks);
    server.say(HELLO);
    heads.line();
    server.say(call(1));
    assert_eq!(over.recv_timeout(LONG), Ok(false));
    server.end();
    assert_eq!(over.recv_timeout(LONG), Ok(true), "it hangs up");
}
