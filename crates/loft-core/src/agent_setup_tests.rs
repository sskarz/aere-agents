//! Setting up agents and signing in to them, with an npm of the test's own
//! and agents that are shell scripts: what the person sees, and that nothing
//! happens before they say so.

use super::*;
use crate::asks::{Answer, Ask, NoAnswer, Web};
use crate::tests::{handed, new_thread, thread_snapshot, wait_for};
use aere_programs::{Body, Computer, Source};
use loft_harness::fake::FakeHarness;
use loft_protocol::{AgentAction, AgentSetup, AgentStep, HarnessStatus, SecretString};
use sha2::{Digest as _, Sha512};
use std::collections::HashSet;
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
    // Only what the scripts start: whoever runs this may have an agent beside
    // the system's own programs.
    for tool in ["mkdir", "mv", "sleep"] {
        let program = loft_config::which(tool, "/usr/bin:/bin").unwrap();
        std::os::unix::fs::symlink(program, bin.join(tool)).unwrap();
    }
    let env = [
        ("PATH", bin.display().to_string()),
        ("HOME", user.display().to_string()),
    ];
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
        self.ask_of(claude(), action).await
    }

    /// The person signs in to Claude Code, and says who is paid.
    async fn signs_in(&self, way: &str) {
        self.ask(SIGN_IN).await.unwrap();
        let way = way.to_owned();
        self.ask(AgentAction::Pick { way }).await.unwrap();
    }

    async fn ask_of(&self, harness: HarnessId, action: AgentAction) -> CoreResult<Response> {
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

/// What npm said a while ago is no news once it was asked again.
#[tokio::test]
async fn after_an_update_nothing_older_is_offered() {
    let newest = Arc::new(Mutex::new("2.1.359"));
    let says = newest.clone();
    let lab = lab_with(|opts| {
        opts.fetch = Some(Arc::new(move |_| {
            Ok(format!(r#"{{"latest":"{}"}}"#, lock(&says)))
        }));
    });
    lab.ask(AgentAction::SetUp).await.unwrap();
    assert_eq!(lab.over().await, None);
    let offered = lab.probe().await.update.unwrap();
    assert_eq!(offered.version, "2.1.359");
    *lock(&newest) = "2.1.358";
    let harness = claude();
    let update = Request::UpdateHarness { harness };
    let Ok(Response::HarnessStatus { status }) = lab.core.handle(update).await else {
        panic!("no status");
    };
    assert_eq!(status.update, None);
}

/// Nobody is signed in after the engine ended.
#[tokio::test]
async fn a_sign_in_ends_before_the_engine_does() {
    let lab = lab();
    let pid = lab.dir.path().join("pid");
    // It needs a moment to end what it started itself.
    lab.installed(&format!(
        "#!/bin/sh\ntrap 'sleep 0.2; exit 1' TERM\necho $$ > '{0}.part' && mv '{0}.part' '{0}'\nwhile :; do sleep 0.05; done\n",
        pid.display()
    ));
    lab.signs_in("claudeai").await;
    let pid = until(|| std::fs::read_to_string(&pid).ok()).await;
    // (Stopped by the person a moment before.)
    lab.ask(AgentAction::Cancel).await.unwrap();
    lab.core.shutdown().await;
    assert!(!runs(pid.trim()));
}

/// As Claude Code does it: a page, and a code to bring back from it. The page
/// and the question are written at once: the code comes as soon as the page is
/// there.
const SIGNS_IN: &str = r#"#!/bin/sh
[ "$1 $2" = "auth status" ] && exit 1
[ "$1 $2" = "auth login" ] || { echo 1.0.0; exit; }
printf '%s\n%s\n%s' "If the browser didn't open, visit:" \
  "https://claude.example/authorize?state=1" "Paste code here if prompted > "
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
        lab.signs_in("claudeai").await;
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

/// Claude Code is paid by a plan or by use: that is asked first, and nothing is started before.
#[tokio::test]
async fn who_is_paid_for_claude_is_asked_before_the_page_opens() {
    let lab = lab();
    let ran = lab.dir.path().join("ran");
    lab.installed(&format!("#!/bin/sh\necho \"$*\" >> '{}'\n", ran.display()));
    let logins = || {
        let ran = std::fs::read_to_string(&ran).unwrap_or_default();
        let logins = ran.lines().filter(|line| line.contains("login"));
        logins.map(str::to_owned).collect::<Vec<_>>()
    };
    lab.ask(SIGN_IN).await.unwrap();
    let chooses = |step: Option<&AgentStep>| matches!(step, Some(AgentStep::Choosing { .. }));
    let Some(AgentStep::Choosing { ways }) = lab.until(chooses).await else {
        unreachable!()
    };
    let labels: Vec<_> = ways.iter().map(|way| (&*way.label, way.is_first)).collect();
    let wanted = [
        ("Claude subscription", true),
        ("Anthropic Console · API usage billing", false),
    ];
    assert_eq!(labels, wanted);
    // Given up: nothing ran.
    lab.ask(AgentAction::Cancel).await.unwrap();
    assert_eq!(lab.over().await, None);
    assert!(logins().is_empty());
    for (way, runs) in [
        ("claudeai", "auth login"),
        ("console", "auth login --console"),
    ] {
        lab.signs_in(way).await;
        assert_eq!(lab.over().await, None);
        assert_eq!(logins().last().map(String::as_str), Some(runs));
    }
    assert_eq!(logins().len(), 2);
}

/// Its browser is on this computer, which is of no use to a person who isn't:
/// they get a page for theirs, and a code to type there.
#[tokio::test]
async fn codex_is_signed_in_to_from_elsewhere_with_a_code_for_its_page() {
    let lab = lab();
    let script = r#"#!/bin/sh
[ "$*" = "login --device-auth" ] || { echo "It was: $*" >&2; exit 1; }
printf 'Open https://codex.example/device\nand type AB12-CD34E\n'
exec sleep 600
"#;
    loft_config::write_program(&lab.dir.path().join("bin/codex"), script).unwrap();
    let codex = || HarnessId(HarnessId::CODEX.into());
    let sign_in = |from_elsewhere| AgentAction::SignIn { from_elsewhere };
    lab.ask_of(codex(), sign_in(true)).await.unwrap();
    let shown = lab
        .until(|step| {
            !matches!(
                step,
                Some(
                    AgentStep::SigningIn { page: None, .. }
                        | AgentStep::SigningIn { code: None, .. }
                )
            )
        })
        .await;
    assert_eq!(
        shown,
        Some(AgentStep::SigningIn {
            page: Some("https://codex.example/device".into()),
            code: Some("AB12-CD34E".into()),
            takes_code: false,
        })
    );
    // There is none to bring back.
    let refused = lab.ask_of(codex(), code("AB12-CD34E")).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    lab.ask_of(codex(), sign_in(false)).await.unwrap();
    assert_eq!(lab.over().await, failed("It was: login", true));
}

/// Its page shows a code to bring back only where the browser can't answer by itself.
#[tokio::test]
async fn antigravity_is_signed_in_to_from_here_and_from_elsewhere() {
    let lab = lab();
    let script = r#"#!/bin/sh
case "$*" in
    'login') echo 'Open https://google.example/here' ;;
    'login --no-browser') echo 'Open https://google.example/away' ;;
    *) echo "It was: $*" >&2; exit 1 ;;
esac
exec sleep 600
"#;
    loft_config::write_program(&lab.dir.path().join("bin/agy"), script).unwrap();
    let antigravity = || HarnessId(HarnessId::ANTIGRAVITY.into());
    for (from_elsewhere, page) in [
        (false, "https://google.example/here"),
        (true, "https://google.example/away"),
    ] {
        let sign_in = AgentAction::SignIn { from_elsewhere };
        lab.ask_of(antigravity(), sign_in).await.unwrap();
        let shown = lab
            .until(|step| !matches!(step, Some(AgentStep::SigningIn { page: None, .. })))
            .await;
        let wanted = AgentStep::SigningIn {
            page: Some(page.into()),
            code: None,
            takes_code: from_elsewhere,
        };
        assert_eq!(shown, Some(wanted));
        lab.ask_of(antigravity(), AgentAction::Cancel)
            .await
            .unwrap();
        lab.over().await;
    }
}

