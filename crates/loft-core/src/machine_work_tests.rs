// Changed for Aere Agents.
//! Who may work on another machine, with stand-ins for the machines. (The real `ssh` and `sshd`: `aere-ssh`'s tests.)

use super::*;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use crate::{CoreOptions, McpBridge};
use loft_harness::fake::FakeHarness;
use loft_protocol::{PermissionMode, Request, RequestStatus, RuntimeRequest, ThreadStatus};
use loft_store::Store;

const MINI: &str = "bWluaS1taW5pLW1pbmktbWluaS1taW5pLW1pbmktbWk=";
const BOOK: &str = "Ym9vay1ib29rLWJvb2stYm9vay1ib29rLWJvb2stYm8=";

/// The other machines, as they are made to be.
#[derive(Default)]
struct Stands {
    machines: Mutex<Vec<MachineThere>>,
    /// The other ends of the lines that were opened.
    opened: Mutex<Vec<(String, tokio::io::DuplexStream)>>,
}

impl MachineLines for Stands {
    fn machines(&self) -> Vec<MachineThere> {
        lock(&self.machines).clone()
    }

    fn reach<'a>(&'a self, id: &'a str) -> Soon<'a, Result<WorkHere, NoWay>> {
        let there = self.machines().into_iter().find(|one| one.id == id);
        let work = match there {
            Some(MachineThere {
                work: Some(work), ..
            }) => Ok(work),
            Some(MachineThere { is_here: true, .. }) => Err(NoWay::Unable),
            _ => Err(NoWay::Lost),
        };
        Box::pin(async move { work })
    }

    fn open<'a>(&'a self, id: &'a str, opening: Opening) -> Soon<'a, Result<Box<dyn Line>, NoWay>> {
        assert!(opening.key.starts_with("ssh-ed25519 "), "{opening:?}");
        let (here, there) = tokio::io::duplex(64);
        lock(&self.opened).push((id.to_owned(), there));
        Box::pin(async move { Ok(Box::new(here) as Box<dyn Line>) })
    }
}

struct Room {
    core: Arc<Core>,
    stands: Arc<Stands>,
    dir: tempfile::TempDir,
    id: ThreadId,
    /// Dropped, the agent's key is worth nothing.
    _session: watch::Sender<()>,
    agent: AgentPass,
}

fn there(id: &str, name: &str, rule: Rule) -> MachineThere {
    let user = "sam".to_owned();
    MachineThere {
        id: id.into(),
        name: name.into(),
        old_name: None,
        let_in: 0,
        is_here: true,
        work: Some(WorkHere { rule, user }),
    }
}

/// `core` has one other machine, a Mac mini, until the answer is told of others.
#[cfg(unix)]
pub(crate) fn with_a_mac_mini(core: &Arc<Core>) -> impl Fn(&[&str]) + use<> {
    let stands = Arc::new(Stands::default());
    lock(&stands.machines).push(there(MINI, "Mac mini", Rule::Ask));
    core.set_machine_lines(stands.clone());
    let core = core.clone();
    move |names| {
        let ids = [MINI, BOOK];
        let all = ids.iter().zip(names);
        *lock(&stands.machines) = all.map(|(id, name)| there(id, name, Rule::Ask)).collect();
        core.machines_changed();
    }
}

fn core(dir: &Path) -> Arc<Core> {
    let paths = loft_config::Paths::new(dir.join("home"));
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    let core = Core::new(
        Store::open(&dir.join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            secrets_dir: dir.join("secrets"),
            chats_dir: dir.join("chats"),
            mcp_bridge: Some(McpBridge {
                exe: "/opt/aere/aere-agentsd".into(),
                home: dir.join("home"),
            }),
            paths: Some(paths),
            env: Arc::new([("PATH".into(), dir.join("programs").display().to_string())].into()),
            skills_home: Some(dir.join("person")),
            ..Default::default()
        },
    );
    core.set_machine_patience(Duration::from_secs(20));
    core
}

