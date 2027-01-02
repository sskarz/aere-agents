// Changed for Aere Agents.
//! Setting up a browser, with a Google of the test's own and a Chrome that
//! is a text file: who may start it, what the person sees, and that nothing
//! is fetched before they say so.

use super::*;
use crate::browser_app::{BrowserParts, Stop, Unfit};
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
use std::path::Path;
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

const OLD: &str = "159.0.8154.112";
const NEW: &str = "160.0.1.2";
const HOUR: u64 = 60 * 60;
/// Only something that never comes takes that long.
const EVER: Duration = Duration::from_secs(120);

/// Google as the test has it.
struct Google {
    newest: Mutex<&'static str>,
    /// Every address that was asked for.
    asked: Mutex<Vec<String>>,
    /// Nobody gets there, or no file arrives.
    gone: AtomicBool,
    breaks: AtomicBool,
    /// While true, no byte of a file arrives, or nothing at all.
    holds: Mutex<Holds>,
    /// Somebody waits for that to end.
    waited_for: AtomicBool,
    let_go: Condvar,
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Holds {
    Nothing,
    Files,
    All,
}

impl Google {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            newest: Mutex::new(OLD),
            asked: Mutex::default(),
            gone: AtomicBool::new(false),
            breaks: AtomicBool::new(false),
            holds: Mutex::new(Holds::Nothing),
            waited_for: AtomicBool::new(false),
            let_go: Condvar::new(),
        })
    }

    fn hold(&self, on: bool) {
        self.holds(if on { Holds::Files } else { Holds::Nothing });
    }

    fn holds(&self, what: Holds) {
        *lock(&self.holds) = what;
        self.let_go.notify_all();
    }

    /// Until `what` is no longer held.
    fn wait(&self, what: Holds) {
        let mut holds = lock(&self.holds);
        while *holds >= what {
            self.waited_for.store(true, Ordering::SeqCst);
            holds = self.let_go.wait(holds).unwrap();
        }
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
        self.0.wait(Holds::Files);
        self.1.read(some)
    }
}

impl Source for Way {
    fn text(&self, address: &str) -> Result<String, String> {
        lock(&self.0.asked).push(address.into());
        self.0.wait(Holds::All);
        if self.0.gone.load(Ordering::SeqCst) {
            return Err("Google can't be reached".into());
        }
        Ok((*lock(&self.0.newest)).into())
    }