/// What the engine itself was started with is nobody's business, and a
/// project's own settings don't count when somebody signs in.
#[tokio::test]
async fn it_runs_in_the_persons_environment_and_in_no_project() {
    let lab = lab();
    let script = "#!/bin/sh\n{ pwd; export -p; } > \"$HOME/$1\"\n";
    *lock(&lab.npm.program) = script.into();
    lab.ask(AgentAction::SetUp).await.unwrap();
    assert_eq!(lab.over().await, None);
    lab.signs_in("claudeai").await;
    assert_eq!(lab.over().await, None);
    let said = |name: &str| std::fs::read_to_string(lab.dir.path().join("user").join(name));
    let (started, signed_in) = (said("--version").unwrap(), said("auth").unwrap());
    // (These a shell sets itself.)
    let known = ["PATH", "HOME", "PWD", "OLDPWD", "SHLVL", "_", "NO_COLOR"];
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if !known.contains(&&*name) {
            for said in [&started, &signed_in] {
                assert!(!said.contains(&format!(" {name}=")), "{name}");
            }
        }
    }
    let here = std::env::current_dir().unwrap().canonicalize().unwrap();
    let there = std::path::Path::new(signed_in.lines().next().unwrap()).canonicalize();
    assert_ne!(there.unwrap(), here);
}

