// Changed for Aere Agents: new here.
//! A project's own MCP servers, from the person's hand to the agents that
//! use them. The servers are stand-ins on this computer.

use super::given::{ALL, Place};
use super::*;
use crate::OpenTool;
use aere_servers::Heard;
use loft_protocol::{
    ContextChange, ErrorCode, ProjectContext, ProjectTool, SecretString, ToolDraft, ToolFound,
    ToolKey,
};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;

/// Says what it was started with.
const SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}' ;;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"one"},{"name":"two"}]}}' ;;
    *'"seen"'*) printf '{"jsonrpc":"2.0","id":3,"result":{"key":"%s","ours":"%s"}}\n' "$DISCORD_TOKEN" "$AERE_AGENTS_SESSION_PASS$AERE_SECRET" ;;
  esac
done
"#;
const KEY: &str = "very-secret";
const NAMES: &str = "DISCORD_TOKEN";

async fn place() -> Place {
    place_among(Vec::new()).await
}

pub(super) async fn place_among(agents: Vec<Arc<dyn Harness>>) -> Place {
    let place = Place::among(ALL, agents, |dir, options| {
        options.mcp_bridge = Some(McpBridge {
            exe: "/Apps/aere-agentsd".into(),
            home: dir.join("aere"),
        });
        let ours = [
            (SESSION_PASS_ENV, "ours"),
            ("AERE_SECRET", "ours"),
            ("PATH", "/usr/bin:/bin"),
        ];
        let ours = ours.map(|(name, value)| (name.to_owned(), value.to_owned()));
        options.env = Arc::new(ours.into());
    });
    let place = place.await;
    loft_config::write_program(&place.dir.path().join("server"), SERVER).unwrap();
    place
}

fn draft(name: &str, target: &str) -> ToolDraft {
    ToolDraft {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.into(),
        target: target.into(),
        keys: vec![],
    }
}

impl Place {
    pub(super) fn server(&self) -> String {
        self.dir
            .path()
            .join("server")
            .to_string_lossy()
            .into_owned()
    }

    async fn saves(&self, draft: &ToolDraft) -> ProjectTool {
        let there = self.gives(ContextChange::SaveTool {
            draft: draft.clone(),
        });
        tool_in(&there.await, &draft.id)
    }

    /// One that works, with a key.
    async fn has_discord(&self) -> ProjectTool {
        let keys = vec![ToolKey {
            name: NAMES.into(),
            value: Some(SecretString::new(KEY)),
        }];
        let draft = draft("Discord", &self.server());
        self.saves(&ToolDraft { keys, ..draft }).await
    }

    pub(super) async fn asks(&self, request: Request) -> crate::CoreResult<ToolFound> {
        match self.core.handle(request).await? {
            Response::ToolFound { found } => Ok(found),
            other => panic!("{other:?}"),
        }
    }

    async fn checks(&self, draft: &ToolDraft) -> crate::CoreResult<ToolFound> {
        let (project_id, draft) = (self.project.clone(), draft.clone());
        self.asks(Request::CheckToolDraft { project_id, draft })
            .await
    }

    pub(super) async fn context(&self) -> ProjectContext {
        let project_id = self.project.clone();
        match self
            .core
            .handle(Request::ProjectContext { project_id })
            .await
        {
            Ok(Response::ProjectContext { context }) => context,
            other => panic!("{other:?}"),
        }
    }

    /// The tool as the agent of `thread` has it.
    pub(super) async fn opens(&self, thread: &ThreadId, id: &str) -> Open {
        let (core, thread, id) = (self.core.clone(), thread.clone(), id.to_owned());
        let (says, hears) = mpsc::channel();
        let heed = Box::new(move |what| says.send(what).is_ok());
        let open = move || core.open_tool(&thread, &id, heed);
        let server = tokio::task::spawn_blocking(open).await.unwrap();
        Open(server, hears)
    }
}

pub(super) struct Open(OpenTool, mpsc::Receiver<Heard>);

impl Open {
    pub(super) fn asks(&self, method: &str, id: u32) -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} });
        self.0.say(line.to_string());
        match self.1.recv_timeout(HUNG).unwrap() {
            Heard::Line(line) => serde_json::from_slice(&line).unwrap(),
            Heard::Over => panic!("it is over"),
        }
    }

    pub(super) fn ends(&self) {
        assert_eq!(self.1.recv_timeout(HUNG), Ok(Heard::Over));
    }
}