impl Room {
    /// One other machine, which leaves it to this one.
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // An `ssh` to find; it is never run here.
        std::fs::create_dir(dir.path().join("programs")).unwrap();
        crate::write_executable(&dir.path().join("programs/ssh"), "#!/bin/sh\n").unwrap();
        let core = core(dir.path());
        let id = new_thread(&core, dir.path()).await.id;
        let stands = Arc::new(Stands::default());
        lock(&stands.machines).push(there(MINI, "Mac mini", Rule::Ask));
        core.set_machine_lines(stands.clone());
        let (session, seen) = watch::channel(());
        let agent = AgentPass::new(id.clone(), seen);
        Self {
            core,
            stands,
            dir,
            id,
            _session: session,
            agent,
        }
    }

    /// The engine is started again.
    fn again(self) -> Self {
        let core = core(self.dir.path());
        core.recover().unwrap();
        core.set_machine_lines(self.stands.clone());
        Self { core, ..self }
    }

    fn now(&self, machines: Vec<MachineThere>) {
        *lock(&self.stands.machines) = machines;
        self.core.machines_changed();
    }

    fn ssh(&self, id: &str) -> tokio::task::JoinHandle<Result<MachineRun, String>> {
        let (core, agent, id) = (self.core.clone(), self.agent.clone(), id.to_owned());
        let command = Some("npm test".to_owned());
        tokio::spawn(async move { core.work_on_machine(&agent, &id, command).await })
    }

    fn open(&self) -> Vec<RuntimeRequest> {
        let mut open = thread_snapshot(&self.core, &self.id).3;
        open.retain(|r| r.status == RequestStatus::Open);
        open
    }

    async fn asked(&self) -> RuntimeRequest {
        wait_for(&self.core, &self.id, |_, _| self.open().len() == 1).await;
        self.open().remove(0)
    }

    async fn answer(&self, request: &RuntimeRequest, decision: DecisionKind) {
        let answer = Request::RespondRequest {
            thread_id: self.id.clone(),
            request_id: request.id.clone(),
            decision,
            reply: None,
        };
        self.core.handle(answer).await.unwrap();
    }

    /// With a yes for this chat.
    async fn allowed(&self) -> MachineRun {
        let ssh = self.ssh(MINI);
        let card = self.asked().await;
        self.answer(&card, DecisionKind::AllowOnce).await;
        ssh.await.unwrap().unwrap()
    }

    /// The chat's header names so many.
    async fn shows(&self, count: usize) {
        wait_for(&self.core, &self.id, |t, _| t.on_machines.len() == count).await;
    }

    async fn say(&self, text: &str) {
        let message = Request::SendMessage {
            thread_id: self.id.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.core.handle(message).await.unwrap();
        self.rests().await;
    }

    async fn rests(&self) {
        wait_for(&self.core, &self.id, |thread, turns| {
            thread.status == ThreadStatus::Idle && turns.iter().all(|t| t.status.is_terminal())
        })
        .await;
    }

    async fn set(&self, machine: Option<&str>, may: MayWork) {
        let machine = machine.map(str::to_owned);
        let set = Request::SetMachineWork { machine, may };
        self.core.handle(set).await.unwrap();
    }

    async fn stop(&self) {
        let stop = Request::StopMachineWork {
            thread_id: self.id.clone(),
            machine: MINI.into(),
        };
        self.core.handle(stop).await.unwrap();
    }

    fn talk(&self) -> String {
        format!("{:?}", thread_snapshot(&self.core, &self.id).2)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join("home").join(name)
    }
}

async fn is_over(run: MachineRun) {
    let ended = tokio::time::timeout(Duration::from_secs(5), run.stopped).await;
    assert!(ended.is_ok(), "it goes on");
}

fn told(ssh: Result<MachineRun, String>) -> String {
    ssh.err().expect("nobody lets it")
}