/// What an engine that ended left of a download takes up no room for ever.
#[tokio::test]
async fn what_was_left_half_done_is_deleted_at_the_start() {
    let mut left = PathBuf::new();
    let _lab = lab_with(|opts| {
        let agents = opts.paths.as_ref().unwrap().agents_dir();
        left = agents.join("claude/2.0.0.part");
        std::fs::create_dir_all(left.parent().unwrap()).unwrap();
        std::fs::write(&left, "half").unwrap();
    });
    until(|| (!left.exists()).then_some(())).await;
}

/// What was just downloaded is started once. The person doesn't want it any
/// more: it ends, and goes.
#[tokio::test]
async fn a_first_start_that_is_stopped_is_over() {
    let lab = lab();
    let script =
        "#!/bin/sh\necho $$ > \"$HOME/part\" && mv \"$HOME/part\" \"$HOME/pid\"\nexec sleep 600\n";
    *lock(&lab.npm.program) = script.into();
    lab.ask(AgentAction::SetUp).await.unwrap();
    let pid = lab.dir.path().join("user/pid");
    let pid = until(|| std::fs::read_to_string(&pid).ok()).await;
    lab.ask(AgentAction::Cancel).await.unwrap();
    // Half of what it would be given to answer.
    let ends = until(|| (!runs(pid.trim())).then_some(()));
    tokio::time::timeout(EVER / 2, ends).await.unwrap();
    let left = lab.dir.path().join("home/agents/claude/2.1.358");
    until(|| (!left.exists()).then_some(())).await;
}

/// Stopped, or begun again, the agent is gone. What it started stays: that
/// may be the person's browser, with all that is open in it.
#[tokio::test]
async fn a_sign_in_that_is_stopped_ends_the_agent_and_no_browser() {
    let lab = lab();
    let pids = lab.dir.path().join("pids");
    lab.installed(&format!(
        "#!/bin/sh\nsleep 600 &\necho $$ $! > '{0}.part' && mv '{0}.part' '{0}'\nwait\n",
        pids.display()
    ));
    let started = async || {
        let started = until(|| std::fs::read_to_string(&pids).ok()).await;
        std::fs::remove_file(&pids).unwrap();
        let (agent, browser) = started.trim().split_once(' ').unwrap();
        (agent.to_owned(), Browser(browser.to_owned()))
    };
    lab.signs_in("claudeai").await;
    let (first, first_browser) = started().await;
    lab.signs_in("claudeai").await;
    until(|| (!runs(&first)).then_some(())).await;
    let (second, second_browser) = started().await;
    lab.ask(AgentAction::Cancel).await.unwrap();
    assert!(lab.core.agent_setups().borrow().is_empty());
    until(|| (!runs(&second)).then_some(())).await;
    assert!(runs(&first_browser.0) && runs(&second_browser.0));
}

/// The number of one that a test's agent left running.
struct Browser(String);

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill").arg(&self.0).status();
    }
}

/// Signed in is signed in, also while the browser still holds what the agent
/// would have said more on.
#[tokio::test]
async fn a_sign_in_is_over_when_the_agent_is() {
    let lab = lab();
    let pid = lab.dir.path().join("pid");
    lab.installed(&format!(
        "#!/bin/sh\n[ \"$1 $2\" = 'auth login' ] || exit 1\nsleep 600 &\necho $! > '{}'\necho Denied >&2\nread -r ends < \"$HOME/ends\"\nexit $ends\n",
        pid.display()
    ));
    for (ends, is) in [("0\n", None), ("1\n", failed("Denied", true))] {
        std::fs::write(lab.dir.path().join("user/ends"), ends).unwrap();
        lab.signs_in("claudeai").await;
        assert_eq!(lab.over().await, is);
        let browser = Browser(std::fs::read_to_string(&pid).unwrap().trim().to_owned());
        assert!(runs(&browser.0));
    }
}