pub(super) fn tool_in(context: &ProjectContext, id: &str) -> ProjectTool {
    let tool = context.tools.iter().find(|tool| tool.id == id);
    tool.unwrap().clone()
}

pub(super) async fn until(is_so: impl AsyncFn() -> bool) {
    let waits = async {
        while !is_so().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(HUNG, waits).await.unwrap();
}

#[tokio::test]
async fn an_agent_is_given_our_program_for_each_tool_that_is_on_and_no_key() {
    let mut place = place().await;
    let discord = place.has_discord().await;
    assert_eq!(discord.key_names, [NAMES]);
    let off = place.saves(&draft("Notes", &place.server())).await;
    let (id, is_on) = (off.id.clone(), false);
    place.gives(ContextChange::TurnTool { id, is_on }).await;

    let thread = place.thread().await;
    let (cfg, _ends) = place.starts(&thread).await;
    let servers = &cfg.mcp_servers;
    assert_eq!(servers.len(), 2, "ours and one: {servers:?}");
    let given = &servers[1];
    assert!(given.name.starts_with("discord_"), "{}", given.name);
    let home = place.dir.path().join("aere");
    let args = ["tool", &discord.id, "--home", home.to_str().unwrap()];
    assert_eq!(
        (&*given.command, &*given.args),
        ("/Apps/aere-agentsd", &args.map(str::to_owned)[..])
    );
    assert_eq!(given.env, [SESSION_PASS_ENV]);
    assert!(!cfg.env.values().any(|value| value.contains(KEY)));
    // It asks as any other tool does.
    assert_eq!(cfg.allowed_tools, ["mcp__agentloft"]);
}

#[tokio::test]
async fn the_engine_starts_the_program_with_its_key_and_without_ours() {
    let place = place().await;
    let tool = place.has_discord().await;
    let thread = place.thread().await;
    let open = place.opens(&thread, &tool.id).await;
    let seen = open.asks("seen", 3);
    assert_eq!(seen["result"], json!({ "key": KEY, "ours": "" }));
}

#[tokio::test]
async fn an_agent_has_only_its_own_project_s_tools_that_are_on() {
    let place = place().await;
    let tool = place.has_discord().await;
    let (id, is_on) = (tool.id.clone(), false);
    let thread = place.thread().await;
    place.gives(ContextChange::TurnTool { id, is_on }).await;
    let other = new_chat(&place.core).await;
    for (thread, why) in [(&thread, "turned off"), (&other, "isn’t in the project")] {
        let open = place.opens(thread, &tool.id).await;
        let hello = open.asks("initialize", 1);
        assert!(hello.to_string().contains(why), "{hello}");
        let none = open.asks("tools/list", 2);
        assert_eq!(none["result"]["tools"], json!([]));
    }
}

async fn new_chat(core: &Arc<Core>) -> ThreadId {
    let harness = HarnessId(HarnessId::FAKE.into());
    match core
        .handle(Request::CreateChat {
            harness,
            folder: None,
            own_copy: false,
        })
        .await
        .unwrap()
    {
        Response::Thread { thread } => thread.id,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_tool_that_cant_start_stops_no_chat_and_is_told_once() {
    let place = place().await;
    let missing = place
        .dir
        .path()
        .join("later")
        .to_string_lossy()
        .into_owned();
    let tool = place.saves(&draft("Later", &missing)).await;
    let thread = place.thread().await;
    // (An agent that opens a tool has a chat that runs.)
    let _chat = place.core.thread_handle(&thread).unwrap();
    for _ in 0..2 {
        let open = place.opens(&thread, &tool.id).await;
        assert_eq!(open.asks("tools/list", 2)["result"]["tools"], json!([]));
    }
    let why = "There is no program called later on this computer.";
    until(async || !place.told(&thread).is_empty()).await;
    let told = format!("Later couldn’t start: {why} This chat goes on without it.");
    assert_eq!(place.told(&thread), [told]);
    let noted = tool_in(&place.context().await, &tool.id);
    assert_eq!(noted.problem.as_deref(), Some(why));

    // Once it does, that is over.
    loft_config::write_program(&place.dir.path().join("later"), SERVER).unwrap();
    let open = place.opens(&thread, &tool.id).await;
    assert_eq!(open.asks("initialize", 1)["id"], 1);
    until(async || {
        let now = tool_in(&place.context().await, &tool.id);
        now.problem.is_none()
    })
    .await;
    assert_eq!(place.told(&thread).len(), 1);
}

#[tokio::test]
async fn a_tool_that_goes_ends_for_the_agents_that_have_it() {
    let place = place().await;
    let tool = place.has_discord().await;
    let thread = place.thread().await;
    let id = || tool.id.clone();
    let changes = [
        ContextChange::TurnTool {
            id: id(),
            is_on: false,
        },
        ContextChange::RemoveTool { id: id() },
    ];
    for change in changes {
        let is_on = true;
        let on = ContextChange::TurnTool { id: id(), is_on };
        place.gives(on).await;
        let open = place.opens(&thread, &tool.id).await;
        open.asks("initialize", 1);
        place.gives(change).await;
        open.ends();
        assert!(crate::lock(&place.core.servers.open).is_empty());
    }
}

#[tokio::test]
async fn a_draft_is_tried_before_it_is_saved_and_saved_with_what_was_found() {
    let place = place().await;
    let good = draft("Good", &place.server());
    let found = place.checks(&good).await.unwrap();
    assert_eq!(found.tools, ["one", "two"]);
    assert_eq!((found.problem, found.wants_sign_in), (None, false));
    assert!(place.context().await.tools.is_empty(), "not saved yet");
    assert_eq!(place.saves(&good).await.tool_count, Some(2));
    // Another draft than the one that was tried.
    place.checks(&good).await.unwrap();
    let named = ToolDraft {
        name: "Better".into(),
        ..good.clone()
    };
    let named = place.saves(&named).await;
    assert_eq!(named.tool_count, Some(2), "it is called something else");
    place.checks(&good).await.unwrap();
    let changed = draft("Changed", &place.server());
    assert_eq!(place.saves(&changed).await.tool_count, None);

    let nameless = place.checks(&draft(" ", "x")).await.unwrap_err();
    assert_eq!(nameless.code, ErrorCode::Conflict);
    assert_eq!(nameless.message, "Give it a name.");
    // Saved, it is tried again in its place.
    let (project_id, tool_id) = (place.project.clone(), changed.id.clone());
    let again = Request::CheckProjectTool {
        project_id,
        tool_id,
    };
    place.asks(again).await.unwrap();
    let now = tool_in(&place.context().await, &changed.id);
    assert_eq!(now.tool_count, Some(2));
}

#[tokio::test]
async fn a_check_ends_when_the_person_stops_it() {
    let place = place().await;
    let silent = place.dir.path().join("silent");
    let runs = place.dir.path().join("runs");
    let script = format!("#!/bin/sh\n: > '{}'\ncat > /dev/null\n", runs.display());
    loft_config::write_program(&silent, &script).unwrap();
    let silent = draft("Silent", &silent.to_string_lossy());
    let stop = async {
        until(async || !crate::lock(&place.core.servers.checks).is_empty()).await;
        let (project_id, tool_id) = (place.project.clone(), silent.id.clone());
        let stop = Request::StopToolCheck {
            project_id,
            tool_id,
        };
        place.core.handle(stop).await.unwrap();
    };
    let (checked, ()) = tokio::join!(place.checks(&silent), stop);
    assert_eq!(checked.unwrap_err().code, ErrorCode::Stopped);
    assert!(crate::lock(&place.core.servers.checks).is_empty());

    // So does one of a tool that goes meanwhile.
    place.saves(&silent).await;
    let id = || silent.id.clone();
    let is_on = false;
    for change in [
        ContextChange::TurnTool { id: id(), is_on },
        ContextChange::RemoveTool { id: id() },
    ] {
        let again = Request::CheckProjectTool {
            project_id: place.project.clone(),
            tool_id: id(),
        };
        let _ = std::fs::remove_file(&runs);
        let goes = async {
            until(async || runs.exists()).await;
            place.gives(change).await;
        };
        let (checked, ()) = tokio::join!(place.asks(again), goes);
        assert_eq!(checked.unwrap_err().code, ErrorCode::Stopped);
    }
}

#[tokio::test]
async fn a_tool_comes_back_with_its_keys() {
    let place = place().await;
    let tool = place.has_discord().await;
    let id = || tool.id.clone();
    let there = place.gives(ContextChange::RemoveTool { id: id() }).await;
    assert!(there.tools.is_empty());
    place.gives(ContextChange::RestoreTool { id: id() }).await;
    let open = place.opens(&place.thread().await, &tool.id).await;
    assert_eq!(open.asks("seen", 3)["result"]["key"], KEY);
}

// -- the person's sign-in ----------------------------------------------------

pub(super) type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

/// A tool on the web that lets in who signed in, and its service: the path,
/// the `Authorization` and the body of all it was sent.
pub(super) fn site() -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (there, seen) = (format!("{origin}/mcp"), Seen::default());
    let sees = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (origin, sees) = (origin.clone(), sees.clone());
            std::thread::spawn(move || answer(stream.unwrap(), &origin, &sees));
        }
    });
    (there, seen)
}