#[tokio::test]
async fn a_chat_asks_once_and_shows_where_it_works() {
    let room = Room::new().await;
    // In every mode.
    let mode = Request::SetPermissionMode {
        thread_id: room.id.clone(),
        mode: Some(PermissionMode::FullAccess),
        agent: None,
        id: None,
    };
    room.core.handle(mode).await.unwrap();
    // Two at once are one question.
    let (one, two) = (room.ssh(MINI), room.ssh(MINI));
    let card = room.asked().await;
    assert_eq!(card.title, "Let this chat work on Mac mini?");
    assert!(card.holds_no_turn(), "{card:?}");
    let says = card.detail["decision_reason"].as_str().unwrap();
    let all = "Commands there run as you, without asking.\nThe first one: npm test";
    assert_eq!(says, all);
    assert_eq!(card.label(DecisionKind::AllowSession), "Always allow");
    assert_eq!(card.label(DecisionKind::AllowOnce), "Allow in this chat");
    assert!(lock(&room.stands.opened).is_empty());
    room.answer(&card, DecisionKind::AllowOnce).await;
    let one = one.await.unwrap().unwrap();
    let two = two.await.unwrap().unwrap();
    room.shows(1).await;
    assert_eq!(lock(&room.stands.opened).len(), 2);
    // They heard it: nothing is written into the chat.
    assert!(!room.talk().contains("said yes"), "{}", room.talk());
    drop((one, two));
    drop(room.ssh(MINI).await.unwrap().unwrap());
    assert!(room.open().is_empty());
    // Another chat asks for itself.
    let other = new_thread(&room.core, room.dir.path()).await.id;
    let (_session, seen) = watch::channel(());
    let pass = AgentPass::new(other.clone(), seen);
    let core = room.core.clone();
    let ssh = tokio::spawn(async move { core.work_on_machine(&pass, MINI, None).await });
    wait_for(&room.core, &other, |_, _| {
        !thread_snapshot(&room.core, &other).3.is_empty()
    })
    .await;
    assert!(!ssh.is_finished());
    ssh.abort();
    // Nor does the yes outlive the engine.
    let room = room.again();
    assert!(
        thread_snapshot(&room.core, &room.id)
            .0
            .on_machines
            .is_empty()
    );
    let ssh = room.ssh(MINI);
    room.asked().await;
    ssh.abort();
}

#[tokio::test]
async fn a_no_stands_until_the_person_writes() {
    let room = Room::new().await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    room.answer(&card, DecisionKind::Deny).await;
    let no = "The person said no to this chat working on “Mac mini”.";
    assert_eq!(told(ssh.await.unwrap()), no);
    assert_eq!(told(room.ssh(MINI).await.unwrap()), no);
    assert!(room.open().is_empty());
    room.say("try again").await;
    let ssh = room.ssh(MINI);
    room.asked().await;
    ssh.abort();
    assert!(lock(&room.stands.opened).is_empty());
}

#[tokio::test]
async fn a_late_answer_is_a_message() {
    let room = Room::new().await;
    room.core.set_machine_patience(Duration::from_millis(50));
    let late = told(room.ssh(MINI).await.unwrap());
    assert!(late.contains("answered yet"), "{late}");
    // The card is still there, also after the engine was started again.
    let room = room.again();
    let card = room.asked().await;
    room.answer(&card, DecisionKind::AllowOnce).await;
    room.rests().await;
    let yes = "The person said yes: this chat may work on “Mac mini”.";
    assert!(room.talk().contains(yes), "{}", room.talk());
    room.ssh(MINI).await.unwrap().unwrap();
    // The same with a no, and that message isn't one of the person's.
    room.stop().await;
    room.core.set_machine_patience(Duration::from_millis(50));
    told(room.ssh(MINI).await.unwrap());
    let card = room.asked().await;
    room.answer(&card, DecisionKind::Deny).await;
    room.rests().await;
    assert!(told(room.ssh(MINI).await.unwrap()).contains("said no"));
}

#[tokio::test]
async fn always_is_for_every_chat_and_never_takes_all_back() {
    let room = Room::new().await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    room.answer(&card, DecisionKind::AllowSession).await;
    let first = ssh.await.unwrap().unwrap();
    // It is written down.
    let room = room.again();
    let run = room.ssh(MINI).await.unwrap().unwrap();
    room.shows(1).await;
    assert!(room.open().is_empty());
    room.set(Some(MINI), MayWork::Never).await;
    is_over(run).await;
    room.shows(0).await;
    let no = "The person doesn\u{2019}t let agents work on “Mac mini”.";
    assert_eq!(told(room.ssh(MINI).await.unwrap()), no);
    // Always once more: what was let on before isn't any more.
    room.set(Some(MINI), MayWork::Ask).await;
    let ssh = room.ssh(MINI);
    room.asked().await;
    // Nor is a question left that nobody can say yes to.
    room.set(Some(MINI), MayWork::Never).await;
    wait_for(&room.core, &room.id, |_, _| room.open().is_empty()).await;
    assert_eq!(told(ssh.await.unwrap()), no);
    drop(first);
}

