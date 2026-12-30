// Changed for Aere Agents.
//! End to end: real daemon on its real socket (a named pipe on Windows), driven through
//! `loft-client`, with the scripted fake harness (PLAN M0 criterion 10).

use loft_client::model::{ThreadModel, WorkspaceModel};
use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_harness::Harness;
use loft_protocol::*;
use loftd::{Daemon, DaemonOptions};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

async fn start(paths: &Paths) -> Daemon {
    let harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(loft_harness::fake::FakeHarness)];
    Daemon::start(DaemonOptions {
        paths: paths.clone(),
        harnesses,
        capture_login_env: false,
        check_agent_updates: false,
        mcp_bridge: None,
        web_bundle: None,
        door: None,
        device_backends: Some(Vec::new()),
    })
    .await
    .unwrap()
}

async fn connect(paths: &Paths) -> (Client, UnboundedReceiver<ClientEvent>) {
    Client::connect(paths, ClientKind::Test, "test")
        .await
        .unwrap()
}

/// A connection that has said, with the app's key, that it is the app.
async fn known(paths: &Paths) -> loft_client::local::ClientStream {
    let mut stream = loft_client::local::connect(&paths.socket_file())
        .await
        .unwrap();
    let key = loft_client::key::read(paths).unwrap();
    loft_client::key::send(&mut stream, &key).await.unwrap();
    stream
}

async fn next(rx: &mut UnboundedReceiver<ClientEvent>) -> ClientEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for daemon")
        .expect("connection closed")
}