fn answer(mut stream: TcpStream, origin: &str, seen: &Seen) -> Option<()> {
    let mut lines = BufReader::new(stream.try_clone().ok()?);
    let mut first = String::new();
    lines.read_line(&mut first).ok().filter(|read| *read > 0)?;
    let path = first.split(' ').nth(1)?.to_owned();
    let (mut length, mut key) = (0, String::new());
    loop {
        let mut line = String::new();
        lines.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(": ") else {
            break;
        };
        match name.to_lowercase().as_str() {
            "content-length" => length = value.parse().ok()?,
            "authorization" => key = value.to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    lines.read_exact(&mut body).ok()?;
    let body = String::from_utf8(body).ok()?;
    let said: Value = serde_json::from_str(&body).unwrap_or_default();
    let id = &said["id"];
    let mut status = "200 OK";
    let answer = match path.as_str() {
        "/.well-known/oauth-authorization-server" => json!({
            "issuer": origin, "authorization_endpoint": format!("{origin}/in"),
            "token_endpoint": format!("{origin}/token"), "registration_endpoint": format!("{origin}/register"),
            "revocation_endpoint": format!("{origin}/revoke"), "code_challenge_methods_supported": ["S256"],
        }),
        "/register" => json!({ "client_id": "us" }),
        "/token" if body.contains("refresh_token=first") => {
            json!({ "access_token": "second", "refresh_token": "last" })
        }
        "/token" => json!({ "access_token": "one", "refresh_token": "first" }),
        "/mcp" if key != "Bearer one" && key != "Bearer second" => {
            status = "401 Unauthorized";
            json!({})
        }
        "/mcp" if said["method"] == "initialize" => {
            json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2025-06-18" } })
        }
        "/mcp" if id.is_null() => json!({}),
        // The first sign-in doesn't last.
        "/mcp" if said["method"] == "seen" && key == "Bearer one" => {
            status = "401 Unauthorized";
            json!({})
        }
        "/mcp" => json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [{ "name": "one" }] } }),
        "/revoke" => json!({}),
        _ => {
            status = "404 Not Found";
            json!({})
        }
    };
    seen.lock().unwrap().push((path, key, body));
    let answer = answer.to_string();
    let length = answer.len();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{answer}"
    )
    .ok()
}

