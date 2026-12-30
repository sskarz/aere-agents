//! Signing agents in again from a phone, with agents that are shell scripts: what a phone may do, and what it may not.

use super::*;
use crate::CoreOptions;
use crate::asks::{Answer, Ask, NoAnswer, Web};
use crate::tests::{thread_snapshot, wait_for};
use loft_harness::{Harness, HarnessEvent, SessionCommand, SessionConfig, SessionHandle};
use loft_protocol::{
    AgentAccount, AgentAction, KeyService, Pay, Request, Response, ThreadId, ThreadStatus,
    TurnStatus,
};
use loft_store::Store;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Only something that never comes takes that long.
const EVER: Duration = Duration::from_secs(120);
const PHONE: &str = "phone";
const ADA: &str = "ada@example.com";

/// Whose it is stands in a file; the code that its page gives is the account. `slow`: it needs a moment to say whose it is.
const CLAUDE: &str = r#"#!/bin/sh
echo "$* browser=$BROWSER" >> "$HOME/ran"
case "$1 $2" in
"auth status")
  [ -e "$HOME/slow" ] && { echo > "$HOME/asked"; while [ -e "$HOME/slow" ]; do sleep 0.02; done; }
  [ -e "$HOME/silent" ] && exit 1
  [ -e "$HOME/claude" ] || { echo '{"loggedIn": false}'; exit 1; }
  read -r who < "$HOME/claude"; ends=null
  [ -e "$HOME/ends" ] && read -r ends < "$HOME/ends"
  echo "{\"loggedIn\": true, \"authMethod\": \"claude.ai\", \"email\": \"$who\", \"loginExpiresAt\": $ends}" ;;
"auth login")
  page=https://claude.ai/oauth/authorize?state=1
  [ -e "$HOME/page" ] && read -r page < "$HOME/page"
  [ "$page" = none ] && exec sleep 600
  printf '%s\n%s\n%s' "If the browser didn't open, visit:" "$page" "Paste code here if prompted > "
  while read -r code; do
    case "$code" in
    *@*) echo "$code" > "$HOME/claude"; [ -e "$HOME/stays" ] && exec sleep 600; echo "Login successful."; exit 0 ;;
    ends) echo "Error: invalid_grant" >&2; exit 1 ;;
    esac
    printf '%s\n%s' "Invalid code. Copy all of it." "Paste code here if prompted > "
  done ;;
"auth logout") [ -e "$HOME/keeps" ] && exit 1; rm -f "$HOME/claude" ;;
*) echo 2.1.358 ;;
esac
"#;

const CODEX: &str = r#"#!/bin/sh
echo "codex $*" >> "$HOME/ran"
case "$*" in
"login --device-auth")
  printf 'Open https://auth.openai.com/codex/device\nand type AB12-CD34E\n'
  while [ ! -e "$HOME/there" ]; do sleep 0.02; done
  mv "$HOME/there" "$HOME/codex" ;;
logout) rm -f "$HOME/codex" ;;
*) echo 0.180.0 ;;
esac
"#;

const ANTIGRAVITY: &str = r#"#!/bin/sh
case "$*" in
"login --status") [ -e "$HOME/agy" ] && echo Signed in. || { echo not signed in >&2; exit 1; } ;;
"login --no-browser")
  printf '%s\n' "Open https://accounts.google.com/o/oauth2/auth?a=1 and paste the code:"
  read -r code
  [ "$code" = good ] || { echo "oauth2: cannot fetch token" >&2; exit 1; }
  echo > "$HOME/agy" ;;
logout) rm -f "$HOME/agy" ;;
*) echo 1.5.14 ;;
esac
"#;