#[tokio::test]
async fn full_turn_over_socket_with_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let project_dir = dir.path().join("repo");
    std::fs::create_dir_all(&project_dir).unwrap();

    let daemon = start(&paths).await;

    // A second daemon on the same home must refuse to start.
    let second = Daemon::start(DaemonOptions {
        paths: paths.clone(),
        harnesses: vec![],
        capture_login_env: false,
        check_agent_updates: false,
        mcp_bridge: None,
        web_bundle: None,
        door: None,
        device_backends: Some(Vec::new()),
    })
    .await;
    assert!(second.is_err(), "single-instance lock");

    let (client, mut rx) = connect(&paths).await;
    assert_eq!(client.request(Request::Ping).await.unwrap(), Response::Pong);

    // Workspace subscription sees the project and thread appear.
    let ws_sub = client.subscribe(Topic::Workspace);
    let mut workspace = WorkspaceModel::default();
    match next(&mut rx).await {
        ClientEvent::Snapshot { sub_id, snapshot } if sub_id == ws_sub => {
            workspace.apply_snapshot(snapshot)
        }
        other => panic!("{other:?}"),
    }
    let Response::Project { project } = client
        .request(Request::AddProject {
            path: project_dir.to_string_lossy().into_owned(),
            name: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let Response::Thread { thread } = client
        .request(Request::CreateThread {
            project_id: project.id.clone(),
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };

    let th_sub = client.subscribe(Topic::Thread(thread.id.clone()));
    let mut model: Option<ThreadModel> = None;
    client
        .request(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hello over the socket".into(),
            attachments: vec![],
        })
        .await
        .unwrap();

    let mut deltas = 0;
    loop {
        match next(&mut rx).await {
            ClientEvent::Snapshot { sub_id, snapshot } if sub_id == th_sub => {
                model = ThreadModel::from_snapshot(snapshot);
            }
            ClientEvent::Event { sub_id, event } if sub_id == ws_sub => {
                workspace.apply_event(&event);
            }
            ClientEvent::Event { sub_id, event } if sub_id == th_sub => {
                model.as_mut().unwrap().apply_event(&event);
            }
            ClientEvent::Delta { sub_id, delta } if sub_id == th_sub => {
                if model.as_mut().unwrap().apply_delta(&delta) {
                    deltas += 1;
                }
            }
            other => panic!("unexpected {other:?}"),
        }
        if let Some(m) = &model
            && m.last_turn().is_some_and(|t| t.status.is_terminal())
        {
            break;
        }
    }
    let m = model.unwrap();
    assert!(deltas > 0, "received streaming deltas");
    let reply = m
        .items
        .iter()
        .find_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(reply, "echo: hello over the socket");
    assert_eq!(workspace.projects.len(), 1);
    assert_eq!(workspace.threads.len(), 1);

    // Disconnect, reconnect: snapshot reflects everything.
    drop(client);
    drop(rx);
    let (client, mut rx) = connect(&paths).await;
    client.subscribe(Topic::Thread(thread.id.clone()));
    let ClientEvent::Snapshot { snapshot, .. } = next(&mut rx).await else {
        panic!()
    };
    let m2 = ThreadModel::from_snapshot(snapshot).unwrap();
    assert_eq!(m2.items.len(), m.items.len());
    assert_eq!(m2.turns[0].status, TurnStatus::Completed);

    // Shutdown request stops the daemon and removes the socket.
    client
        .request(Request::Shutdown {
            reason: ShutdownReason::User,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), daemon.wait_for_shutdown_request())
        .await
        .unwrap();
    daemon.shutdown().await;
    #[cfg(unix)]
    assert!(!paths.socket_file().exists());
    // The old daemon's connections go with its process; here, with the
    // client's end. (On Windows a pipe instance still open would keep a
    // new daemon from claiming the pipe.)
    drop(client);
    drop(rx);

    // A fresh daemon on the same home recovers the data.
    let daemon = start(&paths).await;
    let (client, mut rx) = connect(&paths).await;
    client.subscribe(Topic::Workspace);
    let ClientEvent::Snapshot { snapshot, .. } = next(&mut rx).await else {
        panic!()
    };
    let mut ws = WorkspaceModel::default();
    ws.apply_snapshot(snapshot);
    assert_eq!(ws.threads[0].title, "hello over the socket");
    daemon.shutdown().await;
}

#[tokio::test]
async fn incompatible_protocol_is_refused() {
    use futures::{SinkExt as _, StreamExt as _};
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let daemon = start(&paths).await;
    let stream = known(&paths).await;
    let mut framed =
        tokio_util::codec::Framed::new(stream, tokio_util::codec::LengthDelimitedCodec::new());
    let hello = ClientMsg::Hello(Hello {
        protocol_version: PROTOCOL_VERSION + 5,
        client_kind: ClientKind::Test,
        client_build: "future".into(),
        capabilities: vec![],
        process: None,
    });
    framed
        .send(bytes::Bytes::from(serde_json::to_vec(&hello).unwrap()))
        .await
        .unwrap();
    let frame = framed.next().await.unwrap().unwrap();
    let msg: ServerMsg = serde_json::from_slice(&frame).unwrap();
    assert!(matches!(msg, ServerMsg::Fatal(e) if e.code == ErrorCode::IncompatibleVersion));
    daemon.shutdown().await;
}

/// A newer app sending a request this daemon doesn't know gets a clear
/// error instead of a hang; an upgrade shutdown waits for running turns.
#[tokio::test]
async fn unknown_requests_are_answered_and_upgrade_waits_for_idle() {
    use futures::{SinkExt as _, StreamExt as _};
    use tokio_util::codec::{Framed, LengthDelimitedCodec};
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let project_dir = dir.path().join("repo");
    std::fs::create_dir_all(&project_dir).unwrap();
    let daemon = start(&paths).await;

    let stream = known(&paths).await;
    let mut framed = Framed::new(stream, LengthDelimitedCodec::new());
    let send = |v: serde_json::Value| bytes::Bytes::from(serde_json::to_vec(&v).unwrap());
    framed
        .send(send(serde_json::json!({
            "type": "hello", "protocol_version": PROTOCOL_VERSION,
            "client_kind": "test", "client_build": "future"
        })))
        .await
        .unwrap();
    let welcome: serde_json::Value =
        serde_json::from_slice(&framed.next().await.unwrap().unwrap()).unwrap();
    assert_eq!(welcome["type"], "welcome");
    assert!(welcome["daemon_exe_mtime_ms"].is_i64(), "{welcome}");
    framed
        .send(send(serde_json::json!({
            "type": "request", "id": 7, "body": {"op": "teleport", "to": "mars"}
        })))
        .await
        .unwrap();
    let reply: serde_json::Value = tokio::time::timeout(Duration::from_secs(5), framed.next())
        .await
        .expect("an answer, not a hang")
        .unwrap()
        .map(|f| serde_json::from_slice(&f).unwrap())
        .unwrap();
    assert_eq!(reply["id"], 7);
    assert_eq!(reply["result"]["Err"]["code"], "unsupported", "{reply}");

    // Busy daemon: an upgrade shutdown is refused until the turn ends.
    let (client, _rx) = connect(&paths).await;
    let Response::Project { project } = client
        .request(Request::AddProject {
            path: project_dir.to_string_lossy().into_owned(),
            name: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let Response::Thread { thread } = client
        .request(Request::CreateThread {
            project_id: project.id,
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    client
        .request(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "slow reply please".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let refused = client
        .request(Request::Shutdown {
            reason: ShutdownReason::Upgrade,
        })
        .await
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    daemon.shutdown().await;
}

/// A daemon that makes way for a newer one leaves the person their Undo.
#[tokio::test]
async fn an_upgrade_waits_for_an_open_undo() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let daemon = start(&paths).await;
    let (client, rx) = connect(&paths).await;
    let new = Request::CreateChat {
        harness: HarnessId(HarnessId::FAKE.into()),
        folder: None,
        own_copy: false,
    };
    let Response::Thread { thread } = client.request(new).await.unwrap() else {
        panic!()
    };
    let what = Doomed::Thread {
        thread_id: thread.id,
    };
    let delete = Request::Delete {
        what: what.clone(),
        told: Loses::default(),
        keep_copies: true,
    };
    let Response::Deletion { deletion } = client.request(delete).await.unwrap() else {
        panic!()
    };
    let (other, _rx) = connect(&paths).await;
    let upgrade = tokio::spawn(async move {
        let reason = ShutdownReason::Upgrade;
        other.request(Request::Shutdown { reason }).await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!upgrade.is_finished());
    let undo = Request::UndoDelete { id: deletion.id };
    client.request(undo).await.unwrap();
    let made_way = tokio::time::timeout(Duration::from_secs(5), upgrade).await;
    made_way.expect("no longer than that").unwrap().unwrap();
    daemon.shutdown().await;
    // (As above: an old connection keeps a new daemon from the pipe on Windows.)
    drop(client);
    drop(rx);

    let daemon = start(&paths).await;
    let (client, _rx) = connect(&paths).await;
    client
        .request(Request::LookAtDelete { what })
        .await
        .unwrap();
    daemon.shutdown().await;
}

/// A program that asks and never reads is hung up on in the end, the
/// person's own too. Takes the half minute it is given.
#[tokio::test]
async fn a_program_that_reads_nothing_is_hung_up_on() {
    use futures::SinkExt as _;
    use tokio_util::codec::{Framed, LengthDelimitedCodec};

    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path());
    let daemon = start(&paths).await;
    let mut deaf = Framed::new(known(&paths).await, LengthDelimitedCodec::new());
    let hello = serde_json::json!({
        "type": "hello", "protocol_version": PROTOCOL_VERSION,
        "client_kind": "test", "client_build": "deaf"
    });
    deaf.send(bytes::Bytes::from(hello.to_string()))
        .await
        .unwrap();
    let ping = serde_json::json!({ "type": "request", "id": 1, "body": { "op": "ping" } });
    let ping = bytes::Bytes::from(ping.to_string());
    // More answers than the socket itself takes in.
    for _ in 0..50_000 {
        deaf.feed(ping.clone()).await.unwrap();
    }
    let hung_up = async {
        while deaf.send(ping.clone()).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(120), hung_up)
        .await
        .expect("it is still connected");
    daemon.shutdown().await;
}

/// What the person has to be told waits for a window: this is what counts as
/// one.
#[tokio::test]
async fn a_window_is_there_until_its_connection_ends() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let daemon = start(&paths).await;
    let core = daemon.core.clone();
    let until = async |is: bool| {
        let comes = async {
            while core.has_window() != is {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let comes = tokio::time::timeout(Duration::from_secs(5), comes).await;
        comes.unwrap_or_else(|_| panic!("has_window isn't {is}"));
    };
    let (client, mut rx) = connect(&paths).await;
    assert!(!core.has_window());
    let sub = client.subscribe(Topic::Workspace);
    let _ = next(&mut rx).await;
    until(true).await;
    client.unsubscribe(sub);
    until(false).await;
    client.subscribe(Topic::Workspace);
    until(true).await;
    drop((client, rx));
    until(false).await;
}

/// The app without a window hears what goes on, but what the person has to read waits for one.
#[tokio::test]
async fn without_a_window_what_the_person_has_to_read_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    paths.ensure_dirs().unwrap();
    let kept = r#"{"unsaid": [["Codex keeps its copy.", true]]}"#;
    std::fs::write(paths.private_dir().join("deleting.json"), kept).unwrap();
    let daemon = start(&paths).await;
    let connects = async |has_window: bool| {
        let says: &[&str] = match has_window {
            true => &[],
            false => &[loft_protocol::NO_WINDOW],
        };
        let app = Client::connect_with(&paths, ClientKind::LocalUi, "test", says).await;
        let (client, mut events) = app.unwrap();
        client.subscribe(Topic::Workspace);
        let first = events.recv().await;
        assert!(
            matches!(first, Some(ClientEvent::Snapshot { .. })),
            "{first:?}"
        );
        (client, events)
    };
    let (_behind, mut hears) = connects(false).await;
    // (Time enough to say it.)
    let said = tokio::time::timeout(Duration::from_millis(300), hears.recv()).await;
    assert!(said.is_err(), "{said:?}");
    let (_window, mut hears) = connects(true).await;
    let said = tokio::time::timeout(Duration::from_secs(20), hears.recv()).await;
    let Ok(Some(ClientEvent::Event { event, .. })) = said else {
        panic!("{said:?}");
    };
    assert!(
        matches!(&event.event, Event::DeleteSettled { text, .. } if text == "Codex keeps its copy."),
        "{event:?}"
    );
    daemon.shutdown().await;
}

/// "Quit and Stop Agents", and every quit with the switch off.
#[tokio::test]
async fn the_app_takes_the_engine_along() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    // None runs: none is started for this.
    let stops = |reason| Client::stop_daemon(&paths, ClientKind::LocalUi, "test", reason);
    for reason in [ShutdownReason::User, ShutdownReason::AppEnds] {
        stops(reason).await.unwrap();
        assert!(!paths.socket_file().exists());
        let daemon = start(&paths).await;
        // Its own windows may still be there, and an agent's tools always are.
        let mut open = Vec::new();
        for kind in [ClientKind::LocalUi, ClientKind::LocalUi, ClientKind::Cli] {
            open.push(Client::connect(&paths, kind, "test").await.unwrap());
        }
        stops(reason).await.unwrap();
        is_wanted_to_end(&daemon).await;
        daemon.shutdown().await;
    }
}

async fn is_wanted_to_end(daemon: &Daemon) {
    let wanted = tokio::time::timeout(Duration::from_secs(20), daemon.wait_for_shutdown_request());
    wanted.await.expect("it hears of it");
}

/// The app can be open twice, and in a window of another computer over SSH.
#[tokio::test]
async fn an_app_that_ends_leaves_the_engine_to_another() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let daemon = start(&paths).await;
    let stops = |kind, reason| Client::stop_daemon(&paths, kind, "test", reason);
    let (here, there) = (ClientKind::LocalUi, ClientKind::RemoteUi);
    let mine = Client::connect(&paths, here, "test").await.unwrap();
    let other = Client::connect(&paths, there, "test").await.unwrap();
    let left = stops(here, ShutdownReason::AppEnds).await;
    assert!(left.is_err(), "the other one is there");
    let asked = daemon.wait_for_shutdown_request();
    let asked = tokio::time::timeout(Duration::from_millis(100), asked).await;
    assert!(asked.is_err(), "it goes on");
    // The first one is about to go, though its line is still up.
    stops(there, ShutdownReason::AppEnds).await.unwrap();
    is_wanted_to_end(&daemon).await;
    daemon.shutdown().await;
    drop((mine, other));

    // "Quit and Stop Agents" is for all.
    let daemon = start(&paths).await;
    let other = Client::connect(&paths, there, "test").await.unwrap();
    stops(here, ShutdownReason::User).await.unwrap();
    is_wanted_to_end(&daemon).await;
    daemon.shutdown().await;
    drop(other);
}

/// This computer's app ended first: the engine ends once the other one is gone too, but not for a line that only broke.
#[tokio::test]
async fn with_the_last_app_the_engine_ends() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let daemon = start(&paths).await;
    let connects = async |kind| Client::connect(&paths, kind, "test").await.unwrap();
    let ends = async || {
        let kind = ClientKind::LocalUi;
        let ends = Client::stop_daemon(&paths, kind, "test", ShutdownReason::AppEnds).await;
        assert!(ends.is_err(), "the other one is there");
    };
    // Aere was opened again here meanwhile.
    let other = connects(ClientKind::RemoteUi).await;
    ends().await;
    let mine = connects(ClientKind::LocalUi).await;
    drop((other, mine));
    let other = connects(ClientKind::RemoteUi).await;
    let asked = tokio::time::timeout(Duration::from_secs(11), daemon.wait_for_shutdown_request());
    assert!(asked.await.is_err(), "it goes on");

    ends().await;
    drop(other);
    let again = connects(ClientKind::RemoteUi).await;
    drop(again);
    is_wanted_to_end(&daemon).await;
    daemon.shutdown().await;
}

/// It is gone once its line is.
#[tokio::test]
async fn an_app_that_is_gone_keeps_no_engine() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().join("home"));
    let daemon = start(&paths).await;
    let other = Client::connect(&paths, ClientKind::RemoteUi, "test").await;
    drop(other.unwrap());
    let kind = ClientKind::LocalUi;
    let ends = async {
        while (Client::stop_daemon(&paths, kind, "test", ShutdownReason::AppEnds).await).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), ends)
        .await
        .expect("nobody else is there");
    is_wanted_to_end(&daemon).await;
    daemon.shutdown().await;
}