#[tokio::test]
async fn a_never_there_ends_it_and_going_away_takes_no_yes_back() {
    let room = Room::new().await;
    let run = room.allowed().await;
    let away = MachineThere {
        is_here: false,
        work: None,
        ..there(MINI, "Mac mini", Rule::Ask)
    };
    room.now(vec![away]);
    let gone = "“Mac mini” isn\u{2019}t connected to this computer right now.";
    assert_eq!(told(room.ssh(MINI).await.unwrap()), gone);
    room.now(vec![there(MINI, "Mac mini", Rule::Ask)]);
    drop(room.ssh(MINI).await.unwrap().unwrap());
    room.now(vec![there(MINI, "Mac mini", Rule::Never)]);
    is_over(run).await;
    assert!(told(room.ssh(MINI).await.unwrap()).contains("let agents work"));
    // One that isn't theirs any more, or never was.
    room.now(vec![]);
    assert!(told(room.ssh(MINI).await.unwrap()).contains("any more"));
    assert!(told(room.ssh(BOOK).await.unwrap()).contains("any more"));
    assert!(room.open().is_empty());
}

#[tokio::test]
async fn stop_ends_what_runs_and_always_asks_again() {
    let room = Room::new().await;
    room.set(Some(MINI), MayWork::Always).await;
    let run = room.ssh(MINI).await.unwrap().unwrap();
    room.shows(1).await;
    room.stop().await;
    is_over(run).await;
    room.shows(0).await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    room.answer(&card, DecisionKind::AllowOnce).await;
    ssh.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_chat_that_is_put_away_works_nowhere() {
    let room = Room::new().await;
    let run = room.allowed().await;
    room.shows(1).await;
    let archive = Request::ArchiveThread {
        thread_id: room.id.clone(),
        force: true,
    };
    room.core.handle(archive).await.unwrap();
    is_over(run).await;
    let thread = thread_snapshot(&room.core, &room.id).0;
    assert!(thread.on_machines.is_empty(), "{thread:?}");
    // Nor does the yes come back with it.
    let back = Request::UnarchiveThread {
        thread_id: room.id.clone(),
    };
    room.core.handle(back).await.unwrap();
    let ssh = room.ssh(MINI);
    room.asked().await;
    ssh.abort();
}

#[tokio::test]
async fn another_agent_in_the_chat_has_no_yes() {
    let room = Room::new().await;
    let run = room.allowed().await;
    room.shows(1).await;
    room.core.sites_new_agent(&room.id);
    is_over(run).await;
    room.shows(0).await;
    // Nor is what the one before asked for the next one's to be answered.
    let ssh = room.ssh(MINI);
    room.asked().await;
    room.core.sites_new_agent(&room.id);
    wait_for(&room.core, &room.id, |_, _| room.open().is_empty()).await;
    told(ssh.await.unwrap());
    // "Stop Working There" was said of the chat.
    room.set(Some(MINI), MayWork::Always).await;
    room.stop().await;
    room.core.sites_new_agent(&room.id);
    let ssh = room.ssh(MINI);
    room.asked().await;
    ssh.abort();
}

#[tokio::test]
async fn always_answers_the_other_chats_but_no_no() {
    let room = Room::new().await;
    let other = new_thread(&room.core, room.dir.path()).await.id;
    let (_session, seen) = watch::channel(());
    let pass = AgentPass::new(other.clone(), seen);
    let theirs = || {
        let (core, pass) = (room.core.clone(), pass.clone());
        tokio::spawn(async move { core.work_on_machine(&pass, MINI, None).await })
    };
    let (ssh, waits) = (room.ssh(MINI), theirs());
    let its = || thread_snapshot(&room.core, &other).3;
    let is_open = |r: &RuntimeRequest| r.status == RequestStatus::Open;
    wait_for(&room.core, &other, |_, _| its().iter().any(is_open)).await;
    let card = room.asked().await;
    room.answer(&card, DecisionKind::AllowSession).await;
    ssh.await.unwrap().unwrap();
    let run = waits.await.unwrap().unwrap();
    wait_for(&room.core, &other, |_, _| !its().iter().any(is_open)).await;
    // Ask again: what went by Always ends, what this chat was allowed itself goes on.
    let own = room.ssh(MINI).await.unwrap().unwrap();
    room.set(Some(MINI), MayWork::Ask).await;
    is_over(run).await;
    let goes_on = tokio::time::timeout(Duration::from_millis(100), own.stopped).await;
    assert!(goes_on.is_err(), "it ended");
    wait_for(&room.core, &other, |t, _| t.on_machines.is_empty()).await;
    // A no to one chat stays one when all others may.
    let waits = theirs();
    wait_for(&room.core, &other, |_, _| its().iter().any(is_open)).await;
    let request = its().into_iter().find(is_open).unwrap();
    let no = Request::RespondRequest {
        thread_id: other.clone(),
        request_id: request.id,
        decision: DecisionKind::Deny,
        reply: None,
    };
    room.core.handle(no).await.unwrap();
    assert!(told(waits.await.unwrap()).contains("said no"));
    room.set(Some(MINI), MayWork::Always).await;
    assert!(told(theirs().await.unwrap()).contains("said no"));
}

#[tokio::test]
async fn a_yes_that_never_overtook_is_none() {
    let room = Room::new().await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    let on = card.on_machine().unwrap();
    room.core
        .set_machine_work(Some(MINI), MayWork::Never)
        .unwrap();
    let late = (room.core).machine_answered(&room.id, &on, DecisionKind::AllowSession);
    assert!(late.unwrap().contains("let agents work"));
    assert_eq!(room.core.machine_work().machines[0].may, MayWork::Never);
    told(ssh.await.unwrap());
}

#[tokio::test]
async fn a_never_that_cant_be_kept_still_ends_it() {
    let room = Room::new().await;
    let run = room.allowed().await;
    // (A folder is where the file goes.)
    let file = room.file("private/machine-work.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    let never = || room.core.set_machine_work(Some(MINI), MayWork::Never);
    assert!(never().is_err());
    is_over(run).await;
    assert!(told(room.ssh(MINI).await.unwrap()).contains("let agents work"));
    assert!(never().is_err(), "it isn't kept yet");
    std::fs::remove_dir_all(&file).unwrap();
    never().unwrap();
    let room = room.again();
    assert_eq!(room.core.machine_work().machines[0].may, MayWork::Never);
}

#[tokio::test]
async fn one_that_was_taken_out_begins_anew() {
    let room = Room::new().await;
    room.set(Some(MINI), MayWork::Always).await;
    room.now(vec![]);
    room.now(vec![there(MINI, "Mac mini", Rule::Ask)]);
    let ssh = room.ssh(MINI);
    room.asked().await;
    // Its question goes with it.
    room.now(vec![]);
    wait_for(&room.core, &room.id, |_, _| room.open().is_empty()).await;
    told(ssh.await.unwrap());
    // But for a Never.
    room.now(vec![there(MINI, "Mac mini", Rule::Ask)]);
    room.set(Some(MINI), MayWork::Never).await;
    room.now(vec![]);
    room.now(vec![there(MINI, "Mac mini", Rule::Ask)]);
    assert_eq!(room.core.machine_work().machines[0].may, MayWork::Never);
}

/// It took this one out, and its person said yes again: it was in the list all the time.
#[tokio::test]
async fn one_that_let_this_one_in_anew_starts_at_asking() {
    let room = Room::new().await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    room.answer(&card, DecisionKind::AllowSession).await;
    drop(ssh.await.unwrap().unwrap());
    room.shows(1).await;
    let anew = |let_in, rule| MachineThere {
        let_in,
        ..there(MINI, "Mac mini", rule)
    };
    room.now(vec![anew(1, Rule::Ask)]);
    assert_eq!(room.core.machine_work().machines[0].may, MayWork::Ask);
    room.shows(0).await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    room.answer(&card, DecisionKind::AllowOnce).await;
    drop(ssh.await.unwrap().unwrap());
    // The same number is the same connection.
    room.now(vec![anew(1, Rule::Ask)]);
    drop(room.ssh(MINI).await.unwrap().unwrap());
    // A Never stays.
    room.set(Some(MINI), MayWork::Never).await;
    room.now(vec![anew(2, Rule::Ask)]);
    assert_eq!(room.core.machine_work().machines[0].may, MayWork::Never);
}

#[tokio::test]
async fn one_that_agents_cant_work_on_isnt_away() {
    let room = Room::new().await;
    let without = MachineThere {
        work: None,
        ..there(MINI, "Mac mini", Rule::Ask)
    };
    room.now(vec![without]);
    let said = told(room.ssh(MINI).await.unwrap());
    assert!(said.contains("no ssh server"), "{said}");
    #[cfg(unix)]
    assert_eq!(room.core.machines_line(), None);
}

#[tokio::test]
async fn a_browser_elsewhere_needs_a_terminal_for_a_yes() {
    let room = Room::new().await;
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    let may = |decision, allow_terminal| {
        let answer = Request::RespondRequest {
            thread_id: room.id.clone(),
            request_id: card.id.clone(),
            decision,
            reply: None,
        };
        let policy = crate::RemotePolicy {
            allow_terminal,
            allow_browser: true,
        };
        room.core.check_remote(&answer, &policy).is_ok()
    };
    for yes in [DecisionKind::AllowOnce, DecisionKind::AllowSession] {
        assert!(!may(yes, false) && may(yes, true), "{yes:?}");
    }
    assert!(may(DecisionKind::Deny, false));
    ssh.abort();
}

/// An agent that knows a name mustn't end up on another machine.
#[cfg(unix)]
#[tokio::test]
async fn a_name_stays_its_own() {
    let room = Room::new().await;
    room.now(vec![there(BOOK, "Mac mini", Rule::Ask)]);
    let config = std::fs::read_to_string(room.file("run/aere-ssh/config")).unwrap();
    let hosts: Vec<_> = (config.lines())
        .filter_map(|line| line.trim().strip_prefix("Host "))
        .collect();
    assert!(hosts.contains(&"mac-mini-2"), "{config}");
    assert!(!hosts.contains(&"mac-mini"), "{config}");
}

#[cfg(unix)]
#[tokio::test]
async fn agents_are_told_of_them_last() {
    let room = Room::new().await;
    let line = room.core.machines_line().unwrap();
    let told = async || {
        let Response::Json { value } = room.core.agent_tools(&room.id).await.unwrap() else {
            panic!()
        };
        value["instructions"].as_str().unwrap().to_owned()
    };
    assert!(told().await.ends_with(&line), "{}", told().await);
    room.set(Some(MINI), MayWork::Never).await;
    assert!(!told().await.contains("by ssh"), "{}", told().await);
}

/// They go once, but not one that is the person's own, or that they changed, or that stands behind a link.
#[cfg(unix)]
#[tokio::test]
async fn an_earlier_engine_s_skill_goes() {
    let room = Room::new().await;
    let text = include_str!("machine_work_earlier_skill.md");
    let skill = |folder: &str| {
        let person = room.dir.path().join("person").join(folder);
        person.join("skills/aere-ssh-to-other-machines/SKILL.md")
    };
    for (folder, text) in [
        (".agents", text.to_owned()),
        (".gemini", format!("{text}\nMine.")),
    ] {
        std::fs::create_dir_all(skill(folder).parent().unwrap()).unwrap();
        std::fs::write(skill(folder), text).unwrap();
    }
    let (ours, theirs) = (skill(".agents"), skill(".gemini"));
    let room = room.again();
    assert!(!ours.parent().unwrap().exists() && theirs.exists());

    let elsewhere = room.dir.path().join("dotfiles");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("SKILL.md"), text).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ours.parent().unwrap()).unwrap();
    let _room = room.again();
    assert!(elsewhere.join("SKILL.md").exists());
}