impl Place {
    /// The service's page, as the person gets it.
    async fn page_of(&self, tool: &str) -> crate::CoreResult<url::Url> {
        let (project_id, tool_id) = (self.project.clone(), tool.to_owned());
        let start = Request::StartToolSignIn {
            project_id,
            tool_id,
        };
        match self.core.handle(start).await? {
            Response::ToolSignInPage { url } => Ok(url::Url::parse(&url).unwrap()),
            other => panic!("{other:?}"),
        }
    }

    async fn finishes(&self, tool: &str) -> crate::CoreResult<ToolFound> {
        let (project_id, tool_id) = (self.project.clone(), tool.to_owned());
        self.asks(Request::FinishToolSignIn {
            project_id,
            tool_id,
        })
        .await
    }

    async fn signs_in(&self, tool: &str) -> ToolFound {
        let page = self.page_of(tool).await.unwrap();
        let sign_in = tool_in(&self.context().await, tool).sign_in;
        assert!(sign_in.is_waiting && sign_in.at.as_deref() == Some("127.0.0.1"));
        // The person says yes there.
        let asks: HashMap<_, _> = page.query_pairs().into_owned().collect();
        let mut back = url::Url::parse(&asks["redirect_uri"]).unwrap();
        (back.query_pairs_mut()).extend_pairs([("code", "c"), ("state", &asks["state"])]);
        let mut there = TcpStream::connect(back.socket_addrs(|| None).unwrap()[0]).unwrap();
        let (path, query) = (back.path(), back.query().unwrap());
        write!(there, "GET {path}?{query} HTTP/1.1\r\n\r\n").unwrap();
        self.finishes(tool).await.unwrap()
    }
}

