// Added for Aere Agents.
//! A stand-in agent whose sessions' keys a test can use, as the agent's own
//! programs would.

use loft_client::{Client, ClientEvent};
use loft_config::Paths;
use loft_core::{McpBridge, SESSION_PASS_ENV, THREAD_ENV};
use loft_harness::fake::FakeHarness;
use loft_harness::{Capabilities, Harness, SessionConfig, SessionHandle};
use loft_protocol::{
    ClientKind, Event, HarnessId, Request, SecretString, Snapshot, ThreadId, Topic,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// [`FakeHarness`], and what its sessions were started with.
#[derive(Default, Clone)]
pub struct Agents(Arc<Mutex<Vec<SessionConfig>>>);

impl Harness for Agents {
    fn id(&self) -> HarnessId {
        FakeHarness.id()
    }

    fn capabilities(&self) -> Capabilities {
        FakeHarness.capabilities()
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        self.0.lock().unwrap().push(cfg.clone());
        FakeHarness.open_session(cfg)
    }
}

impl Agents {
    /// The daemon's own program, as it gives it to agents.
    pub fn bridge(paths: &Paths) -> Option<McpBridge> {
        Some(McpBridge {
            exe: env!("CARGO_BIN_EXE_aere-agentsd").into(),
            home: paths.home.clone(),
        })
    }

    /// What the latest session of `thread` was started with.
    pub fn session(&self, thread: &ThreadId) -> Option<SessionConfig> {
        let sessions = self.0.lock().unwrap();
        let of = |cfg: &&SessionConfig| {
            cfg.env
                .get(THREAD_ENV)
                .is_some_and(|t| t == thread.as_str())
        };
        sessions.iter().rev().find(of).cloned()
    }

    /// The key of the latest session of `thread`. One is started, with a
    /// message to the agent, if there was none.
    pub async fn key(&self, paths: &Paths, thread: &ThreadId) -> SecretString {
        if self.session(thread).is_none() {
            // On a connection of its own: a test reads what comes to its.
            let (client, mut rx) = Client::connect(paths, ClientKind::Test, "start")
                .await
                .unwrap();
            client.subscribe(Topic::Thread(thread.clone()));
            client
                .request(Request::SendMessage {
                    thread_id: thread.clone(),
                    text: "hello".into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
            let done = async {
                loop {
                    match rx.recv().await.expect("connection closed") {
                        ClientEvent::Event { event, .. } => {
                            if let Event::TurnUpdated { turn } = event.event
                                && turn.status.is_terminal()
                            {
                                return;
                            }
                        }
                        // It was over before we were told of anything.
                        ClientEvent::Snapshot {
                            snapshot: Snapshot::Thread { turns, .. },
                            ..
                        } if turns.last().is_some_and(|t| t.status.is_terminal()) => return,
                        _ => {}
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(60), done)
                .await
                .expect("the first turn never ended");
        }
        let cfg = self.session(thread).expect("a session");
        SecretString::new(cfg.env[SESSION_PASS_ENV].clone())
    }
}