struct Agent(&'static str);

impl Harness for Agent {
    fn id(&self) -> HarnessId {
        agent(self.0)
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        Default::default()
    }

    /// As Codex, whose account its own service knows.
    fn accounts(
        &self,
        env: &HashMap<String, String>,
        _: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<AgentAccount>>> {
        assert_eq!(self.0, HarnessId::CODEX, "it has another way");
        let whose = std::fs::read_to_string(Path::new(&env["HOME"]).join("codex")).ok();
        let state = match &whose {
            _ if Path::new(&env["HOME"]).join("unused").exists() => AccountState::Other,
            Some(_) => AccountState::SignedIn,
            None => AccountState::SignedOut,
        };
        Ok(Some(vec![AgentAccount {
            id: "chatgpt".into(),
            name: "ChatGPT plan".into(),
            label: whose.map(|whose| whose.trim().to_owned()),
            state,
        }]))
    }

    fn open_session(&self, _: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, mut ends) = SessionHandle::pair();
        tokio::spawn(async move {
            ends.emit(HarnessEvent::SessionReady {
                native_session_id: "native".into(),
                model: None,
                slash_commands: vec![],
                models: vec![],
            });
            while let Some(command) = ends.commands.recv().await {
                let SessionCommand::StartTurn(input) = command else {
                    continue;
                };
                ends.emit(HarnessEvent::TurnStarted);
                if input.text.contains("by its key") {
                    ends.emit(HarnessEvent::Pays(Some(Pay::api_key())));
                }
                let is_refused = input.text.contains("refused");
                if is_refused {
                    ends.emit(HarnessEvent::SignedOut);
                }
                ends.emit(HarnessEvent::TurnCompleted {
                    status: match is_refused {
                        true => TurnStatus::Failed,
                        false => TurnStatus::Completed,
                    },
                    usage: None,
                    error: is_refused.then(|| "OAuth token has expired".into()),
                });
            }
        });
        Ok(handle)
    }
}

fn agent(id: &str) -> HarnessId {
    HarnessId(id.into())
}

struct Lab {
    core: Arc<Core>,
    dir: tempfile::TempDir,
    change: fn(&mut CoreOptions),
}

fn lab() -> Lab {
    lab_with(|_| {})
}

fn lab_with(change: fn(&mut CoreOptions)) -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let (bin, user) = (dir.path().join("bin"), dir.path().join("user"));
    let private = loft_config::Paths::new(dir.path().join("home")).private_dir();
    for dir in [&bin, &user, &private] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for tool in ["mv", "rm", "sleep"] {
        let program = loft_config::which(tool, "/usr/bin:/bin").unwrap();
        std::os::unix::fs::symlink(program, bin.join(tool)).unwrap();
    }
    for (name, script) in [("claude", CLAUDE), ("codex", CODEX), ("agy", ANTIGRAVITY)] {
        loft_config::write_program(&bin.join(name), script).unwrap();
    }
    let core = core(&dir, change);
    Lab { core, dir, change }
}

fn core(dir: &tempfile::TempDir, change: fn(&mut CoreOptions)) -> Arc<Core> {
    let env = [("PATH", "bin"), ("HOME", "user")];
    let env = env.map(|(k, v)| (k.to_owned(), dir.path().join(v).display().to_string()));
    let mut options = CoreOptions {
        env: Arc::new(env.into()),
        paths: Some(loft_config::Paths::new(dir.path().join("home"))),
        secrets_dir: dir.path().join("secrets"),
        ..Default::default()
    };
    change(&mut options);
    let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
    let agents = KNOWN.map(|id| Arc::new(Agent(id)) as Arc<dyn Harness>);
    Core::new(store, agents.into(), options)
}

