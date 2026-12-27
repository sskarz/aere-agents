//! Setting up a browser, with a Google of the test's own and a Chrome that
//! is a text file: who may start it, what the person sees, and that nothing
//! is fetched before they say so.

use super::*;
use crate::browser_app::BrowserParts;
use crate::remote::RemotePolicy;
use crate::tests::{answer_agent, new_thread, thread_snapshot, wait_for};
use aere_chrome::{Body, Platform, Refusal, Source};
use loft_harness::fake::FakeHarness;
use loft_page_script::BrowserCommand;
use loft_protocol::{
    BrowserApp, BrowserAppAction, BrowserSetup, DecisionKind, PermissionMode, RequestStatus,
    RuntimeRequest,
};
use std::io::{Cursor, Read, Write as _};
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const OLD: &str = "159.0.8154.112";
const NEW: &str = "160.0.1.2";

/// Google as the test has it.
struct Google {
    newest: Mutex<&'static str>,
    /// Every address that was asked for.
    asked: Mutex<Vec<String>>,
    /// While true, no byte of a file arrives.
    holds: Mutex<bool>,
    let_go: Condvar,
}

impl Google {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            newest: Mutex::new(OLD),
            asked: Mutex::default(),
            holds: Mutex::new(false),
            let_go: Condvar::new(),
        })
    }

    fn hold(&self, on: bool) {
        *lock(&self.holds) = on;
        self.let_go.notify_all();
    }

    fn asked(&self) -> usize {
        lock(&self.asked).len()
    }
}

/// The way to it, as the daemon holds one.
struct Way(Arc<Google>);

/// A file whose bytes come once they are let go.
struct Held(Arc<Google>, Cursor<Vec<u8>>);

impl Read for Held {
    fn read(&mut self, some: &mut [u8]) -> std::io::Result<usize> {
        let mut holds = lock(&self.0.holds);
        while *holds {
            holds = self.0.let_go.wait(holds).unwrap();
        }
        drop(holds);
        self.1.read(some)
    }
}

impl Source for Way {
    fn text(&self, address: &str) -> Result<String, String> {
        lock(&self.0.asked).push(address.into());
        Ok((*lock(&self.0.newest)).into())
    }

    fn file(&self, address: &str, _from: u64) -> Result<Body, String> {
        lock(&self.0.asked).push(address.into());
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let runs = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        zip.start_file("chrome-linux64/chrome", runs).unwrap();
        zip.write_all(b"the browser").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        Ok(Body {
            from: 0,
            size: bytes.len() as u64,
            bytes: Box::new(Held(self.0.clone(), Cursor::new(bytes))),
        })
    }
}

struct Lab {
    core: Arc<Core>,
    google: Arc<Google>,
    thread: ThreadId,
    dir: tempfile::TempDir,
}

/// A computer without a browser.
async fn lab() -> Lab {
    lab_with(|_| {}).await
}

async fn lab_with(change: impl FnOnce(&mut CoreOptions)) -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let google = Google::new();
    let mut opts = CoreOptions {
        paths: Some(loft_config::Paths::new(dir.path().join("home"))),
        secrets_dir: dir.path().join("secrets"),
        flush_interval: Duration::from_millis(20),
        browser: BrowserParts {
            installed: Arc::new(Vec::new),
            source: Some(Arc::new(Way(google.clone()))),
            platform: Platform::of("linux", "x86_64"),
            refused: None,
            trial: Arc::new(|_| Box::pin(async { Ok(()) })),
        },
        ..Default::default()
    };
    change(&mut opts);
    let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
    let core = Core::new(store, vec![Arc::new(FakeHarness)], opts);
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let thread = new_thread(&core, &project).await.id;
    Lab {
        core,
        google,
        thread,
        dir,
    }
}

impl Lab {
    async fn app(&self, action: BrowserAppAction) -> BrowserApp {
        match self.core.handle(Request::BrowserApp { action }).await {
            Ok(Response::BrowserApp { app }) => app,
            other => panic!("{other:?}"),
        }
    }

    /// Until no set-up is under way.
    async fn settled(&self) -> BrowserApp {
        self.until(|app| !app.setup.is_busy()).await
    }