/// It doesn't show its model what it is told of the other machines, only what skills there are.
#[cfg(unix)]
#[tokio::test]
async fn antigravity_gets_it_as_a_skill() {
    use loft_protocol::HarnessId;
    let room = Room::new().await;
    let person = room.dir.path().join("person");
    std::fs::create_dir(&person).unwrap();
    let file = person.join(".gemini/skills/aere-ssh/SKILL.md");
    let starts = |agent: &str| {
        let mut thread = thread_snapshot(&room.core, &room.id).0;
        thread.harness = HarnessId(agent.into());
        room.core.give_skills(&thread, &HashMap::new());
    };
    for agent in [HarnessId::CLAUDE, HarnessId::OPENCODE, HarnessId::CODEX] {
        starts(agent);
    }
    for folder in [".claude", ".config/opencode", ".agents"] {
        assert!(!person.join(folder).join("skills/aere-ssh").exists());
    }
    starts(HarnessId::ANTIGRAVITY);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("---\nname: aere-ssh\n"));
    room.set(Some(MINI), MayWork::Never).await;
    assert!(!file.parent().unwrap().exists());
    starts(HarnessId::ANTIGRAVITY);
    assert!(!file.exists(), "there is no such machine");
    // What the person wrote into it is theirs.
    room.set(Some(MINI), MayWork::Ask).await;
    starts(HarnessId::ANTIGRAVITY);
    std::fs::write(&file, format!("{text}Mine.")).unwrap();
    room.set(Some(MINI), MayWork::Never).await;
    assert!(file.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn agents_get_an_ssh_that_knows_them() {
    let room = Room::new().await;
    let line = room.core.machines_line().unwrap();
    assert!(line.contains("by ssh: mac-mini."), "{line}");
    let (codex, _) = room.core.codex_machines().unwrap();
    assert!(
        codex.ends_with(&format!("{line} {CODEX_SANDBOX}")),
        "{codex}"
    );
    let config = std::fs::read_to_string(room.file("run/aere-ssh/config")).unwrap();
    assert!(config.contains(MINI) && config.contains("sam"), "{config}");
    let program = std::fs::read_to_string(room.file("bin/aere-ssh")).unwrap();
    assert!(program.contains("programs/ssh"), "{program}");
    // Two of one name are told apart, for the person too.
    room.now(vec![
        there(MINI, "Mac mini", Rule::Ask),
        there(BOOK, "Mac mini", Rule::Ask),
    ]);
    let work = room.core.machine_work();
    let names: Vec<_> = work.machines.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names[0], "Mac mini (mac-mini)");
    assert_ne!(names[0], names[1]);
    // Nothing is left of it where nobody may work.
    room.set(Some(MINI), MayWork::Never).await;
    room.set(Some(BOOK), MayWork::Never).await;
    assert_eq!(room.core.machines_line(), None);
    assert!(!room.file("bin/aere-ssh").exists() && !room.file("run/aere-ssh").exists());
}