/// An update that the person takes back is no update, and nothing to say.
#[tokio::test]
async fn an_update_that_is_stopped_says_nothing() {
    let lab = lab();
    lab.ask(AgentAction::SetUp).await.unwrap();
    assert_eq!(lab.over().await, None);
    lab.npm.hold(true);
    // (What is here no longer runs: it is fetched again.)
    let here = lab.probe().await.path.unwrap();
    std::fs::write(here, "#!/bin/sh\nexit 1\n").unwrap();
    let core = lab.core.clone();
    let harness = claude();
    let update = tokio::spawn(async move { core.handle(Request::UpdateHarness { harness }).await });
    let is_fetched = |step: Option<&AgentStep>| matches!(step, Some(AgentStep::Downloading { total, .. }) if *total > 0);
    lab.until(is_fetched).await;
    assert!(
        lab.core.is_busy(),
        "the engine isn't changed for a new one now"
    );
    lab.ask(AgentAction::Cancel).await.unwrap();
    let said = tokio::time::timeout(EVER, update).await.unwrap().unwrap();
    assert_eq!(said.unwrap(), Response::Ok);
    lab.npm.hold(false);
    assert!(!lab.core.is_busy());
}

/// The person installed it in a terminal since the app looked.
#[tokio::test]
async fn one_that_was_installed_meanwhile_is_seen_at_once() {
    let lab = lab();
    assert!(!lab.probe().await.installed);
    lab.installed(SIGNS_IN);
    assert!(!lab.probe().await.installed, "it looks once a minute");
    assert!(lab.ask(AgentAction::SetUp).await.is_err());
    assert!(lab.probe().await.installed);
}