    async fn until(&self, enough: impl Fn(&BrowserApp) -> bool) -> BrowserApp {
        // A minute: only something that never comes takes that long.
        for _ in 0..6000 {
            let app = self.app(BrowserAppAction::Status).await;
            if enough(&app) {
                return app;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it never came");
    }

    /// What an agent hears when it wants a page. Our Chrome is a text file,
    /// so it is an error of one kind or another.
    async fn agent_opens_a_page(&self) -> ErrorBody {
        let url = "http://127.0.0.1:9/".into();
        self.core
            .browser_call(&self.thread, None, BrowserCommand::Navigate { url })
            .await
            .unwrap_err()
    }

    fn cards(&self) -> Vec<RuntimeRequest> {
        let (_, _, _, mut requests) = thread_snapshot(&self.core, &self.thread);
        requests.retain(|r| r.status == RequestStatus::Open);
        requests
    }

    async fn card(&self) -> RuntimeRequest {
        wait_for(&self.core, &self.thread, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        self.cards().pop().unwrap()
    }

    async fn answer(&self, decision: DecisionKind) {
        answer_agent(&self.core, &self.thread, decision).await;
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("home/private/chrome")
    }
}

/// Our Chrome was run, and is no program.
fn was_run(err: &ErrorBody) -> bool {
    err.code == ErrorCode::Internal && err.message.contains("doesn't start")
}

#[tokio::test]
async fn a_press_sets_one_up_and_another_takes_it_away() {
    let lab = lab().await;
    let app = lab.app(BrowserAppAction::Status).await;
    assert_eq!(app, BrowserApp::default());
    assert_eq!(lab.google.asked(), 0);

    lab.google.hold(true);
    let app = lab.app(BrowserAppAction::SetUp).await;
    assert!(app.setup.is_busy());
    // Pressed twice, it is one download.
    lab.app(BrowserAppAction::SetUp).await;
    lab.until(|app| matches!(app.setup, BrowserSetup::Downloading { total, .. } if total > 0))
        .await;
    lab.google.hold(false);
    let app = lab.settled().await;
    assert_eq!(app.setup, BrowserSetup::Idle);
    let copy = app.copy.unwrap();
    assert_eq!((copy.version.as_str(), copy.used), (OLD, true));
    assert_eq!(copy.from, "storage.googleapis.com");
    assert!(PathBuf::from(app.program.unwrap()).starts_with(lab.folder()));
    assert_eq!(lab.google.asked(), 2);

    let app = lab.app(BrowserAppAction::Remove).await;
    assert_eq!(app, BrowserApp::default());
    assert!(!lab.folder().exists());
}

#[tokio::test]
async fn cancelled_it_is_over_at_once_and_can_begin_again() {
    let lab = lab().await;
    lab.google.hold(true);
    lab.app(BrowserAppAction::SetUp).await;
    lab.until(|_| lab.google.asked() == 2).await;
    // The server still sends nothing.
    let app = lab.app(BrowserAppAction::Cancel).await;
    assert_eq!(app, BrowserApp::default());
    lab.app(BrowserAppAction::SetUp).await;
    lab.google.hold(false);
    let app = lab.settled().await;
    assert_eq!(app.setup, BrowserSetup::Idle);
    assert!(app.copy.is_some());
}

#[tokio::test]
async fn one_that_does_not_run_is_said_to_and_not_kept() {
    let lab = lab_with(|opts| {
        opts.browser.trial = Arc::new(|_| Box::pin(async { Err("It lacks a part.".into()) }));
    })
    .await;
    lab.app(BrowserAppAction::SetUp).await;
    let app = lab.settled().await;
    let reason = "It lacks a part.".into();
    assert_eq!(app.setup, BrowserSetup::Failed { reason });
    assert_eq!((app.copy, app.program), (None, None));
}

/// Two commands of an agent, one card; a yes sets it up, and both go on.
#[tokio::test]
async fn an_agents_first_page_asks_once_and_a_yes_sets_it_up() {
    let lab = lab().await;
    let person = async {
        let card = lab.card().await;
        assert_eq!(card.title, "Agentloft: set up a browser");
        assert_eq!(card.options, [DecisionKind::AllowOnce, DecisionKind::Deny]);
        assert_eq!(lab.cards().len(), 1);
        assert_eq!(lab.google.asked(), 0, "before the yes");
        lab.answer(DecisionKind::AllowOnce).await;
    };
    let (one, two, ()) = tokio::join!(lab.agent_opens_a_page(), lab.agent_opens_a_page(), person);
    assert!(was_run(&one) && was_run(&two), "{one:?} {two:?}");
    assert!(lab.app(BrowserAppAction::Status).await.copy.is_some());
    // Nothing is left to ask about.
    assert!(was_run(&lab.agent_opens_a_page().await));
    assert!(lab.cards().is_empty());
}

#[tokio::test]
async fn a_no_holds_until_the_turn_ends() {
    let lab = lab().await;
    let (declined, ()) = tokio::join!(lab.agent_opens_a_page(), lab.answer(DecisionKind::Deny));
    assert_eq!(declined.code, ErrorCode::Forbidden);
    assert_eq!(lab.agent_opens_a_page().await.code, ErrorCode::Forbidden);
    assert!(lab.cards().is_empty());
    lab.core.sites_turn_ended(&lab.thread);
    let (declined, ()) = tokio::join!(lab.agent_opens_a_page(), lab.answer(DecisionKind::Deny));
    assert_eq!(declined.code, ErrorCode::Forbidden);
    assert_eq!(lab.google.asked(), 0);
}

/// Putting a program on the computer is asked about in every mode.
#[tokio::test]
async fn full_access_is_asked_too() {
    let lab = lab().await;
    lab.core
        .handle(Request::SetPermissionMode {
            thread_id: lab.thread.clone(),
            mode: Some(PermissionMode::FullAccess),
        })
        .await
        .unwrap();
    let (declined, ()) = tokio::join!(lab.agent_opens_a_page(), lab.answer(DecisionKind::Deny));
    assert_eq!(declined.code, ErrorCode::Forbidden);
    assert_eq!(lab.google.asked(), 0);
}

/// The app's own button answers the card that asks the same.
#[tokio::test]
async fn a_press_in_the_app_answers_the_card() {
    let lab = lab().await;
    let person = async {
        lab.card().await;
        lab.app(BrowserAppAction::SetUp).await;
    };
    let (opened, ()) = tokio::join!(lab.agent_opens_a_page(), person);
    assert!(was_run(&opened), "{opened:?}");
    assert!(lab.cards().is_empty());
    assert_eq!(lab.google.asked(), 2);
}

#[tokio::test]
async fn nobody_elsewhere_sets_one_up() {
    let lab = lab().await;
    let everything = RemotePolicy {
        allow_terminal: true,
        allow_browser: true,
    };
    for action in [
        BrowserAppAction::Status,
        BrowserAppAction::SetUp,
        BrowserAppAction::Cancel,
        BrowserAppAction::Remove,
    ] {
        let asked = Request::BrowserApp { action };
        let err = lab.core.handle_remote(asked, &everything).await;
        assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
    }
    let person = async {
        let card = lab.card().await;
        let answer = |decision| {
            let answer = Request::RespondRequest {
                thread_id: lab.thread.clone(),
                request_id: card.id.clone(),
                decision,
                reply: None,
            };
            lab.core.handle_remote(answer, &everything)
        };
        for yes in [DecisionKind::AllowOnce, DecisionKind::AllowSession] {
            assert_eq!(answer(yes).await.unwrap_err().code, ErrorCode::Forbidden);
        }
        assert_eq!(lab.cards().len(), 1);
        answer(DecisionKind::Deny).await.unwrap();
    };
    let (declined, ()) = tokio::join!(lab.agent_opens_a_page(), person);
    assert_eq!(declined.code, ErrorCode::Forbidden);
    assert_eq!(lab.google.asked(), 0);
}

/// Where a downloaded Chrome wouldn't run, nobody is asked for nothing.
#[tokio::test]
async fn where_none_would_run_the_person_is_told_to_install_one() {
    let lab = lab_with(|opts| opts.browser.refused = Some(Refusal::Sandbox)).await;
    let err = lab.agent_opens_a_page().await;
    assert_eq!(err.code, ErrorCode::NoBrowser);
    assert!(err.message.contains("google.com/chrome"), "{err:?}");
    assert!(lab.cards().is_empty());
    let app = lab.app(BrowserAppAction::Status).await;
    assert_eq!(app.refused, Some(Refusal::Sandbox.to_string()));
    let action = BrowserAppAction::SetUp;
    let press = lab.core.handle(Request::BrowserApp { action }).await;
    assert_eq!(press.unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(lab.google.asked(), 0);
}

/// An installed one that doesn't run counts as none.
#[tokio::test]
async fn an_installed_browser_that_does_not_start_is_offered_another() {
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("chromium");
    std::fs::write(&broken, "not a program").unwrap();
    let lab = lab_with(|opts| {
        let broken = broken.clone();
        opts.browser.installed = Arc::new(move || vec![broken.clone()]);
    })
    .await;
    // Until it was tried, it is the one.
    let app = lab.app(BrowserAppAction::Status).await;
    assert_eq!(app.program, Some(broken.display().to_string()));
    let (opened, ()) = tokio::join!(
        lab.agent_opens_a_page(),
        lab.answer(DecisionKind::AllowOnce)
    );
    assert!(was_run(&opened), "{opened:?}");
    let app = lab.app(BrowserAppAction::Status).await;
    assert!(app.copy.unwrap().used);
}

/// One the settings name is never replaced.
#[tokio::test]
async fn nothing_is_offered_beside_one_the_person_chose() {
    let lab = lab_with(|opts| {
        opts.config.browser.executable = Some("/no/such/browser".into());
    })
    .await;
    let err = lab.agent_opens_a_page().await;
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert!(lab.cards().is_empty());
    let app = lab.app(BrowserAppAction::Status).await;
    assert_eq!(app.problem, Some("No browser at /no/such/browser.".into()));
}

/// A copy in use is brought up to date, once a day, without a word.
#[tokio::test]
async fn a_copy_in_use_is_kept_up_to_date() {
    let lab = lab().await;
    lab.core.update_browser();
    assert_eq!(lab.google.asked(), 0, "there is nothing to update");
    lab.app(BrowserAppAction::SetUp).await;
    lab.settled().await;
    *lock(&lab.google.newest) = NEW;
    let asked = lab.google.asked();
    lab.core.update_browser();
    assert!(lock(&lab.core.setup.run).is_none(), "not twice a day");

    // As if a day had gone by.
    std::fs::write(lab.folder().join("looked"), "0").unwrap();
    lab.google.hold(true);
    lab.agent_opens_a_page().await;
    lab.until(|_| lab.google.asked() == asked + 2).await;
    // The person sees nothing of it, and what they have stays.
    let app = lab.app(BrowserAppAction::Status).await;
    assert_eq!(app.setup, BrowserSetup::Idle);
    assert_eq!(app.copy.unwrap().version, OLD);
    lab.google.hold(false);
    lab.until(|app| app.copy.as_ref().is_some_and(|c| c.version == NEW))
        .await;
}

#[tokio::test]
async fn only_a_copy_in_use_is_kept_up_to_date_and_only_if_that_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let installed = dir.path().join("chrome");
    std::fs::write(&installed, "").unwrap();
    let there = Arc::new(AtomicBool::new(false));
    let lab = lab_with(|opts| {
        let there = there.clone();
        opts.browser.installed = Arc::new(move || {
            let there = there.load(Ordering::SeqCst);
            there.then(|| installed.clone()).into_iter().collect()
        });
    })
    .await;
    lab.app(BrowserAppAction::SetUp).await;
    lab.settled().await;
    std::fs::write(lab.folder().join("looked"), "0").unwrap();
    // Held, so that one that began is still there to be seen.
    *lock(&lab.google.newest) = NEW;
    lab.google.hold(true);
    let begins = || {
        lab.core.update_browser();
        lock(&lab.core.setup.run).is_some()
    };
    there.store(true, Ordering::SeqCst);
    assert!(!begins(), "another one is used");
    there.store(false, Ordering::SeqCst);
    let keep = |on| lab.core.config.write().unwrap().browser.keep_updated = on;
    keep(Some(false));
    assert!(!begins(), "it is turned off");
    keep(None);
    assert!(begins());
    lab.google.hold(false);
}

/// What an engine that was ended left half done is gone at the next start.
#[tokio::test]
async fn half_of_one_is_cleared_away() {
    let lab = lab_with(|opts| {
        let dir = opts.paths.as_ref().unwrap().private_dir().join("chrome");
        std::fs::create_dir_all(dir.join(OLD)).unwrap();
        std::fs::write(dir.join(format!("{NEW}.part")), "half").unwrap();
    })
    .await;
    lab.until(|_| std::fs::read_dir(lab.folder()).unwrap().next().is_none())
        .await;
}