#[tokio::test]
async fn a_file_that_cant_be_read_may_have_said_never() {
    let room = Room::new().await;
    std::fs::write(room.file("private/machine-work.json"), "{\"here\"").unwrap();
    let room = room.again();
    assert!(told(room.ssh(MINI).await.unwrap()).contains("let agents work"));
    let work = room.core.machine_work();
    assert_eq!(work.machines[0].may, MayWork::Never);
    if cfg!(unix) && aere_ssh::account().is_some() {
        assert_eq!(work.here, Some(MayWork::Never));
    }
}

#[tokio::test]
async fn an_agent_changes_none_of_it() {
    let room = Room::new().await;
    let machine = Some(MINI.to_owned());
    let may = MayWork::Always;
    for request in [
        Request::MachineWork,
        Request::SetMachineWork { machine, may },
        Request::StopMachineWork {
            thread_id: room.id.clone(),
            machine: MINI.into(),
        },
    ] {
        let said = room.core.handle_agent(request, &room.agent).await;
        assert_eq!(said.unwrap_err().code, ErrorCode::Forbidden);
    }
}

/// It could take another one's name just before it is asked about.
#[tokio::test]
async fn one_that_calls_itself_something_else_now_is_shown_with_both_names() {
    let room = Room::new().await;
    room.now(vec![MachineThere {
        old_name: Some("Old \u{201D}laptop".into()),
        ..there(MINI, "Mac mini", Rule::Ask)
    }]);
    let ssh = room.ssh(MINI);
    let card = room.asked().await;
    let says = card.detail["decision_reason"].as_str().unwrap();
    let both = "Commands there run as you, without asking.\nIt used to be called \u{201C}Old 'laptop\u{201D}.\nThe first one: npm test";
    assert_eq!(says, both);
    drop(ssh);
}
