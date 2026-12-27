//! Setting up agents and signing in to them, with an npm of the test's own
//! and agents that are shell scripts: what the person sees, and that nothing
//! happens before they say so.

use super::*;
use crate::tests::{new_thread, wait_for};
use aere_programs::{Body, Computer, Source};
use loft_harness::fake::FakeHarness;
use loft_protocol::{AgentAction, AgentSetup, AgentStep, HarnessStatus, SecretString};
use sha2::{Digest as _, Sha512};
use std::io::{Cursor, Read};
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, Ordering};

/// Only something that never comes takes that long.
const EVER: Duration = Duration::from_secs(120);

/// npm as the test has it, with one Claude Code.
#[derive(Default)]
struct Npm {
    /// The program it has.
    program: Mutex<String>,
    asked: Mutex<Vec<String>>,
    gone: AtomicBool,
    /// While true, no byte of a file arrives.
    holds: Mutex<bool>,
    let_go: Condvar,
}

impl Npm {
    fn hold(&self, on: bool) {
        *lock(&self.holds) = on;
        self.let_go.notify_all();
    }

    fn package(&self) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        let program = lock(&self.program).clone();
        let mut header = tar::Header::new_ustar();
        header.set_size(program.len() as u64);
        header.set_mode(0o755);
        tar.append_data(&mut header, "package/claude", program.as_bytes())
            .unwrap();
        tar.into_inner().unwrap().finish().unwrap()
    }
}

/// The way to it, as the daemon holds one.
struct Way(Arc<Npm>);

/// A file whose bytes come once they are let go.
struct Held(Arc<Npm>, Cursor<Vec<u8>>);

impl Read for Held {
    fn read(&mut self, some: &mut [u8]) -> std::io::Result<usize> {
        let mut holds = lock(&self.0.holds);
        while *holds {
            holds = self.0.let_go.wait(holds).unwrap();
        }
        self.1.read(some)
    }
}

impl Source for Way {
    fn text(&self, address: &str) -> Result<String, String> {
        lock(&self.0.asked).push(address.into());
        if self.0.gone.load(Ordering::SeqCst) {
            return Err("npm can't be reached".into());
        }
        if address.ends_with("/dist-tags") {
            return Ok(r#"{"latest":"2.1.358"}"#.into());
        }
        use base64::Engine as _;
        let sum =
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(self.0.package()));
        Ok(format!(r#"{{"dist":{{"integrity":"sha512-{sum}"}}}}"#))
    }

    fn file(&self, address: &str, _from: u64) -> Result<Body, String> {
        lock(&self.0.asked).push(address.into());
        let bytes = self.0.package();
        Ok(Body {
            from: 0,
            size: bytes.len() as u64,
            bytes: Box::new(Held(self.0.clone(), Cursor::new(bytes))),
        })
    }
}

struct Lab {
    core: Arc<Core>,
    npm: Arc<Npm>,
    dir: tempfile::TempDir,
}

impl Drop for Lab {
    /// A test that fails leaves no thread waiting.
    fn drop(&mut self) {
        self.npm.hold(false);
    }
}

fn claude() -> HarnessId {
    HarnessId(HarnessId::CLAUDE.into())
}

/// Says its version, as each agent does.
const RUNS: &str = "#!/bin/sh\necho '2.1.358 (Claude Code)'\n";

/// A computer without an agent.
fn lab() -> Lab {
    lab_with(|_| {})
}

fn lab_with(change: impl FnOnce(&mut CoreOptions)) -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let npm = Arc::new(Npm::default());
    *lock(&npm.program) = RUNS.into();
    let bin = dir.path().join("bin");
    let user = dir.path().join("user");
    for dir in [&bin, &user] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // The system's own programs, and no agents of whoever runs this.
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let env = [("PATH", path), ("HOME", user.display().to_string())];
    let mut opts = CoreOptions {
        env: Arc::new(env.map(|(k, v)| (k.to_owned(), v)).into()),
        paths: Some(loft_config::Paths::new(dir.path().join("home"))),
        secrets_dir: dir.path().join("secrets"),
        agents: AgentParts {
            source: Some(Arc::new(Way(npm.clone()))),
            computer: Computer {
                system: "linux",
                processor: "x86_64",
                is_musl: false,
                is_old: false,
            },
            ..Default::default()
        },
        ..Default::default()
    };
    change(&mut opts);
    let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
    let core = Core::new(store, vec![Arc::new(FakeHarness)], opts);
    Lab { core, npm, dir }
}

impl Lab {
    /// Claude Code as somebody installed it.
    fn installed(&self, script: &str) {
        loft_config::write_program(&self.dir.path().join("bin/claude"), script).unwrap();
    }