#[tokio::test]
async fn a_person_signs_in_to_a_tool_and_its_agents_have_it() {
    let place = place().await;
    let (there, seen) = site();
    let web = draft("Web", &there);
    let found = place.checks(&web).await.unwrap();
    assert!(found.wants_sign_in && found.tools.is_empty(), "{found:?}");
    let tool = place.saves(&web).await;
    assert!(tool.sign_in.is_wanted && !tool.sign_in.is_done);

    let found = place.signs_in(&tool.id).await;
    assert_eq!(
        (&*found.tools, found.problem),
        (&["one".to_owned()][..], None)
    );
    let now = tool_in(&place.context().await, &tool.id);
    assert!(now.sign_in.is_done && !now.sign_in.is_wanted && !now.sign_in.is_waiting);
    assert_eq!((now.tool_count, now.problem), (Some(1), None));

    // A call that it is refused for goes again with the next.
    let thread = place.thread().await;
    let open = place.opens(&thread, &tool.id).await;
    open.asks("initialize", 1);
    assert_eq!(open.asks("seen", 3)["id"], 3);
    let last = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!((&*last.0, &*last.1), ("/mcp", "Bearer second"));
    assert!(place.told(&thread).is_empty());

    // Nothing of it is where anybody but the engine looks.
    let context = serde_json::to_string(&place.context().await).unwrap();
    assert!(!context.contains("second") && !context.contains("last"));

    let id = tool.id.clone();
    let there = place.gives(ContextChange::SignOutOfTool { id }).await;
    assert!(!tool_in(&there, &tool.id).sign_in.is_done);
    until(async || {
        let seen = seen.lock().unwrap();
        let (path, _, body) = seen.last().unwrap();
        path == "/revoke" && body.contains("token=last")
    })
    .await;
}

#[tokio::test]
async fn a_sign_in_that_isnt_finished_changes_nothing() {
    let place = place().await;
    let (there, _) = site();
    let tool = place.saves(&draft("Web", &there)).await;
    place.page_of(&tool.id).await.unwrap();
    let (project_id, tool_id) = (place.project.clone(), tool.id.clone());
    let stop = Request::StopToolSignIn {
        project_id,
        tool_id,
    };
    let stop = async {
        place.core.handle(stop).await.unwrap();
    };
    let (finished, ()) = tokio::join!(place.finishes(&tool.id), stop);
    assert_eq!(finished.unwrap_err().code, ErrorCode::Stopped);
    let now = tool_in(&place.context().await, &tool.id);
    assert_eq!(now.sign_in, Default::default());

    // One that has no page says what to do instead.
    let nowhere = place.saves(&draft("Files", &place.server())).await;
    assert!(place.page_of(&nowhere.id).await.is_err());
    let now = tool_in(&place.context().await, &nowhere.id);
    assert!(!now.sign_in.is_waiting);
}

fn asked_for(seen: &Seen, path: &str) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let there = seen.iter().filter(|(asked, ..)| asked == path);
    there.map(|(_, _, body)| body.clone()).collect()
}

/// A service gives each key for the next sign-in out once.
#[tokio::test]
async fn two_chats_renew_a_sign_in_once() {
    let place = place().await;
    let (there, seen) = site();
    let tool = place.saves(&draft("Web", &there)).await;
    place.signs_in(&tool.id).await;
    let thread = place.thread().await;
    let first = place.opens(&thread, &tool.id).await;
    let second = place.opens(&thread, &tool.id).await;
    std::thread::scope(|scope| {
        for open in [first, second] {
            scope.spawn(move || {
                open.asks("initialize", 1);
                assert_eq!(open.asks("seen", 3)["id"], 3);
            });
        }
    });
    let renewals = asked_for(&seen, "/token");
    let renewals = renewals
        .iter()
        .filter(|body| body.contains("refresh_token"));
    assert_eq!(renewals.count(), 1);
}