    fn file(&self, address: &str, _from: u64) -> Result<Body, String> {
        lock(&self.0.asked).push(address.into());
        if self.0.breaks.load(Ordering::SeqCst) {
            return Err("Google can't be reached".into());
        }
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
    /// What time it is there, in seconds.
    clock: Arc<AtomicU64>,
    browser: BrowserParts,
    dir: tempfile::TempDir,
}

impl Drop for Lab {
    /// A test that fails leaves no thread waiting, which others may wait for.
    fn drop(&mut self) {
        self.google.hold(false);
    }
}

/// A computer without a browser.
async fn lab() -> Lab {
    lab_with(|_| {}).await
}

async fn lab_with(change: impl FnOnce(&mut CoreOptions)) -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let google = Google::new();
    let clock = Arc::new(AtomicU64::new(1_800_000_000));
    let time = clock.clone();
    let mut opts = CoreOptions {
        paths: Some(loft_config::Paths::new(dir.path().join("home"))),
        secrets_dir: dir.path().join("secrets"),
        flush_interval: Duration::from_millis(20),
        browser: BrowserParts {
            installed: Arc::new(Vec::new),
            source: Some(Arc::new(Way(google.clone()))),
            platform: Platform::of("linux", "x86_64"),
            refused: None,
            trial: Arc::new(|_, _, _| Box::pin(async { Ok(()) })),
            clock: Arc::new(move || time.load(Ordering::SeqCst)),
        },
        ..Default::default()
    };
    change(&mut opts);
    let browser = opts.browser.clone();
    let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
    let core = Core::new(store, vec![Arc::new(FakeHarness)], opts);
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let thread = new_thread(&core, &project).await.id;
    Lab {
        core,
        google,
        thread,
        clock,
        browser,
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
        let comes = async {
            loop {
                let app = self.app(BrowserAppAction::Status).await;
                if enough(&app) {
                    return app;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(EVER, comes).await.unwrap()
    }

    /// Nothing is being fetched. What begins says so before the call that
    /// began it is over, so this isn't too early.
    fn is_quiet(&self) -> bool {
        lock(&self.core.setup.run).is_none()
    }

    /// Look for a newer version, if it is time, to the end.
    async fn update(&self) {
        self.core.update_browser();
        self.until(|_| self.is_quiet()).await;
    }

    fn later(&self, seconds: u64) {
        self.clock.fetch_add(seconds, Ordering::SeqCst);
    }

    /// The requests there ever were in the thread.
    fn all_cards(&self) -> usize {
        thread_snapshot(&self.core, &self.thread).3.len()
    }

    /// What an agent hears when it wants a page. Our Chrome is a text file,
    /// so it is an error of one kind or another.
    async fn agent_opens_a_page(&self) -> ErrorBody {
        self.agent_of_opens_a_page(&self.thread).await
    }

    async fn agent_of_opens_a_page(&self, thread: &ThreadId) -> ErrorBody {
        let url = "http://127.0.0.1:9/".into();
        let navigate = BrowserCommand::Navigate { url };
        let call = self.core.browser_call(thread, None, navigate);
        tokio::time::timeout(EVER, call).await.unwrap().unwrap_err()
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
    assert!(lab.is_quiet());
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
    assert_eq!(copy.from, "Google");
    assert!(PathBuf::from(app.program.unwrap()).starts_with(lab.folder()));
    assert_eq!(lab.google.asked(), 2);
    // Pressed in a window that doesn't know yet, there is nothing to do.
    lab.app(BrowserAppAction::SetUp).await;
    assert!(lab.is_quiet());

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
        opts.browser.trial = unfit("It stopped.", false);
    })
    .await;
    lab.app(BrowserAppAction::SetUp).await;
    let app = lab.settled().await;
    let reason = "It stopped.".into();
    assert_eq!(app.setup, BrowserSetup::Failed { reason });
    assert_eq!((app.copy, app.program, app.refused), (None, None, None));
}

fn unfit(reason: &'static str, here: bool) -> crate::browser_app::Trial {
    let reason = reason.to_owned();
    Arc::new(move |_, _, _| {
        let reason = reason.clone();
        Box::pin(async move { Err(Unfit { reason, here }) })
    })
}

/// Where it is the computer, nobody is offered the same download again.
#[tokio::test]
async fn a_computer_that_lacks_a_part_is_known_from_then_on() {
    let lab = lab_with(|opts| opts.browser.trial = unfit("It lacks a part.", true)).await;
    lab.app(BrowserAppAction::SetUp).await;
    let app = lab.settled().await;
    let reason = "It lacks a part.".to_owned();
    assert_eq!(app.refused, Some(reason.clone()));
    assert_eq!(app.setup, BrowserSetup::Failed { reason });
    let action = BrowserAppAction::SetUp;
    let press = lab.core.handle(Request::BrowserApp { action }).await;
    assert_eq!(press.unwrap_err().code, ErrorCode::Unsupported);
    let err = lab.agent_opens_a_page().await;
    assert!(err.message.contains("google.com/chrome"), "{err:?}");
    assert_eq!(lab.all_cards(), 0);
}

/// A browser that neither starts nor ends holds nobody up.
#[tokio::test]
async fn a_trial_that_hangs_ends_with_a_press() {
    let lab = lab_with(|opts| {
        opts.browser.trial = Arc::new(|_, _, stop: Arc<Stop>| {
            Box::pin(async move {
                stop.told().await;
                let reason = "It was ended.".into();
                Err(Unfit {
                    reason,
                    here: false,
                })
            })
        });
    })
    .await;
    for action in [BrowserAppAction::Cancel, BrowserAppAction::Remove] {
        lab.app(BrowserAppAction::SetUp).await;
        lab.until(|app| app.setup == BrowserSetup::Starting).await;
        let app = lab.app(action).await;
        assert_eq!(app, BrowserApp::default());
    }
    assert!(!lab.folder().exists());
}

/// What the loader of a Linux without Chrome's libraries does.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn what_a_downloaded_browser_lacks_is_read_from_what_it_writes() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("chrome");
    let try_it = async |script: &str| {
        loft_config::write_program(&program, script.as_bytes()).unwrap();
        pages::try_browser(&program, &dir.path().join("profile"), &Stop::default())
            .await
            .unwrap_err()
    };
    let lacks = try_it(
        "#!/bin/sh\necho \"$0: error while loading shared libraries: libnss3.so: cannot open \
         shared object file\" >&2\nexit 127\n",
    )
    .await;
    let reason = "This system lacks a part Chrome needs: libnss3.so.".into();
    assert_eq!(lacks, Unfit { reason, here: true });
    let odd = try_it("#!/bin/sh\necho /home/me: no >&2\nexit 1\n").await;
    assert!(!odd.here && !odd.reason.contains("/home"), "{odd:?}");
    assert!(!dir.path().join("profile").exists());
}

/// Two commands of an agent, one card; a yes sets it up, and both go on.
#[tokio::test]
async fn an_agents_first_page_asks_once_and_a_yes_sets_it_up() {
    let lab = lab().await;
    let person = async {
        let card = lab.card().await;
        assert_eq!(card.title, "Aere Agents: set up a browser");
        assert_eq!(card.detail["ask"], "Set up a browser?");
        assert_eq!(card.options, [DecisionKind::AllowOnce, DecisionKind::Deny]);
        assert!(lab.is_quiet(), "before the yes");
        assert_eq!(lab.google.asked(), 0);
        lab.answer(DecisionKind::AllowOnce).await;
    };
    let (one, two, ()) = tokio::join!(lab.agent_opens_a_page(), lab.agent_opens_a_page(), person);
    assert!(was_run(&one) && was_run(&two), "{one:?} {two:?}");
    assert!(lab.app(BrowserAppAction::Status).await.copy.is_some());
    // Nothing is left to ask about.
    assert!(was_run(&lab.agent_opens_a_page().await));
    assert_eq!(lab.all_cards(), 1);
    assert_eq!(lab.google.asked(), 2);
}

/// Whoever asks how far it is, right after the yes, hears that it began.
#[tokio::test]
async fn a_yes_has_begun_when_it_is_answered_and_a_cancel_after_it_holds() {
    let lab = lab().await;
    lab.google.hold(true);
    let person = async {
        lab.card().await;
        lab.answer(DecisionKind::AllowOnce).await;
        let app = lab.app(BrowserAppAction::Status).await;
        assert!(app.setup.is_busy(), "{app:?}");
        lab.app(BrowserAppAction::Cancel).await;
    };
    let (stopped, ()) = tokio::join!(lab.agent_opens_a_page(), person);
    assert_eq!(stopped.code, ErrorCode::NoBrowser);
    assert!(stopped.message.contains("stopped"), "{stopped:?}");
    assert!(lab.is_quiet());
    lab.google.hold(false);
    // That was no no: the next page asks again.
    let yes = lab.answer(DecisionKind::AllowOnce);
    let (opened, ()) = tokio::join!(lab.agent_opens_a_page(), yes);
    assert!(was_run(&opened), "{opened:?}");
    assert_eq!(lab.all_cards(), 2);
}

/// Told to stop, the trial has ended its browser before it is over.
#[cfg(unix)]
#[tokio::test]
async fn a_trial_that_is_stopped_ends_what_it_started() {
    let dir = tempfile::tempdir().unwrap();
    let (program, began) = (dir.path().join("chrome"), dir.path().join("began"));
    let script = format!(
        "#!/bin/sh\necho $$ >'{0}.new'\nmv '{0}.new' '{0}'\nexec sleep 600\n",
        began.display()
    );
    loft_config::write_program(&program, script.as_bytes()).unwrap();
    let stop = Stop::default();
    let profile = dir.path().join("profile");
    let press = async {
        while !began.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        stop.stop();
    };
    let (tried, ()) = tokio::join!(pages::try_browser(&program, &profile, &stop), press);
    assert!(!tried.unwrap_err().here);
    let pid = std::fs::read_to_string(&began).unwrap();
    let there = std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap();
    assert!(!there.status.success(), "it still runs");
    assert!(!profile.exists());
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
    assert!(lab.is_quiet());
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
            id: None,
            agent: None,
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
    assert!(lab.is_quiet());
    assert_eq!(lab.google.asked(), 2);
}

/// A yes counts for every chat whose agent asks this, and for no other
/// question that is open.
#[tokio::test]
async fn one_yes_answers_all_who_ask_for_a_browser_and_nothing_else() {
    for in_the_app in [true, false] {
        let lab = lab().await;
        let project = lab.dir.path().join("project");
        let other = new_thread(&lab.core, &project).await.id;
        let third = new_thread(&lab.core, &project).await.id;
        lab.core
            .handle(Request::SendMessage {
                thread_id: other.clone(),
                text: "approve".into(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let waits = |thread: &ThreadId| {
            let (core, thread) = (lab.core.clone(), thread.clone());
            async move {
                wait_for(&core, &thread, |t, _| {
                    t.status == ThreadStatus::WaitingApproval
                })
                .await;
            }
        };
        waits(&other).await;
        let person = async {
            waits(&lab.thread).await;
            waits(&third).await;
            if in_the_app {
                lab.app(BrowserAppAction::SetUp).await;
            } else {
                lab.answer(DecisionKind::AllowOnce).await;
            }
        };
        let (one, two, ()) = tokio::join!(
            lab.agent_opens_a_page(),
            lab.agent_of_opens_a_page(&third),
            person
        );
        assert!(was_run(&one) && was_run(&two), "{one:?} {two:?}");
        assert_eq!(lab.google.asked(), 2);
        let (_, _, _, requests) = thread_snapshot(&lab.core, &other);
        let open = |r: &RuntimeRequest| r.status == RequestStatus::Open;
        assert!(requests.len() == 1 && requests.iter().all(open));
    }
}

/// The press answers the card; stopping it then stops it for the agent too.
#[tokio::test]
async fn what_the_app_began_and_stopped_is_not_begun_again_by_its_card() {
    let lab = lab().await;
    lab.google.hold(true);
    let person = async {
        lab.card().await;
        lab.app(BrowserAppAction::SetUp).await;
        lab.app(BrowserAppAction::Cancel).await;
    };
    let (stopped, ()) = tokio::join!(lab.agent_opens_a_page(), person);
    assert_eq!(stopped.code, ErrorCode::NoBrowser);
    assert!(lab.is_quiet());
    lab.google.hold(false);
}

#[tokio::test]
async fn nobody_elsewhere_sets_one_up() {
    let lab = lab().await;
    let everything = RemotePolicy {
        allow_terminal: true,
        allow_browser: true,
    };
    let received = Path::new("");
    for action in [
        BrowserAppAction::Status,
        BrowserAppAction::SetUp,
        BrowserAppAction::Cancel,
        BrowserAppAction::Remove,
    ] {
        let asked = Request::BrowserApp { action };
        let err = lab.core.handle_remote(asked.clone(), &everything).await;
        assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
        let err = lab.core.handle_device(asked, received).await;
        assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
    }
    let person = async {
        let card = lab.card().await;
        let answer = |decision| Request::RespondRequest {
            thread_id: lab.thread.clone(),
            request_id: card.id.clone(),
            decision,
            reply: None,
        };
        for yes in [DecisionKind::AllowOnce, DecisionKind::AllowSession] {
            let err = lab.core.handle_remote(answer(yes), &everything).await;
            assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
            let err = lab.core.handle_device(answer(yes), received).await;
            assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
        }
        let on_a_card = Request::PressCard {
            project_id: lab.core.load_thread(&lab.thread).unwrap().project_id,
            thread_id: lab.thread.clone(),
            request_id: card.id.clone(),
            press: loft_protocol::CardPress::AllowOnce,
        };
        let err = lab.core.handle_remote(on_a_card.clone(), &everything).await;
        assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
        let err = lab.core.handle_device(on_a_card, received).await;
        assert_eq!(err.unwrap_err().code, ErrorCode::Forbidden);
        assert_eq!(lab.cards().len(), 1);
        let no = answer(DecisionKind::Deny);
        lab.core.handle_device(no, received).await.unwrap();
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

/// Nor where it is there and doesn't start.
#[tokio::test]
async fn one_the_person_chose_that_does_not_start_is_said_to() {
    let dir = tempfile::tempdir().unwrap();
    let mine = dir.path().join("mine");
    std::fs::write(&mine, "not a program").unwrap();
    let lab = lab_with(|opts| {
        opts.config.browser.executable = Some(mine.display().to_string());
    })
    .await;
    let err = lab.agent_opens_a_page().await;
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(err.message.contains("chosen in Settings"), "{err:?}");
    assert_eq!(lab.all_cards(), 0);
}

/// A copy in use is brought up to date, once a day, without a word.
#[tokio::test]
async fn a_copy_in_use_is_kept_up_to_date() {
    let lab = lab().await;
    lab.core.update_browser();
    assert!(lab.is_quiet(), "there is nothing to update");
    lab.app(BrowserAppAction::SetUp).await;
    lab.settled().await;
    *lock(&lab.google.newest) = NEW;
    let asked = lab.google.asked();
    lab.later(24 * HOUR - 1);
    lab.core.update_browser();
    assert!(lab.is_quiet(), "not twice a day");

    lab.later(1);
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

/// One that fails is silent, changes nothing, and isn't tried at every page.
#[tokio::test]
async fn an_update_that_fails_waits() {
    let works = Arc::new(AtomicBool::new(true));
    let tried = Arc::new(AtomicUsize::new(0));
    let lab = lab_with(|opts| {
        let (works, tried) = (works.clone(), tried.clone());
        opts.browser.trial = Arc::new(move |_, _, _| {
            tried.fetch_add(1, Ordering::SeqCst);
            let (reason, here) = ("no".to_owned(), false);
            let works = works.load(Ordering::SeqCst);
            Box::pin(async move { works.then_some(()).ok_or(Unfit { reason, here }) })
        });
    })
    .await;
    lab.app(BrowserAppAction::SetUp).await;
    lab.settled().await;
    *lock(&lab.google.newest) = NEW;
    lab.later(24 * HOUR);
    let stays = async || {
        let app = lab.app(BrowserAppAction::Status).await;
        assert_eq!(app.setup, BrowserSetup::Idle);
        assert_eq!(app.copy.unwrap().version, OLD);
    };

    // Google can't be reached: in an hour again.
    lab.google.gone.store(true, Ordering::SeqCst);
    let asked = lab.google.asked();
    lab.update().await;
    assert_eq!(lab.google.asked(), asked + 1);
    lab.later(HOUR - 1);
    lab.core.update_browser();
    assert!(lab.is_quiet());
    stays().await;
    lab.later(1);
    lab.google.gone.store(false, Ordering::SeqCst);

    // Nor does the file arrive: the same.
    lab.google.breaks.store(true, Ordering::SeqCst);
    lab.update().await;
    let asked = lab.google.asked();
    lab.later(HOUR - 1);
    lab.core.update_browser();
    assert!(lab.is_quiet());
    stays().await;
    lab.later(1);
    lab.google.breaks.store(false, Ordering::SeqCst);

    // It doesn't run here: tomorrow again, and after that not this one.
    works.store(false, Ordering::SeqCst);
    for day in 1..=2 {
        lab.update().await;
        assert_eq!(lab.google.asked(), asked + 2 * day);
        assert_eq!(tried.load(Ordering::SeqCst), 1 + day);
        stays().await;
        lab.later(24 * HOUR - 1);
        lab.core.update_browser();
        assert!(lab.is_quiet());
        lab.later(1);
    }
    lab.update().await;
    assert_eq!(lab.google.asked(), asked + 5, "only which is newest");
    stays().await;
}

/// Taken away while an update of it is on its way, it doesn't come back.
#[tokio::test]
async fn an_update_ends_with_the_browser_it_is_for() {
    let lab = lab().await;
    lab.app(BrowserAppAction::SetUp).await;
    lab.settled().await;
    *lock(&lab.google.newest) = NEW;
    lab.later(24 * HOUR);
    lab.google.hold(true);
    let asked = lab.google.asked();
    lab.core.update_browser();
    // Not only asked for: before it waits for the first byte, it would hear
    // at once that it is to stop.
    lab.until(|_| lab.google.waited_for.load(Ordering::SeqCst))
        .await;
    let removing = tokio::spawn({
        let core = lab.core.clone();
        let action = BrowserAppAction::Remove;
        async move { core.handle(Request::BrowserApp { action }).await }
    });
    lab.until(|_| lab.is_quiet()).await;
    // The copy is still there, and an update is due: a page that opens now
    // begins none.
    assert!(lab.folder().join(OLD).exists());
    lab.core.update_browser();
    assert!(lab.is_quiet());
    assert!(!removing.is_finished());
    lab.google.hold(false);
    let done = tokio::time::timeout(EVER, removing).await.unwrap();
    done.unwrap().unwrap();
    assert!(!lab.folder().exists());
    assert_eq!(lab.google.asked(), asked + 2);
    // And after that one can be set up again.
    lab.app(BrowserAppAction::SetUp).await;
    assert!(lab.settled().await.copy.is_some());
}

/// A server that says nothing keeps nobody from ending it, and what was
/// under way brings nothing back.
#[tokio::test]
async fn taken_away_before_google_has_answered_nothing_comes_after() {
    let lab = lab().await;
    lab.google.holds(Holds::All);
    lab.app(BrowserAppAction::SetUp).await;
    lab.until(|_| lab.google.asked() == 1).await;
    let app = lab.app(BrowserAppAction::Cancel).await;
    assert_eq!(app, BrowserApp::default());
    // Twice, as with two presses: the first isn't the end of the second.
    let remove = || {
        let core = lab.core.clone();
        let action = BrowserAppAction::Remove;
        tokio::spawn(async move { core.handle(Request::BrowserApp { action }).await })
    };
    let (one, two) = (remove(), remove());
    // Theirs is the time now, up to where they wait.
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert!(!one.is_finished() && !two.is_finished());
    lab.google.hold(false);
    for removing in [one, two] {
        let done = tokio::time::timeout(EVER, removing).await.unwrap();
        done.unwrap().unwrap();
    }
    assert!(!lab.folder().exists());
    assert_eq!(lab.google.asked(), 1, "no file");
}

/// The engine that starts next finds it, and one that ends stops fetching.
#[tokio::test]
async fn a_copy_is_still_there_after_a_restart() {
    let lab = lab().await;
    lab.app(BrowserAppAction::SetUp).await;
    lab.settled().await;
    let store = Store::open(&lab.dir.path().join("second.sqlite")).unwrap();
    let opts = CoreOptions {
        paths: Some(loft_config::Paths::new(lab.dir.path().join("home"))),
        secrets_dir: lab.dir.path().join("secrets"),
        browser: lab.browser.clone(),
        ..Default::default()
    };
    let next = Core::new(store, vec![Arc::new(FakeHarness)], opts);
    // What it clears away first is over once it can be taken away.
    let project = lab.dir.path().join("project");
    let thread = new_thread(&next, &project).await.id;
    let next = Lab {
        core: next,
        google: lab.google.clone(),
        thread,
        clock: lab.clock.clone(),
        browser: lab.browser.clone(),
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir_all(lab.folder().join(NEW)).unwrap();
    next.core.setup.copies().unwrap().clear();
    assert!(!lab.folder().join(NEW).exists());
    let app = next.app(BrowserAppAction::Status).await;
    assert_eq!(
        app.copy.map(|c| (c.version, c.used)),
        Some((OLD.into(), true))
    );

    next.app(BrowserAppAction::Remove).await;
    next.google.hold(true);
    next.app(BrowserAppAction::SetUp).await;
    next.core.shutdown().await;
    assert!(next.is_quiet());
    next.google.hold(false);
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
    lab.later(24 * HOUR);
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
    lab.until(|_| lab.is_quiet()).await;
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

/// Whoever waits, and whoever only comes to wait later.
#[tokio::test]
async fn everyone_hears_that_it_is_stopped() {
    let stop = Arc::new(crate::browser_app::Stop::default());
    let waits =
        [stop.clone(), stop.clone()].map(|stop| tokio::spawn(async move { stop.told().await }));
    tokio::task::yield_now().await;
    assert!(waits.iter().all(|one| !one.is_finished()));
    stop.stop();
    for one in waits {
        one.await.unwrap();
    }
    stop.told().await;
    stop.told().await;
}