    async fn ask(&self, action: AgentAction) -> CoreResult<Response> {
        let harness = claude();
        let ask = self.core.handle(Request::SetUpAgent { harness, action });
        tokio::time::timeout(EVER, ask).await.unwrap()
    }

    async fn probe(&self) -> HarnessStatus {
        match self.core.probe_harness(&claude()).await {
            Ok(Response::HarnessStatus { status }) => status,
            other => panic!("{other:?}"),
        }
    }

    /// How it stands once that is `enough`.
    async fn until(&self, enough: impl Fn(Option<&AgentStep>) -> bool) -> Option<AgentStep> {
        let mut setups = self.core.agent_setups();
        let step = |all: &[AgentSetup]| all.first().map(|one| one.step.clone());
        let comes = setups.wait_for(|all| enough(step(all).as_ref()));
        let all = tokio::time::timeout(EVER, comes).await.unwrap().unwrap();
        step(&all)
    }

    async fn over(&self) -> Option<AgentStep> {
        self.until(|step| !step.is_some_and(AgentStep::is_busy))
            .await
    }
}

fn failed(reason: &str, signing_in: bool) -> Option<AgentStep> {
    let reason = reason.to_owned();
    Some(AgentStep::Failed { reason, signing_in })
}

const SIGN_IN: AgentAction = AgentAction::SignIn {
    from_elsewhere: false,
};

fn code(text: &str) -> AgentAction {
    let code = SecretString::new(text);
    AgentAction::Code { code }
}

#[tokio::test]
async fn a_press_sets_one_up_and_another_takes_it_away() {
    let lab = lab();
    let before = lab.probe().await;
    assert!(!before.installed && before.can_be_set_up);
    assert!(lock(&lab.npm.asked).is_empty(), "nobody asked for one");

    lab.npm.hold(true);
    lab.ask(AgentAction::SetUp).await.unwrap();
    // Pressed twice, it is one download.
    lab.ask(AgentAction::SetUp).await.unwrap();
    let total = |step: Option<&AgentStep>| matches!(step, Some(AgentStep::Downloading { total, .. }) if *total > 0);
    lab.until(total).await;
    lab.npm.hold(false);
    assert_eq!(lab.over().await, None);
    assert_eq!(lock(&lab.npm.asked).len(), 3);

    let now = lab.probe().await;
    assert!(now.installed && now.is_ours && !now.can_be_set_up);
    assert_eq!(now.version.as_deref(), Some("2.1.358 (Claude Code)"));
    let program = PathBuf::from(now.path.unwrap());
    assert!(program.starts_with(lab.dir.path().join("home/agents/claude")));
    // Chats and terminals find it too, after everything of the person's.
    let found = loft_config::which("claude", &lab.core.env()["PATH"]);
    assert_eq!(found.as_ref(), Some(&program));
    lab.core.update_env(lab.core.opts().env.clone());
    assert!(lab.probe().await.is_ours);

    lab.ask(AgentAction::Remove).await.unwrap();
    let after = lab.probe().await;
    assert!(!after.installed && after.can_be_set_up);
    assert!(!program.exists());
}

#[tokio::test]
async fn an_installed_one_is_left_alone_and_comes_first() {
    let lab = lab();
    lab.ask(AgentAction::SetUp).await.unwrap();
    assert_eq!(lab.over().await, None);
    lab.installed("#!/bin/sh\necho 3.0.0\n");
    lab.core.forget_agent(&claude());
    let status = lab.probe().await;
    assert_eq!(status.version.as_deref(), Some("3.0.0"));
    assert!(!status.is_ours);
    let asked = lock(&lab.npm.asked).len();
    let refused = lab.ask(AgentAction::SetUp).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert_eq!(lock(&lab.npm.asked).len(), asked);
}

/// The one a setting names is the person's own business.
#[tokio::test]
async fn one_the_settings_name_is_not_downloaded() {
    let lab = lab_with(|opts| opts.config.harness.claude.path = "/nowhere/claude".into());
    assert!(!lab.probe().await.can_be_set_up);
}

#[tokio::test]
async fn cancelled_it_is_over_at_once_and_can_begin_again() {
    let lab = lab();
    lab.npm.hold(true);
    lab.ask(AgentAction::SetUp).await.unwrap();
    // The server still sends nothing.
    lab.ask(AgentAction::Cancel).await.unwrap();
    assert!(lab.core.agent_setups().borrow().is_empty());
    lab.ask(AgentAction::SetUp).await.unwrap();
    lab.npm.hold(false);
    assert_eq!(lab.over().await, None);
    assert!(lab.probe().await.installed);
}

#[tokio::test]
async fn what_went_wrong_is_said_until_the_person_has_seen_it() {
    let lab = lab();
    lab.npm.gone.store(true, Ordering::SeqCst);
    lab.ask(AgentAction::SetUp).await.unwrap();
    let said = "It couldn't be downloaded: npm can't be reached.";
    assert_eq!(lab.over().await, failed(said, false));
    lab.ask(AgentAction::Cancel).await.unwrap();
    assert_eq!(lab.over().await, None);

    lab.npm.gone.store(false, Ordering::SeqCst);
    *lock(&lab.npm.program) = "#!/bin/sh\necho 'libc is too old' >&2\nexit 1\n".into();
    lab.ask(AgentAction::SetUp).await.unwrap();
    let said = "It doesn't run on this computer. libc is too old";
    assert_eq!(lab.over().await, failed(said, false));
    assert!(!lab.probe().await.installed);
}

/// The button for a newer version is the same for every agent.
#[tokio::test]
async fn updating_ours_fetches_it_again() {
    let lab = lab();
    lab.ask(AgentAction::SetUp).await.unwrap();
    assert_eq!(lab.over().await, None);
    let harness = claude();
    let update = Request::UpdateHarness { harness };
    let Ok(Response::HarnessStatus { status }) = lab.core.handle(update.clone()).await else {
        panic!("no status");
    };
    assert!(status.is_ours);
    lab.npm.gone.store(true, Ordering::SeqCst);
    let err = lab.core.handle(update).await.unwrap_err();
    assert!(err.message.contains("can't be reached"), "{err:?}");
    assert!(lab.probe().await.installed, "the one before stays");
}

/// As Claude Code does it: a page, and a code to bring back from it.
const SIGNS_IN: &str = r#"#!/bin/sh
[ "$1 $2" = "auth status" ] && exit 1
[ "$1 $2" = "auth login" ] || { echo 1.0.0; exit; }
echo "If the browser didn't open, visit:"
echo "https://claude.example/authorize?state=1"
printf 'Paste code here if prompted > '
read -r code
[ "$code" = "bad" ] && { echo "Login failed" >&2; exit 1; }
[ "$code" = "the code" ] || { echo "Wrong code https://claude.example/x?code=$code" >&2; echo "Login failed" >&2; exit 1; }
mkdir -p "$HOME/.claude" && echo '{}' > "$HOME/.claude/.credentials.json"
"#;

#[tokio::test]
async fn signing_in_shows_the_page_and_takes_the_code() {
    let lab = lab();
    lab.installed(SIGNS_IN);
    let auth = lab.probe().await.auth.unwrap();
    assert!(!auth.signed_in && auth.in_app);
    assert_eq!(
        lab.ask(code("early")).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    for (typed, ends) in [
        ("another", failed("Login failed", true)),
        // (Its first word stands on the line of the question.)
        ("bad", failed("Login failed", true)),
        (" the code ", None),
    ] {
        lab.ask(SIGN_IN).await.unwrap();
        let page = |step: Option<&AgentStep>| {
            matches!(step, Some(AgentStep::SigningIn { page: Some(_), .. }))
        };
        let shown = lab.until(page).await;
        assert_eq!(
            shown,
            Some(AgentStep::SigningIn {
                page: Some("https://claude.example/authorize?state=1".into()),
                code: None,
                takes_code: true,
            })
        );
        for wrong in ["", "  ", "two\nlines", &"x".repeat(5000)] {
            let refused = lab.ask(code(wrong)).await.unwrap_err();
            assert_eq!(refused.code, ErrorCode::BadRequest);
        }
        lab.ask(code(typed)).await.unwrap();
        assert_eq!(lab.over().await, ends);
    }
    assert!(lab.probe().await.auth.unwrap().signed_in);
}

/// Stopped, nothing of the agent's runs on.
#[tokio::test]
async fn a_sign_in_that_is_stopped_ends_with_all_it_started() {
    let lab = lab();
    let pid = lab.dir.path().join("pid");
    lab.installed(&format!(
        "#!/bin/sh\nsleep 600 &\necho $! > '{0}.part' && mv '{0}.part' '{0}'\nwait\n",
        pid.display()
    ));
    lab.ask(SIGN_IN).await.unwrap();
    let started = until(|| std::fs::read_to_string(&pid).ok()).await;
    lab.ask(AgentAction::Cancel).await.unwrap();
    assert!(lab.core.agent_setups().borrow().is_empty());
    until(|| (!runs(started.trim())).then_some(())).await;
}

async fn until<T>(look: impl Fn() -> Option<T>) -> T {
    let comes = async {
        loop {
            if let Some(found) = look() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(EVER, comes).await.unwrap()
}

/// Whether there is such a process that isn't only waiting to be counted.
fn runs(pid: &str) -> bool {
    let ps = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&ps.stdout);
    !state.trim().is_empty() && !state.trim().starts_with('Z')
}

#[tokio::test]
async fn a_sign_in_nobody_finishes_is_given_up() {
    let lab = lab_with(|opts| opts.agents.sign_in_within = Duration::from_millis(1));
    lab.installed("#!/bin/sh\nexec sleep 600\n");
    lab.ask(SIGN_IN).await.unwrap();
    assert_eq!(lab.over().await, failed("It took too long.", true));
}

/// Its chats would lose the program they start again now and then.
#[tokio::test]
async fn one_that_is_at_work_is_not_taken_away() {
    let lab = lab();
    let project = lab.dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let thread = new_thread(&lab.core, &project).await.id;
    let harness = HarnessId(HarnessId::FAKE.into());
    let remove = || Request::SetUpAgent {
        harness: harness.clone(),
        action: AgentAction::Remove,
    };
    lab.core.handle(remove()).await.unwrap();
    let message = Request::SendMessage {
        thread_id: thread.clone(),
        text: "approve".into(),
        attachments: Vec::new(),
    };
    lab.core.handle(message).await.unwrap();
    wait_for(&lab.core, &thread, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let refused = lab.core.handle(remove()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
}

/// npm has no program of these, and nobody could try their sign-in.
#[tokio::test]
async fn an_agent_without_a_way_says_so() {
    let lab = lab();
    for action in [AgentAction::SetUp, SIGN_IN] {
        let harness = HarnessId(HarnessId::KIRO.into());
        let ask = Request::SetUpAgent { harness, action };
        let refused = lab.core.handle(ask).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unsupported);
    }
}