impl Lab {
    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join("user").join(name)
    }

    fn put(&self, name: &str, text: &str) {
        // (An agent mustn't read half of it.)
        let part = self.file(&format!("{name}.part"));
        std::fs::write(&part, format!("{text}\n")).unwrap();
        std::fs::rename(part, self.file(name)).unwrap();
    }

    fn remove(&self, name: &str) {
        let _ = std::fs::remove_file(self.file(name));
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.file(name)).unwrap_or_default()
    }

    /// As it was written down.
    fn kept(&self) -> String {
        let private = loft_config::Paths::new(self.dir.path().join("home")).private_dir();
        std::fs::read_to_string(private.join("sign-ins.json")).unwrap_or_default()
    }

    /// The engine is started again.
    async fn again(&mut self) {
        self.core.shutdown().await;
        self.core = core(&self.dir, self.change);
    }

    fn offers(&self) -> Vec<(String, bool)> {
        let offers = self.core.sign_in_offers().into_iter();
        offers
            .map(|one| (one.agent, one.ends_at.is_some()))
            .collect()
    }

    /// A phone came, and the agents were asked.
    async fn look(&self) {
        // (As after an hour.)
        self.core.sign_ins_afar.state().looked.clear();
        self.core.look_at_sign_ins();
        self.comes(|| (!self.core.sign_ins_afar.state().is_looking).then_some(()))
            .await;
    }

    async fn comes<T>(&self, look: impl Fn() -> Option<T>) -> T {
        let comes = async {
            loop {
                if let Some(found) = look() {
                    return found;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(EVER, comes).await.unwrap()
    }

    /// Signed in to Claude Code as Ada, seen by a phone, and out again.
    async fn was_adas(&self) {
        self.put("claude", ADA);
        self.look().await;
        self.remove("claude");
        self.out(HarnessId::CLAUDE).await;
    }

    /// It says itself that nobody is signed in to it.
    async fn out(&self, id: &str) {
        self.core.forget_agent(&agent(id));
        let harness = agent(id);
        self.core
            .handle(Request::ProbeHarness { harness })
            .await
            .unwrap();
    }

    fn start(&self, phone: &str, id: &str) -> Result<Id, String> {
        let run = Id::new();
        let start = SignInAsk::Start { agent: id.into() };
        self.core.sign_in_from_afar(phone, run, start)?;
        Ok(run)
    }

    fn code(&self, run: Id, code: &str) -> Result<(), String> {
        let code = SignInAsk::Code { code: code.into() };
        self.core.sign_in_from_afar(PHONE, run, code)
    }

    fn step(&self, phone: &str, run: Id) -> Option<SignInStep> {
        let all = self.core.sign_ins_of(phone).into_iter();
        all.filter(|one| one.run == run).map(|one| one.step).next()
    }

    async fn until(&self, run: Id, is: impl Fn(&SignInStep) -> bool) -> SignInStep {
        self.comes(|| self.step(PHONE, run).filter(&is)).await
    }

    /// The person begins it here.
    async fn sign_in_here(&self) {
        let action = AgentAction::SignIn {
            from_elsewhere: false,
        };
        self.does(action).await.unwrap();
        let way = "claudeai".to_owned();
        self.does(AgentAction::Pick { way }).await.unwrap();
    }

    async fn does(&self, action: AgentAction) -> Result<Response, loft_protocol::ErrorBody> {
        let harness = agent(HarnessId::CLAUDE);
        self.core
            .handle(Request::SetUpAgent { harness, action })
            .await
    }

    async fn page(&self, run: Id) -> SignInPage {
        let is = |step: &SignInStep| matches!(step, SignInStep::Page { .. }) || step.is_over();
        match self.until(run, is).await {
            SignInStep::Page { page } => page,
            other => panic!("{}", words(&other)),
        }
    }

    /// The end of one whose page gave `code`.
    async fn ends(&self, run: Id, code: &str) -> String {
        self.page(run).await;
        self.code(run, code).unwrap();
        words(&self.until(run, SignInStep::is_over).await)
    }

    fn is_free(&self) -> bool {
        self.core.agent_setups().borrow().is_empty()
    }

    async fn says(&self, id: &str, text: &str) -> (ThreadId, Option<String>) {
        let folder = self.dir.path().join("project");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.display().to_string();
        let added = self.core.handle(Request::AddProject { path, name: None });
        let Response::Project { project } = added.await.unwrap() else {
            panic!()
        };
        let made = self.core.handle(Request::CreateThread {
            project_id: project.id,
            harness: agent(id),
            title: None,
        });
        let Response::Thread { thread } = made.await.unwrap() else {
            panic!()
        };
        let error = self.says_on(&thread.id, text).await;
        (thread.id, error)
    }

    /// One more message there.
    async fn says_on(&self, chat: &ThreadId, text: &str) -> Option<String> {
        let had = thread_snapshot(&self.core, chat).1.len();
        let message = Request::SendMessage {
            thread_id: chat.clone(),
            text: text.into(),
            attachments: Vec::new(),
        };
        self.core.handle(message).await.unwrap();
        wait_for(&self.core, chat, |thread, turns| {
            thread.status != ThreadStatus::Running
                && turns.len() > had
                && turns.iter().all(|turn| turn.status.is_terminal())
        })
        .await;
        let turns = thread_snapshot(&self.core, chat).1;
        turns[had].error.clone()
    }
}

fn words(step: &SignInStep) -> String {
    let step = serde_json::to_value(step).unwrap();
    step.to_string()
}

fn failed(why: &str) -> String {
    json!({ "failed": { "_0": why } }).to_string()
}

fn done(account: Option<&str>) -> String {
    match account {
        Some(account) => json!({ "done": { "account": account } }).to_string(),
        None => json!({ "done": {} }).to_string(),
    }
}

#[tokio::test]
async fn an_agent_is_signed_in_again_with_the_code_that_its_page_gives() {
    let lab = lab();
    lab.was_adas().await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    let run = lab.start(PHONE, "claude").unwrap();
    // (The press came twice.)
    let again = SignInAsk::Start {
        agent: "claude".into(),
    };
    lab.core.sign_in_from_afar(PHONE, run, again).unwrap();
    let page = lab.page(run).await;
    assert_eq!(page.address, "https://claude.ai/oauth/authorize?state=1");
    assert!(page.takes_code && page.code.is_none() && page.said.is_none());
    // Whoever sits here sees that it is being signed in, and no page.
    let step = AgentStep::SigningIn {
        page: None,
        code: None,
        takes_code: false,
    };
    assert_eq!(lab.core.agent_setups().borrow()[0].step, step);
    for wrong in ["", " \n", "two\nlines", &"x".repeat(5000)] {
        assert!(lab.code(run, wrong).is_err());
    }
    // It wants another one.
    lab.code(run, "half").unwrap();
    let said = |step: &SignInStep| matches!(step, SignInStep::Page { page } if page.said.is_some());
    let SignInStep::Page { page } = lab.until(run, said).await else {
        unreachable!()
    };
    assert_eq!(page.said.as_deref(), Some("Invalid code. Copy all of it."));
    assert_eq!(lab.ends(run, &format!(" {ADA} ")).await, done(Some(ADA)));
    assert_eq!(lab.offers(), []);
    assert!(lab.is_free());
    // No browser opened here, and what was typed stands nowhere.
    let ran = lab.read("ran");
    assert!(ran.contains("auth login browser=/usr/bin/true"), "{ran}");
    let kept = lab.kept();
    assert!(
        !kept.contains(ADA) && kept.contains("ad…@example.com"),
        "{kept}"
    );
    assert!(!kept.contains("half") && !kept.contains("oauth"), "{kept}");
    // It is over.
    assert_eq!(lab.code(run, "more"), Err(IS_OVER.into()));
}

#[tokio::test]
async fn another_account_is_signed_out_again() {
    let mut lab = lab();
    lab.was_adas().await;
    let run = lab.start(PHONE, "claude").unwrap();
    let other = json!({ "otherAccount": { "was": "ad…@example.com", "now": "eve@example.com" } });
    assert_eq!(lab.ends(run, "eve@example.com").await, other.to_string());
    assert_eq!(lab.read("claude"), "");
    assert_eq!(lab.offers(), [("claude".into(), false)]);

    // It can't be: that is said, and looked at again when a phone comes.
    lab.put("keeps", "");
    let run = lab.start(PHONE, "claude").unwrap();
    let ends = lab.ends(run, "eve@example.com").await;
    assert!(ends.contains("Sign it out on that computer."), "{ends}");
    lab.remove("keeps");
    lab.again().await;
    lab.look().await;
    assert_eq!(lab.read("claude"), "");
    assert_eq!(lab.offers(), [("claude".into(), false)]);

    // Written another way it is the same one.
    let run = lab.start(PHONE, "claude").unwrap();
    let ends = lab.ends(run, "Ada@Example.com").await;
    assert_eq!(ends, done(Some("Ada@Example.com")));
}

#[tokio::test]
async fn whose_it_is_is_known_from_a_sign_in_here_on() {
    let lab = lab();
    // It never said whose it is: nothing could be compared.
    lab.core
        .sign_ins_afar
        .signed_in_here(&agent(HarnessId::CLAUDE));
    lab.core.sign_ins_afar.refused(&agent(HarnessId::CLAUDE));
    assert_eq!(lab.offers(), []);
    // Signed in here, with no phone about.
    lab.sign_in_here().await;
    let code = SecretString::new(ADA);
    // (Until its page is there it takes none.)
    while lab
        .does(AgentAction::Code { code: code.clone() })
        .await
        .is_err()
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    lab.comes(|| lab.is_free().then_some(())).await;
    lab.remove("claude");
    lab.says("claude", "refused").await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    let run = lab.start(PHONE, "claude").unwrap();
    let ends = lab.ends(run, "eve@example.com").await;
    assert!(ends.contains("otherAccount"), "{ends}");
    // That one isn't told again once the next begins.
    let next = lab.start(PHONE, "claude").unwrap();
    assert!(lab.step(PHONE, run).is_none() && lab.step(PHONE, next).is_some());
}

/// Nobody saw how the phone's ended, and no phone is there any more.
#[tokio::test]
async fn a_wrong_account_goes_without_a_phone_too() {
    let mut lab = lab();
    lab.was_adas().await;
    // The person takes over here, and gives it up: the phone's agent had got in.
    let run = lab.start(PHONE, "claude").unwrap();
    lab.page(run).await;
    lab.sign_in_here().await;
    lab.until(run, SignInStep::is_over).await;
    lab.put("claude", "eve@example.com");
    lab.does(AgentAction::Cancel).await.unwrap();
    lab.comes(|| lab.read("claude").is_empty().then_some(()))
        .await;
    lab.comes(|| lab.is_free().then_some(())).await;

    // The engine is killed while the page is open. (One that is stopped looks before it ends.)
    let run = lab.start(PHONE, "claude").unwrap();
    lab.page(run).await;
    let left = lab.kept();
    lab.again().await;
    let paths = loft_config::Paths::new(lab.dir.path().join("home"));
    std::fs::write(paths.private_dir().join("sign-ins.json"), left).unwrap();
    lab.put("claude", "eve@example.com");
    lab.core.look_at_left_sign_ins();
    lab.comes(|| lab.read("claude").is_empty().then_some(()))
        .await;
    lab.comes(|| lab.is_free().then_some(())).await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
}

/// Its account is still named here, but its service doesn't take it any more.
#[tokio::test]
async fn one_that_refused_a_message_is_still_out_when_a_sign_in_is_given_up() {
    let lab = lab();
    lab.put("claude", ADA);
    lab.look().await;
    lab.says("claude", "refused").await;
    let run = lab.start(PHONE, "claude").unwrap();
    lab.page(run).await;
    lab.core
        .sign_in_from_afar(PHONE, run, SignInAsk::Stop {})
        .unwrap();
    let claude = agent(HarnessId::CLAUDE);
    lab.comes(|| (!lab.core.sign_ins_afar.is_unchecked(&claude)).then_some(()))
        .await;
    lab.comes(|| lab.is_free().then_some(())).await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
}

/// What runs since before then is on the account before.
#[tokio::test]
async fn whoever_signs_in_or_out_changes_who_pays() {
    let lab = lab();
    lab.was_adas().await;
    let claude = agent(HarnessId::CLAUDE);
    let is_former = |began| lab.core.plan_use.is_on_former(&claude, began);
    let began = Instant::now();
    let run = lab.start(PHONE, "claude").unwrap();
    assert!(!is_former(began));
    assert_eq!(lab.ends(run, ADA).await, done(Some(ADA)));
    assert!(is_former(began));

    let began = Instant::now();
    let out = AgentAction::SignOut { account: None };
    lab.does(out).await.unwrap();
    lab.comes(|| lab.is_free().then_some(())).await;
    assert!(is_former(began));

    let began = Instant::now();
    lab.sign_in_here().await;
    let code = SecretString::new(ADA);
    while lab
        .does(AgentAction::Code { code: code.clone() })
        .await
        .is_err()
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    lab.comes(|| lab.is_free().then_some(())).await;
    assert!(is_former(began) && !is_former(Instant::now()));
}

#[tokio::test]
async fn only_a_chat_on_the_account_tells_whether_it_is_signed_in() {
    let lab = lab();
    lab.put("claude", ADA);
    lab.look().await;
    let (chat, _) = lab.says("claude", "hello").await;
    let claude = agent(HarnessId::CLAUDE);
    // Its session goes on with the account before.
    lab.core.plan_use.other_pays(&claude);
    let error = lab.says_on(&chat, "refused").await;
    assert_eq!(error.as_deref(), Some("OAuth token has expired"));
    assert_eq!(lab.offers(), []);
    // And the other way round, also of one that a key pays for.
    lab.core.sign_ins_afar.refused(&claude);
    assert_eq!(lab.says_on(&chat, "hello").await, None);
    lab.says("claude", "hello by its key").await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    lab.says("claude", "hello").await;
    assert_eq!(lab.offers(), []);
}

/// It has an account from before, which nothing needs.
#[tokio::test]
async fn codex_with_a_service_of_the_persons_own_isnt_offered() {
    let lab = lab();
    lab.put("codex", ADA);
    lab.look().await;
    lab.remove("codex");
    lab.look().await;
    assert_eq!(lab.offers(), [("codex".into(), false)]);
    lab.put("unused", "");
    lab.look().await;
    assert_eq!(lab.offers(), []);
}

/// They stand beside its accounts.
#[tokio::test]
async fn a_key_of_opencodes_says_nothing_of_its_accounts() {
    let lab = lab();
    let opencode = agent(HarnessId::OPENCODE);
    lab.core.other_key(&opencode).await;
    lab.says("opencode", "hello").await;
    lab.says("opencode", "refused").await;
    assert_eq!(lab.offers(), [("opencode".into(), false)]);
    lab.core.other_key(&opencode).await;
    assert_eq!(lab.offers(), [("opencode".into(), false)]);
}

/// The company says of every key that it works.
struct TakesAll;

impl Web for TakesAll {
    fn ask(&self, _: &Ask) -> Result<Answer, NoAnswer> {
        let (status, body) = (200, "{}".into());
        Ok(Answer { status, body })
    }
}

/// Neither the key it has nor whose account it was before is gone.
#[tokio::test]
async fn a_sign_in_here_that_is_given_up_changes_nothing() {
    let lab = lab_with(|options| options.web = Some(Arc::new(TakesAll)));
    lab.was_adas().await;
    let claude = agent(HarnessId::CLAUDE);
    let key = SecretString::new("sk-ant-made-up-and-long-enough");
    let own = crate::DeviceKey::Own(claude.clone(), KeyService::Anthropic, key);
    let kept = lab.core.put_device_key(own, true).await;
    kept.unwrap();
    let known = lab.kept();
    lab.sign_in_here().await;
    lab.comes(|| lab.read("ran").contains("auth login").then_some(()))
        .await;
    lab.does(AgentAction::Cancel).await.unwrap();
    // What it did is over once another one that waits for it is.
    lab.core.shutdown().await;
    assert!(lab.core.has_key(&claude));
    assert_eq!(lab.kept(), known);
}

/// Signing it in wouldn't help then.
#[tokio::test]
async fn an_agent_with_a_key_keeps_its_own_words() {
    let lab = lab_with(|options| {
        let mut env = HashMap::clone(&options.env);
        env.insert("ANTHROPIC_API_KEY".into(), "made-up".into());
        options.env = Arc::new(env);
    });
    let (_, error) = lab.says("claude", "refused").await;
    assert_eq!(error.as_deref(), Some("OAuth token has expired"));
    let (_, error) = lab.says("codex", "refused by its key").await;
    assert_eq!(error.as_deref(), Some("OAuth token has expired"));
}

/// The phone gave it up, but the agent had what it wanted.
#[tokio::test]
async fn one_that_was_left_half_way_is_looked_at_all_the_same() {
    let lab = lab();
    lab.was_adas().await;
    lab.put("stays", "");
    let run = lab.start(PHONE, "claude").unwrap();
    lab.page(run).await;
    lab.code(run, "eve@example.com").unwrap();
    lab.comes(|| (!lab.read("claude").is_empty()).then_some(()))
        .await;
    lab.core
        .sign_in_from_afar(PHONE, run, SignInAsk::Stop {})
        .unwrap();
    assert!(lab.step(PHONE, run).is_none());
    lab.comes(|| lab.read("claude").is_empty().then_some(()))
        .await;
    lab.comes(|| lab.is_free().then_some(())).await;
    // Nobody hears of that one any more.
    let stop = |run| lab.core.sign_in_from_afar(PHONE, run, SignInAsk::Stop {});
    assert_eq!(stop(run), Ok(()));
    assert_eq!(lab.code(run, "x"), Err(IS_OVER.into()));
}

/// It is signed in, and Aere looks whose it is: giving it up doesn't keep a wrong one.
#[tokio::test]
async fn given_up_at_the_last_moment_a_wrong_account_doesnt_stay() {
    let lab = lab();
    lab.was_adas().await;
    let run = lab.start(PHONE, "claude").unwrap();
    lab.page(run).await;
    lab.put("slow", "");
    lab.code(run, "eve@example.com").unwrap();
    lab.comes(|| lab.file("asked").exists().then_some(())).await;
    lab.core.forget_phone(PHONE);
    lab.remove("slow");
    lab.comes(|| lab.read("claude").is_empty().then_some(()))
        .await;
    lab.comes(|| lab.is_free().then_some(())).await;
}

#[tokio::test]
async fn one_that_doesnt_say_whose_it_is_now_isnt_done() {
    let lab = lab();
    lab.was_adas().await;
    lab.says("claude", "refused").await;
    let run = lab.start(PHONE, "claude").unwrap();
    lab.page(run).await;
    lab.put("silent", "");
    let ends = lab.ends(run, ADA).await;
    assert!(ends.contains("say which account"), "{ends}");
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    // It does by the time a phone comes again.
    lab.remove("silent");
    lab.look().await;
    assert_eq!(lab.offers(), []);
}

#[tokio::test]
async fn only_its_own_page_is_shown() {
    let lab = lab();
    lab.was_adas().await;
    let wrong = "Claude Code named a page Aere doesn\u{2019}t know, so it wasn\u{2019}t opened.";
    for page in [
        "https://claude.example/a",
        "https://claude.ai.example/a",
        "https://claude.ai:8443/a",
        "https://somebody@claude.ai/a",
        "https://auth.openai.com/a",
    ] {
        lab.put("page", page);
        lab.core.sign_ins_afar.state().tries.clear();
        let run = lab.start(PHONE, "claude").unwrap();
        let step = lab.until(run, SignInStep::is_over).await;
        assert_eq!(words(&step), failed(wrong), "{page}");
        lab.comes(|| lab.is_free().then_some(())).await;
    }
    let claude = agent(HarnessId::CLAUDE);
    assert!(may_open(&claude, "https://CLAUDE.com/a") && !may_open(&claude, "http://claude.ai/a"));
    assert!(!may_open(
        &agent(HarnessId::COPILOT),
        "https://github.com/login/device"
    ));
}

#[tokio::test]
async fn an_agent_has_so_long_to_name_its_page_and_the_person_to_sign_in() {
    let lab = lab_with(|options| options.agents.page_within = Duration::from_millis(1));
    lab.was_adas().await;
    lab.put("page", "none");
    let run = lab.start(PHONE, "claude").unwrap();
    let step = lab.until(run, SignInStep::is_over).await;
    let why = "Claude Code didn\u{2019}t name its sign-in page.";
    assert_eq!(words(&step), failed(why));

    let lab = lab_with(|options| options.agents.sign_in_afar_within = Duration::from_millis(300));
    lab.was_adas().await;
    let run = lab.start(PHONE, "claude").unwrap();
    let step = lab.until(run, SignInStep::is_over).await;
    assert_eq!(words(&step), failed(TOO_LONG));
}

#[tokio::test]
async fn codex_shows_a_code_and_is_compared_too() {
    let lab = lab();
    lab.put("codex", ADA);
    lab.look().await;
    lab.remove("codex");
    lab.says("codex", "refused").await;
    assert_eq!(lab.offers(), [("codex".into(), false)]);
    for (who, ends) in [
        (
            "eve@example.com",
            json!({ "otherAccount": { "was": "ad…@example.com", "now": "eve@example.com" } })
                .to_string(),
        ),
        (ADA, done(Some(ADA))),
    ] {
        let run = lab.start(PHONE, "codex").unwrap();
        let page = lab.page(run).await;
        assert_eq!(page.address, "https://auth.openai.com/codex/device");
        assert_eq!(page.code.as_deref(), Some("AB12-CD34E"));
        assert!(!page.takes_code && lab.code(run, "x").is_err());
        lab.put("there", who);
        assert_eq!(words(&lab.until(run, SignInStep::is_over).await), ends);
    }
    assert_eq!(lab.read("codex").trim(), ADA);
}

#[tokio::test]
async fn antigravity_ends_at_a_wrong_code() {
    let lab = lab();
    // It was never signed in here.
    lab.out(HarnessId::ANTIGRAVITY).await;
    assert_eq!(lab.offers(), []);
    assert_eq!(lab.start(PHONE, "antigravity"), Err(ONLY_HERE.into()));
    lab.put("agy", "");
    lab.out(HarnessId::ANTIGRAVITY).await;
    assert_eq!(lab.offers(), []);
    lab.remove("agy");
    lab.out(HarnessId::ANTIGRAVITY).await;
    assert_eq!(lab.offers(), [("antigravity".into(), false)]);
    let run = lab.start(PHONE, "antigravity").unwrap();
    let why = "Antigravity didn\u{2019}t take that code.";
    assert_eq!(lab.ends(run, "bad").await, failed(why));
    let run = lab.start(PHONE, "antigravity").unwrap();
    assert_eq!(lab.ends(run, "good").await, done(None));
    assert_eq!(lab.offers(), []);
}

#[tokio::test]
async fn one_that_was_signed_out_here_or_has_a_key_isnt_offered() {
    let lab = lab();
    let sign_out = || Request::SetUpAgent {
        harness: agent(HarnessId::CLAUDE),
        action: AgentAction::SignOut { account: None },
    };
    lab.was_adas().await;
    lab.core.handle(sign_out()).await.unwrap();
    lab.comes(|| lab.is_free().then_some(())).await;
    lab.out(HarnessId::CLAUDE).await;
    assert_eq!(lab.offers(), []);
    assert_eq!(lab.start(PHONE, "claude"), Err(ONLY_HERE.into()));
    assert!(!lab.kept().contains("example.com"));
    // Signed in again in a terminal, and that ended too.
    lab.put("claude", ADA);
    lab.look().await;
    assert_eq!(lab.offers(), []);
    lab.was_adas().await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    lab.core
        .sign_ins_afar
        .key_changed(&agent(HarnessId::CLAUDE));
    assert_eq!(lab.offers(), []);
    // One that only ever had a key.
    let codex = agent(HarnessId::CODEX);
    lab.core.sign_ins_afar.key_changed(&codex);
    lab.core.sign_ins_afar.refused(&codex);
    assert_eq!(lab.offers(), []);
    // And one that is turned off.
    lab.was_adas().await;
    assert_eq!(lab.offers().len(), 1);
    lab.core
        .change_setting("harness.claude.enabled", &json!(false))
        .unwrap();
    assert_eq!(lab.offers(), []);
}

/// What it says of itself doesn't matter then: its service doesn't take it any more.
#[tokio::test]
async fn an_agent_that_refuses_a_message_is_signed_out() {
    let mut lab = lab();
    lab.put("claude", ADA);
    lab.look().await;
    assert_eq!(lab.offers(), []);
    let (_, error) = lab.says("claude", "refused").await;
    let line = "Claude Code isn't signed in. Sign in from Settings ▸ AI Agents, then go on here.";
    assert_eq!(error.as_deref(), Some(line));
    lab.out(HarnessId::CLAUDE).await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    lab.again().await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    lab.look().await;
    assert_eq!(lab.offers(), [("claude".into(), false)]);
    // Until it answers.
    let (_, error) = lab.says("claude", "hello").await;
    assert_eq!((error, lab.offers()), (None, Vec::new()));
}

#[tokio::test]
async fn one_that_ends_soon_is_offered_before() {
    let lab = lab();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let day = 86_400;
    lab.put("claude", ADA);
    for (days, is) in [(10, false), (2, true)] {
        lab.put("ends", &((now.as_secs() + days * day) * 1000).to_string());
        lab.look().await;
        let all = is.then(|| ("claude".to_owned(), true));
        assert_eq!(lab.offers(), Vec::from_iter(all));
    }
    let whose = |json: Value| read_claudes(json.to_string().as_bytes());
    let at = |ends: Value| match whose(json!({ "loggedIn": true, "loginExpiresAt": ends })) {
        Some(Whose::Theirs { ends_at, .. }) => ends_at,
        _ => panic!("{ends}"),
    };
    assert_eq!(at(json!(1_800_000_000)), Some(1_800_000_000.0));
    assert_eq!(at(json!("2027-01-15T08:00:00Z")), Some(1_800_000_000.0));
    assert_eq!((at(json!(null)), at(json!("soon"))), (None, None));
    let key = json!({ "loggedIn": true, "authMethod": "api_key" });
    assert!(whose(key).is_none() && whose(json!({ "loggedIn": "yes" })).is_none());
}

#[tokio::test]
async fn one_phone_signs_an_agent_in_at_a_time() {
    let lab = lab();
    lab.was_adas().await;
    let first = lab.start("another", "claude").unwrap();
    let run = lab.start(PHONE, "claude").unwrap();
    let why = failed("Claude Code is being signed in from another phone.");
    let over = lab.step("another", first).unwrap();
    assert_eq!(words(&over), why);
    // Nor does it get hold of the other's.
    lab.page(run).await;
    let ask = |ask| lab.core.sign_in_from_afar("another", run, ask);
    assert!(ask(SignInAsk::Code { code: ADA.into() }).is_err());
    let start = SignInAsk::Start {
        agent: "claude".into(),
    };
    assert!(ask(start).is_err());
    let _ = ask(SignInAsk::Stop {});
    // The person does it here meanwhile.
    lab.sign_in_here().await;
    let step = lab.until(run, SignInStep::is_over).await;
    let why = "Claude Code is being signed in on that computer.";
    assert_eq!(words(&step), failed(why));
    let why = "Claude Code is being signed in right now.";
    assert_eq!(lab.start(PHONE, "claude"), Err(why.into()));
    for _ in 0..MOST_TRIES {
        let _ = lab.start(PHONE, "claude");
    }
    assert_eq!(lab.start(PHONE, "claude"), Err(TOO_OFTEN.into()));
    assert_eq!(lab.start("another", "claude"), Err(why.into()));
}

/// OpenCode's service, with two companies whose accounts end on another device, and one that doesn't.
#[derive(Default)]
struct Serves(AtomicUsize);

impl Web for Serves {
    fn ask(&self, ask: &Ask) -> Result<Answer, NoAnswer> {
        let (_, path) = ask.address.split_once("/api/").unwrap();
        let had = json!([{ "id": "c", "type": "credential", "method": "oauth" }]);
        let way = |id: &str, label: &str| json!({ "id": id, "type": "oauth", "label": label });
        let begun = |url: &str, words: &str| json!({ "attemptID": "a", "url": url, "mode": "auto", "instructions": words });
        let data = match (ask.method, path) {
            ("GET", "integration") => json!([
                { "id": "opencode", "name": "OpenCode", "connections": had, "methods": [way("web", "OpenCode")] },
                { "id": "openai", "name": "OpenAI", "connections": had, "methods": [
                    way("web", "ChatGPT (browser)"), way("old", "ChatGPT (headless) (legacy)"), way("code", "ChatGPT (headless)")] },
                { "id": "github-copilot", "name": "GitHub Copilot", "connections": had, "methods": [way("device", "Login with GitHub")] },
                { "id": "other", "name": "Other", "connections": [], "methods": [way("device", "Device code")] },
            ]),
            ("POST", "integration/openai/connect/oauth") => {
                assert!(ask.body.as_ref().unwrap().expose().contains("\"code\""));
                begun(
                    "https://auth.openai.com/codex/device",
                    "Enter code: ABCD-1234",
                )
            }
            ("POST", _) => begun("https://github.com/login/device", "Look there"),
            ("GET", _) => match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => json!({ "status": "pending" }),
                _ => json!({ "status": "complete" }),
            },
            other => panic!("{other:?}"),
        };
        let body = json!({ "data": data }).to_string().into();
        Ok(Answer { status: 200, body })
    }
}

#[tokio::test]
async fn opencode_offers_the_accounts_that_end_on_a_phone() {
    let lab = lab_with(|options| options.web = Some(Arc::new(Serves::default())));
    let script = "#!/bin/sh\n[ \"$1\" = serve ] || exit 0\necho 'opencode server listening on http://127.0.0.1:4096'\nexec sleep 600\n";
    loft_config::write_program(&lab.dir.path().join("bin/opencode"), script).unwrap();
    // It says nowhere else that somebody is signed in.
    lab.says("opencode", "refused").await;
    assert_eq!(lab.offers(), []);
    lab.says("opencode", "hello").await;
    let (_, error) = lab.says("opencode", "refused").await;
    assert!(
        error
            .unwrap()
            .starts_with("OpenCode isn't signed in. Sign in from Settings ")
    );
    assert_eq!(lab.offers(), [("opencode".into(), false)]);

    let chooses = |step: &SignInStep| matches!(step, SignInStep::Choose { .. }) || step.is_over();
    let pick = |run, way: &str| {
        let pick = SignInAsk::Pick { way: way.into() };
        lab.core.sign_in_from_afar(PHONE, run, pick)
    };
    let run = lab.start(PHONE, "opencode").unwrap();
    assert!(pick(run, "openai/code").is_err(), "nothing was offered yet");
    let SignInStep::Choose { ways } = lab.until(run, chooses).await else {
        panic!()
    };
    let ways: Vec<_> = ways.iter().map(|way| (&*way.id, &*way.name)).collect();
    let copilot = ("github-copilot/device", "GitHub Copilot");
    assert_eq!(ways, [("openai/code", "OpenAI"), copilot]);
    assert!(pick(run, "openai/web").is_err());
    pick(run, "openai/code").unwrap();
    let is_shown =
        |step: &SignInStep| matches!(step, SignInStep::Page { .. } | SignInStep::Done { .. });
    lab.until(run, is_shown).await;
    let step = lab.until(run, SignInStep::is_over).await;
    assert_eq!(words(&step), done(None));

    // One without a code for its page is nothing for a phone.
    lab.says("opencode", "refused").await;
    let run = lab.start(PHONE, "opencode").unwrap();
    lab.until(run, chooses).await;
    pick(run, copilot.0).unwrap();
    let step = lab.until(run, SignInStep::is_over).await;
    let why = "This account can only be signed in on that computer itself.";
    assert_eq!(words(&step), failed(why));
}