#[tokio::test]
async fn a_service_is_told_when_its_tool_or_the_project_is_gone() {
    let place = place().await;
    let (there, seen) = site();
    let tool = place.saves(&draft("Web", &there)).await;
    place.signs_in(&tool.id).await;
    let id = || tool.id.clone();
    place.gives(ContextChange::RemoveTool { id: id() }).await;
    place.gives(ContextChange::RestoreTool { id: id() }).await;
    let open = place.opens(&place.thread().await, &tool.id).await;
    open.asks("initialize", 1);
    assert!(asked_for(&seen, "/revoke").is_empty(), "it was put back");
    let short = Duration::from_millis(1);
    place.core.servers.put_back.set(short).unwrap();
    place.gives(ContextChange::RemoveTool { id: id() }).await;
    until(async || asked_for(&seen, "/revoke").len() == 1).await;

    let again = place.saves(&draft("Again", &there)).await;
    place.signs_in(&again.id).await;
    let project_id = place.project.clone();
    let remove = Request::RemoveProject { project_id };
    place.core.handle(remove).await.unwrap();
    until(async || asked_for(&seen, "/revoke").len() == 2).await;
}

/// The person changed where it is while an agent had it: the new one's
/// sign-in stays, and doesn't go to the old one.
#[tokio::test]
async fn a_tool_that_moved_keeps_its_new_sign_in() {
    let place = place().await;
    let ((old, seen), (new, _)) = (site(), site());
    let web = draft("Web", &old);
    place.saves(&web).await;
    place.signs_in(&web.id).await;
    let open = place.opens(&place.thread().await, &web.id).await;
    open.asks("initialize", 1);
    let moved = ToolDraft {
        target: new,
        ..web.clone()
    };
    place.saves(&moved).await;
    place.signs_in(&web.id).await;
    let no = open.asks("seen", 3);
    assert!(no["error"].is_object(), "{no}");
    assert!(
        !asked_for(&seen, "/token")
            .iter()
            .any(|body| body.contains("refresh_token"))
    );
    let now = tool_in(&place.context().await, &web.id);
    assert!(now.sign_in.is_done);
}

#[tokio::test]
async fn an_agent_or_a_browser_without_terminals_adds_no_tool() {
    let place = place().await;
    let draft = draft("Mine", &format!("{} --key {KEY}", place.server()));
    let (project_id, tool_id) = (place.project.clone(), draft.id.clone());
    let change = ContextChange::SaveTool {
        draft: draft.clone(),
    };
    let mut requests = vec![
        Request::ChangeProjectContext {
            project_id: project_id.clone(),
            change,
        },
        Request::CheckToolDraft {
            project_id: project_id.clone(),
            draft: draft.clone(),
        },
        Request::CheckProjectTool {
            project_id: project_id.clone(),
            tool_id: tool_id.clone(),
        },
        Request::StartToolSignIn {
            project_id: project_id.clone(),
            tool_id: tool_id.clone(),
        },
        Request::FinishToolSignIn {
            project_id: project_id.clone(),
            tool_id: tool_id.clone(),
        },
    ];
    let policy = crate::RemotePolicy::default();
    for request in &requests {
        let no = place.core.handle_remote(request.clone(), &policy).await;
        assert_eq!(no.unwrap_err().code, ErrorCode::Forbidden, "{request:?}");
    }
    requests.push(Request::StopToolCheck {
        project_id: project_id.clone(),
        tool_id: tool_id.clone(),
    });
    requests.push(Request::StopToolSignIn {
        project_id: project_id.clone(),
        tool_id,
    });
    let thread = place.thread().await;
    let key = place.core.agent_keys.issue(&thread);
    let agent = place.core.agent_with_key(key.expose()).unwrap();
    for request in requests {
        let no = place.core.handle_agent(request.clone(), &agent).await;
        assert_eq!(no.unwrap_err().code, ErrorCode::Forbidden, "{request:?}");
    }
    assert!(place.context().await.tools.is_empty());

    // What it runs may have a key in it.
    place.saves(&draft).await;
    let web = self::draft("Web", &format!("https://example.com/mcp?key={KEY}"));
    place.saves(&web).await;
    let turn = ContextChange::TurnTool {
        id: draft.id.clone(),
        is_on: false,
    };
    for request in [
        Request::ProjectContext {
            project_id: project_id.clone(),
        },
        // It may do this, and is answered with how things are now.
        Request::ChangeProjectContext {
            project_id,
            change: turn,
        },
    ] {
        let shown = place.core.handle_remote(request, &policy).await.unwrap();
        let Response::ProjectContext { context } = shown else {
            panic!("{shown:?}")
        };
        let mut targets: Vec<_> = context.tools.iter().map(|tool| &*tool.target).collect();
        targets.sort_unstable();
        assert_eq!(targets, ["https://example.com", "server"]);
    }
}
