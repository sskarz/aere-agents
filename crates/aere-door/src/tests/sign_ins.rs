//! Signing an agent in again from a phone: who may, and what each hears of it. How it goes on is the engine's.

use std::time::Duration;

use aere_secure::Way;
use aere_wire::{DeviceKind, Event, Id, SignIn, SignInAsk, SignInOffer, SignInPage, SignInStep};
use serde_json::{Value, json};

use super::devices::asked;
use super::room::{Phone, Room};
use crate::engine::Change;

const SECOND: Duration = Duration::from_secs(1);
const RUN: &str = "AB12CD34-0000-4000-8000-0000000000A1";

fn sign_in(id: &str, ask: Value) -> aere_wire::Request {
    asked(json!({ "signIn": { "id": id, "run": RUN, "_2": ask } }))
}

fn start(id: &str) -> aere_wire::Request {
    sign_in(id, json!({ "start": { "agent": "claude" } }))
}

fn offer() -> SignInOffer {
    SignInOffer {
        agent: "claude".into(),
        name: "Claude Code".into(),
        ends_at: None,
    }
}

fn one(step: SignInStep) -> SignIn {
    SignIn {
        run: RUN.parse().expect("an id"),
        agent: "claude".into(),
        step,
    }
}

fn page(said: Option<&str>) -> SignInStep {
    SignInStep::Page {
        page: SignInPage {
            address: "https://claude.ai/oauth/authorize?a=1".into(),
            code: None,
            takes_code: true,
            said: said.map(str::to_owned),
        },
    }
}

impl Room {
    /// How far the only phone's are now.
    async fn is_at(&mut self, all: Vec<SignIn>) {
        let phone = self.host.gate.devices()[0].id.clone();
        {
            let mut state = self.engine.state();
            state.signing_in = all.into_iter().map(|one| (phone.clone(), one)).collect();
            state.changes.push_back(Change::SignIns);
        }
        self.settle().await;
    }
}

fn steps(events: &[Event]) -> Vec<SignIn> {
    let steps = events.iter().filter_map(|event| match event {
        Event::SignIn { sign_in } => Some(sign_in.clone()),
        _ => None,
    });
    steps.collect()
}

fn offers(events: Vec<Event>) -> Vec<Option<Vec<SignInOffer>>> {
    let lists = events.into_iter().filter_map(|event| match event {
        Event::Projects { projects } => Some(projects.sign_ins),
        _ => None,
    });
    lists.collect()
}

#[tokio::test]
async fn a_phone_signs_an_agent_in_and_hears_how_far_it_is() {
    let mut room = Room::new();
    let phone = Phone::new(DeviceKind::Phone);
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    assert_eq!(offers(room.events(conn)), [Some(Vec::new())]);
    assert_eq!(room.engine.state().looks_at_sign_ins, 1);
    // One is signed out.
    room.engine.state().sign_ins = vec![offer()];
    room.is_at(Vec::new()).await;
    room.wait(SECOND).await;
    assert_eq!(offers(room.events(conn)), [Some(vec![offer()])]);

    assert_eq!(room.press(conn, &start("a")).await, None);
    room.is_at(vec![one(SignInStep::Starting {})]).await;
    room.is_at(vec![one(page(None))]).await;
    // (Something else changed.)
    room.is_at(vec![one(page(None))]).await;
    let said = steps(&room.events(conn));
    assert!(said == [one(SignInStep::Starting {}), one(page(None))]);
    let code = sign_in("b", json!({ "code": { "_0": "ab#cd" } }));
    assert_eq!(room.press(conn, &code).await, None);
    // The same press on another line is answered, not done.
    assert_eq!(room.press(conn, &code).await, None);

    // The line broke, and the phone comes back: on that connection it is all said again, behind the list.
    room.host.closed(conn, room.now);
    room.is_at(vec![one(page(Some("Invalid code.")))]).await;
    let conn = room.come_in(&phone).await;
    room.wait(SECOND).await;
    let events = room.events(conn);
    assert!(steps(&events) == [one(page(Some("Invalid code.")))]);
    let at = |is: fn(&Event) -> bool| events.iter().position(is);
    let list = at(|it| matches!(it, Event::Projects { .. }));
    assert!(list.is_some() && list < at(|it| matches!(it, Event::SignIn { .. })));

    // Why it can't be is the answer.
    room.engine.state().cant_sign_in = Some("That sign-in is over.".into());
    let stop = sign_in("c", json!({ "stop": {} }));
    let why = room.press(conn, &stop).await;
    assert_eq!(why.as_deref(), Some("That sign-in is over."));
    let run: Id = RUN.parse().expect("an id");
    let done = std::mem::take(&mut room.engine.state().signed_in);
    let agent = "claude".into();
    let code = "ab#cd".into();
    let all = [
        (run, SignInAsk::Start { agent }),
        (run, SignInAsk::Code { code }),
        (run, SignInAsk::Stop {}),
    ];
    assert!(done == all);
}

/// Nothing of a chat holds it up.
#[tokio::test]
async fn it_waits_for_no_other_press() {
    let mut room = Room::new();
    let conn = room.phone().await;
    room.is_slow = true;
    let send = json!({ "send": { "id": "a", "project": super::fake::PROJECT, "chat": super::fake::CHAT, "text": "Hi" } });
    room.line(conn, &aere_wire::line(&asked(send))).await;
    assert_eq!(room.press(conn, &start("b")).await, None);
    assert_eq!(room.engine.state().signed_in.len(), 1);
}

#[tokio::test]
async fn only_the_phone_that_began_it_hears_of_it_and_no_machine_may() {
    let mut room = Room::new();
    room.engine.state().sign_ins = vec![offer()];
    let conn = room.phone().await;
    let another = room.come_in(&Phone::new(DeviceKind::Phone)).await;
    let looks = room.engine.state().looks_at_sign_ins;
    let machine = room.come_in(&Phone::new(DeviceKind::Mac)).await;
    assert_eq!(room.engine.state().looks_at_sign_ins, looks);
    room.wait(SECOND).await;
    assert_eq!(offers(room.events(machine)), [None]);
    assert!(room.press(machine, &start("a")).await.is_some());
    assert!(room.engine.state().signed_in.is_empty());
    room.is_at(vec![one(page(None))]).await;
    assert_eq!(steps(&room.events(conn)).len(), 1);
    for other in [another, machine] {
        assert!(steps(&room.events(other)).is_empty());
    }
}

#[tokio::test]
async fn what_a_phone_began_ends_when_it_may_not_come_in() {
    let mut room = Room::new();
    let conn = room.phone().await;
    let phone = room.host.gate.devices()[0].id.clone();
    // Gone for a moment, it goes on.
    room.host.closed(conn, room.now);
    room.settle().await;
    assert!(room.engine.state().forgot.is_empty());
    room.host.share(false, room.now);
    assert_eq!(std::mem::take(&mut room.engine.state().forgot), [&*phone]);
    room.host.share(true, room.now);
    room.host.remove(&phone, room.now);
    assert_eq!(room.engine.state().forgot, [phone]);
    let conn = room.open(Way::Ssh);
    room.line(conn, &aere_wire::line(&start("a"))).await;
    assert!(room.engine.state().signed_in.is_empty());
}

/// Neither may be in a log.
#[test]
fn a_code_and_a_page_are_not_written_down() {
    let code = sign_in("b", json!({ "code": { "_0": "secret" } }));
    let step = one(page(None));
    let words = format!("{code:?} {step:?}");
    assert!(
        !words.contains("secret") && !words.contains("oauth"),
        "{words}"
    );
}