/// Whose account it is, and that there is none, as the agents' own files say.
#[tokio::test]
async fn who_is_signed_in_is_read_where_the_agent_keeps_it() {
    let lab = lab();
    let user = lab.dir.path().join("user");
    let env = HashMap::from([
        ("HOME".to_owned(), user.display().to_string()),
        ("PATH".to_owned(), String::new()),
    ]);
    let auth = |id: &'static str| {
        let env = &env;
        async move { crate::probe_harness_auth(id, std::path::Path::new("/nowhere/agent"), env).await }
    };
    let writes = |name: &str, text: &str| {
        let file = user.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    assert!(!auth(HarnessId::COPILOT).await.unwrap().signed_in);
    let first = "// Managed automatically.\n{\n  \"firstLaunchAt\": \"2026\"\n}\n";
    writes(".copilot/config.json", first);
    assert!(!auth(HarnessId::COPILOT).await.unwrap().signed_in);
    let since = r#"{"loggedInUsers":[{"host":"https://github.com","login":"somebody"}]}"#;
    writes(
        ".copilot/config.json",
        &format!("// Managed automatically.\n{since}"),
    );
    let copilot = auth(HarnessId::COPILOT).await.unwrap();
    assert!(copilot.signed_in);
    assert_eq!(copilot.account.as_deref(), Some("somebody"));
    // Without a sign-in of its own it takes the one of GitHub's program.
    writes(".copilot/config.json", first);
    let hosts = |of: &str| format!("{of}:\n    users:\n        other:\n    user: another\n");
    writes(".config/gh/hosts.yml", &hosts("github.example"));
    assert!(!auth(HarnessId::COPILOT).await.unwrap().signed_in);
    let both = hosts("github.example") + &hosts("github.com");
    writes(".config/gh/hosts.yml", &both);
    let copilot = auth(HarnessId::COPILOT).await.unwrap();
    assert_eq!(copilot.account.as_deref(), Some("another"));

    assert!(!auth(HarnessId::CODEX).await.unwrap().signed_in);
    writes(".codex/config.toml", "model_provider = \"openai\"\n");
    assert!(!auth(HarnessId::CODEX).await.unwrap().signed_in);
    writes(".codex/config.toml", "model_provider = \"mine\"\n");
    assert_eq!(
        auth(HarnessId::CODEX).await,
        None,
        "there is nothing to sign in to"
    );
    let before_openai =
        "model_provider = \"mine\"\n[model_providers.mine]\nrequires_openai_auth = true\n";
    writes(".codex/config.toml", before_openai);
    assert!(!auth(HarnessId::CODEX).await.unwrap().signed_in);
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
    lab.signs_in("claudeai").await;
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

/// One that waits for the next message ends before its program is deleted, one
/// that is in a turn once that is over.
#[tokio::test]
async fn those_that_have_nothing_to_do_end() {
    let (f, thread, ends) = handed().await;
    let (fake, codex) = (HarnessId::FAKE, HarnessId::CODEX);
    let is_open = |ends: &loft_harness::SessionEnds| !ends.commands.is_closed();
    f.core.rest_all(&HarnessId(codex.into())).await;
    ends.emit(loft_harness::HarnessEvent::TurnCompleted {
        status: loft_protocol::TurnStatus::Completed,
        usage: None,
        error: None,
    });
    wait_for(&f.core, &thread.id, |_, turns| {
        turns.iter().all(|turn| turn.status.is_terminal())
    })
    .await;
    f.core.rest_all(&HarnessId(codex.into())).await;
    assert!(is_open(&ends), "that is another one");
    // It is over once the agent is gone.
    let rest = async { f.core.rest_all(&HarnessId(fake.into())).await };
    let agent = async move {
        // (All of it goes at the end.)
        let mut ends = ends;
        let is_over = |told: &_| matches!(told, loft_harness::SessionCommand::Shutdown);
        while !is_over(&ends.commands.recv().await.unwrap()) {}
    };
    tokio::time::timeout(EVER, async { tokio::join!(rest, agent) })
        .await
        .unwrap();
}

/// Nor is one whose turn is over, but not what it started.
#[tokio::test]
async fn one_that_works_in_the_background_is_not_taken_away() {
    let lab = lab();
    let project = lab.dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let thread = new_thread(&lab.core, &project).await.id;
    let message = Request::SendMessage {
        thread_id: thread.clone(),
        text: "bgagents".into(),
        attachments: Vec::new(),
    };
    lab.core.handle(message).await.unwrap();
    wait_for(&lab.core, &thread, |t, turns| {
        !t.waiting_on.is_empty() && turns.iter().all(|turn| turn.status.is_terminal())
    })
    .await;
    let harness = HarnessId(HarnessId::FAKE.into());
    match lab.ask_of(harness, AgentAction::Remove).await {
        Err(refused) => assert_eq!(refused.code, ErrorCode::Conflict),
        // This computer was so slow that they are done.
        Ok(_) => {
            let (now, _, _, _) = thread_snapshot(&lab.core, &thread);
            assert!(now.waiting_on.is_empty());
        }
    }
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

const OPENCODE: &str = HarnessId::OPENCODE;

fn agent(id: &str) -> HarnessId {
    HarnessId(id.into())
}

fn sign_out(account: Option<&str>) -> AgentAction {
    AgentAction::SignOut {
        account: account.map(str::to_owned),
    }
}

#[tokio::test]
async fn signing_out_is_the_agents_own_command() {
    let lab = lab();
    for (id, program, says) in [
        (HarnessId::CLAUDE, "claude", "auth logout"),
        (HarnessId::CODEX, "codex", "logout"),
        (HarnessId::ANTIGRAVITY, "agy", "logout"),
    ] {
        let script = "#!/bin/sh\necho \"$*\" > \"$HOME/said\"\n";
        loft_config::write_program(&lab.dir.path().join("bin").join(program), script).unwrap();
        lab.ask_of(agent(id), sign_out(None)).await.unwrap();
        assert_eq!(lab.over().await, None);
        let said = std::fs::read_to_string(lab.dir.path().join("user/said")).unwrap();
        assert_eq!(said.trim(), says);
    }
    lab.installed("#!/bin/sh\necho 'It is locked' >&2\nexit 1\n");
    lab.ask(sign_out(None)).await.unwrap();
    assert_eq!(lab.over().await, failed("It is locked", false));
}

/// Copilot takes it only over the line that chats use.
#[tokio::test]
async fn copilot_is_asked_to_sign_out() {
    let lab = lab();
    let program = lab.dir.path().join("bin/copilot");
    let script = |answer: &str| {
        format!(
            "#!/bin/sh\n[ \"$*\" = '--acp --stdio' ] || exit 1\nread -r hello\n\
             echo 'a word before'\necho '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}'\n\
             read -r ask\ncase \"$ask\" in *'\"logout\"'*) ;; *) exit 1 ;; esac\n\
             echo '{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"theirs\"}}'\n\
             echo '{{\"jsonrpc\":\"2.0\",\"id\":2,{answer}}}'\nread -r nothing\n"
        )
    };
    let copilot = || agent(HarnessId::COPILOT);
    loft_config::write_program(&program, script("\"result\":{}")).unwrap();
    lab.ask_of(copilot(), sign_out(None)).await.unwrap();
    assert_eq!(lab.over().await, None);
    loft_config::write_program(&program, script("\"error\":{\"message\":\"No way\"}")).unwrap();
    lab.ask_of(copilot(), sign_out(None)).await.unwrap();
    assert_eq!(lab.over().await, failed("No way", false));
    loft_config::write_program(&program, "#!/bin/sh\n").unwrap();
    lab.ask_of(copilot(), sign_out(None)).await.unwrap();
    assert_eq!(lab.over().await, failed("It didn't answer.", false));
}

/// OpenCode's service, as the test has it: what it has been asked, and how it
/// answers.
#[derive(Default)]
struct Serves {
    asked: Mutex<Vec<String>>,
    signed_in: AtomicBool,
    /// How often it says that the person isn't done.
    waits: std::sync::atomic::AtomicUsize,
    fails: AtomicBool,
    is_old: AtomicBool,
    pass: Mutex<HashSet<String>>,
}

impl Web for Serves {
    fn ask(&self, ask: &Ask) -> Result<Answer, NoAnswer> {
        let path = ask.address.strip_prefix("http://127.0.0.1:4096/api/");
        let path = path.expect("it is asked on this computer alone");
        assert!(ask.is_here());
        let body = ask.body.as_ref().map(|body| body.expose().to_owned());
        lock(&self.asked).push(format!(
            "{} {path} {}",
            ask.method,
            body.unwrap_or_default()
        ));
        for (name, value) in &ask.headers {
            assert_eq!(*name, "authorization");
            lock(&self.pass).insert(value.expose().to_owned());
        }
        let on = |flag: &AtomicBool| flag.load(Ordering::SeqCst);
        if on(&self.is_old) {
            let body = b"<html>".to_vec();
            return Ok(Answer { status: 200, body });
        }
        let connections = match on(&self.signed_in) {
            true => serde_json::json!([{"id": "cred_1", "type": "credential", "method": "oauth",
                "label": "ada@example.com"}]),
            false => serde_json::json!([]),
        };
        let data = match (ask.method, path) {
            ("GET", "integration") => serde_json::json!([
                {"id": "openai", "name": "OpenAI", "connections": connections, "methods": [
                    {"id": "browser", "type": "oauth", "label": "ChatGPT"},
                    {"id": "device", "type": "oauth", "label": "ChatGPT, with a code"},
                ]}
            ]),
            ("POST", "integration/openai/connect/oauth") => serde_json::json!({
                "attemptID": "att_1", "url": "https://auth.example/start", "mode": "code",
                "instructions": "Enter code: ABCD-1234",
            }),
            ("GET", "integration/openai/connect/oauth/att_1") => {
                let left = &self.waits;
                let less = |left: usize| left.checked_sub(1);
                if left
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, less)
                    .is_ok()
                {
                    serde_json::json!({"status": "pending"})
                } else if on(&self.fails) {
                    serde_json::json!({"status": "failed", "message": "Not\u{7} today."})
                } else {
                    self.signed_in.store(true, Ordering::SeqCst);
                    serde_json::json!({"status": "complete"})
                }
            }
            ("POST", "integration/openai/connect/oauth/att_1/complete") => {
                self.waits.store(0, Ordering::SeqCst);
                serde_json::Value::Null
            }
            ("DELETE", "credential/cred_1") => {
                self.signed_in.store(false, Ordering::SeqCst);
                let body = Vec::new();
                return Ok(Answer { status: 204, body });
            }
            other => panic!("{other:?}"),
        };
        let body = serde_json::json!({ "data": data }).to_string().into();
        Ok(Answer { status: 200, body })
    }
}

/// It says where it listens and that it runs, and stays until it is ended.
const SERVES_SCRIPT: &str = "#!/bin/sh\n\
    [ \"$*\" = 'serve --hostname 127.0.0.1 --port 0' ] || exit 1\n\
    [ ${#OPENCODE_SERVER_PASSWORD} -ge 40 ] || exit 1\n\
    echo $$ > \"$HOME/pid.new\"; mv \"$HOME/pid.new\" \"$HOME/pid\"\n\
    echo 'opencode server listening on http://127.0.0.1:4096'\n\
    exec sleep 600\n";

fn opencode_lab(serves: &Arc<Serves>) -> Lab {
    let lab = lab_with(|opts| opts.web = Some(serves.clone()));
    let program = lab.dir.path().join("bin/opencode");
    loft_config::write_program(&program, SERVES_SCRIPT).unwrap();
    lab
}

impl Lab {
    async fn accounts(&self) -> CoreResult<Vec<loft_protocol::AgentAccount>> {
        let harness = agent(OPENCODE);
        let ask = self.core.handle(Request::AgentAccounts { harness });
        match tokio::time::timeout(EVER, ask).await.unwrap()? {
            Response::AgentAccounts { accounts } => Ok(accounts),
            other => panic!("{other:?}"),
        }
    }

    /// The service that was started last is gone.
    async fn has_ended(&self) {
        let file = self.dir.path().join("user/pid");
        let pid = std::fs::read_to_string(&file).unwrap();
        until(|| (!runs(pid.trim())).then_some(())).await;
    }
}

#[tokio::test]
async fn opencode_is_signed_in_to_with_what_the_person_picks() {
    let serves = Arc::new(Serves::default());
    serves.waits.store(usize::MAX, Ordering::SeqCst);
    let lab = opencode_lab(&serves);
    assert!(lab.accounts().await.unwrap().is_empty());
    lab.has_ended().await;
    lab.ask_of(agent(OPENCODE), SIGN_IN).await.unwrap();
    let chooses = |step: Option<&AgentStep>| matches!(step, Some(AgentStep::Choosing { .. }));
    let Some(AgentStep::Choosing { ways }) = lab.until(chooses).await else {
        unreachable!()
    };
    let ways: Vec<_> = ways.into_iter().map(|way| (way.id, way.label)).collect();
    assert_eq!(ways, [("openai/browser".into(), "OpenAI · ChatGPT".into())]);
    // What nobody offered leads nowhere.
    for way in ["openai/../credential", "openai/browser"] {
        let way = way.to_owned();
        let pick = || AgentAction::Pick { way: way.clone() };
        // (Until the one before was heard.)
        let heard = async {
            while lab.ask_of(agent(OPENCODE), pick()).await.is_err() {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(EVER, heard).await.unwrap();
    }
    let shows =
        |step: Option<&AgentStep>| matches!(step, Some(AgentStep::SigningIn { page: Some(_), .. }));
    let shown = AgentStep::SigningIn {
        page: Some("https://auth.example/start".into()),
        code: Some("ABCD-1234".into()),
        takes_code: true,
    };
    assert_eq!(lab.until(shows).await, Some(shown));
    lab.ask_of(agent(OPENCODE), code("from the page"))
        .await
        .unwrap();
    assert_eq!(lab.over().await, None);
    lab.has_ended().await;

    let accounts = lab.accounts().await.unwrap();
    assert_eq!(accounts[0].label.as_deref(), Some("ada@example.com"));
    let account = accounts[0].id.clone();
    lab.ask_of(agent(OPENCODE), sign_out(Some(&account)))
        .await
        .unwrap();
    assert_eq!(lab.over().await, None);
    assert!(lab.accounts().await.unwrap().is_empty());
    lab.has_ended().await;

    let asked = lock(&serves.asked).clone();
    let begins = r#"POST integration/openai/connect/oauth {"methodID":"browser"}"#;
    assert!(asked.iter().any(|ask| ask == begins), "{asked:?}");
    let code = r#"complete {"code":"from the page"}"#;
    assert!(asked.iter().any(|ask| ask.ends_with(code)), "{asked:?}");
    assert!(!asked.iter().any(|ask| ask.starts_with("GET credential")));
    // Each time another password: three looks, a sign-in and a sign-out.
    assert_eq!(lock(&serves.pass).len(), 5);
}

#[tokio::test]
async fn a_way_that_led_nowhere_makes_room_for_the_next() {
    let serves = Arc::new(Serves::default());
    serves.fails.store(true, Ordering::SeqCst);
    let lab = opencode_lab(&serves);
    for way in ["openai/browser", "openai/device", "openai/browser"] {
        lab.ask_of(agent(OPENCODE), SIGN_IN).await.unwrap();
        let offers = |step: Option<&AgentStep>| match step {
            Some(AgentStep::Choosing { ways }) => ways[0].id == way,
            _ => false,
        };
        lab.until(offers).await;
        let way = way.to_owned();
        lab.ask_of(agent(OPENCODE), AgentAction::Pick { way })
            .await
            .unwrap();
        assert_eq!(lab.over().await, failed("Not today.", true));
    }
}

#[tokio::test]
async fn an_opencode_without_such_a_service_is_too_old() {
    let serves = Arc::new(Serves::default());
    serves.is_old.store(true, Ordering::SeqCst);
    let lab = opencode_lab(&serves);
    lab.ask_of(agent(OPENCODE), SIGN_IN).await.unwrap();
    let old = "This OpenCode is too old to sign in from Aere. Update OpenCode, then try again.";
    assert_eq!(lab.over().await, failed(old, true));
    lab.has_ended().await;
    let program = lab.dir.path().join("bin/opencode");
    loft_config::write_program(&program, "#!/bin/sh\necho no such command\n").unwrap();
    let why = lab.accounts().await.unwrap_err();
    assert!(why.message.contains("didn't start"), "{why:?}");
}

#[tokio::test]
async fn cancelled_opencodes_service_ends() {
    let serves = Arc::new(Serves::default());
    let lab = opencode_lab(&serves);
    lab.ask_of(agent(OPENCODE), SIGN_IN).await.unwrap();
    let chooses = |step: Option<&AgentStep>| matches!(step, Some(AgentStep::Choosing { .. }));
    lab.until(chooses).await;
    lab.ask_of(agent(OPENCODE), AgentAction::Cancel)
        .await
        .unwrap();
    assert_eq!(lab.over().await, None);
    lab.has_ended().await;
    let way = "openai/browser".to_owned();
    let late = lab.ask_of(agent(OPENCODE), AgentAction::Pick { way }).await;
    assert_eq!(late.unwrap_err().code, ErrorCode::Conflict);
}

/// Nothing is signed out that nobody named.
#[tokio::test]
async fn what_cannot_be_signed_out_of_is_said() {
    let serves = Arc::new(Serves::default());
    let lab = opencode_lab(&serves);
    let no = lab
        .ask_of(agent(OPENCODE), sign_out(None))
        .await
        .unwrap_err();
    assert_eq!(no.code, ErrorCode::Unsupported);
    lab.ask_of(agent(OPENCODE), sign_out(Some("../integration")))
        .await
        .unwrap();
    assert_eq!(
        lab.over().await,
        failed("OpenCode's answer made no sense.", false)
    );
    assert!(lock(&serves.asked).is_empty());
}

/// Its folder is there as soon as it ran once: that says nothing.
#[tokio::test]
async fn antigravity_says_itself_whether_somebody_is_signed_in() {
    let lab = lab();
    let program = lab.dir.path().join("bin/agy");
    std::fs::create_dir_all(lab.dir.path().join("user/.gemini/antigravity-cli")).unwrap();
    for (says, is) in [
        ("echo 'not signed in' >&2; exit 1", Some((false, None))),
        (
            "echo 'Signed in as ada@example.com.'",
            Some((true, Some("ada@example.com"))),
        ),
        ("echo 'Signed in.'", Some((true, None))),
        ("echo 'unknown command' >&2; exit 2", None),
    ] {
        let script = format!("#!/bin/sh\ncase \"$*\" in 'login --status') {says} ;; esac\n");
        loft_config::write_program(&program, script).unwrap();
        lab.core.forget_agent(&agent(HarnessId::ANTIGRAVITY));
        let probe = lab.core.probe_harness(&agent(HarnessId::ANTIGRAVITY)).await;
        let Ok(Response::HarnessStatus { status }) = probe else {
            panic!("{probe:?}")
        };
        let auth = status.auth;
        assert!(auth.as_ref().is_none_or(|auth| auth.in_app));
        let auth = auth
            .as_ref()
            .map(|auth| (auth.signed_in, auth.account.as_deref()));
        assert_eq!(auth, is, "{says}");
    }
}
