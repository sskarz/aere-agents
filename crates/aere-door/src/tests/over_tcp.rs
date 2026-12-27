//! The whole way: a real port, the encrypted line, the greeting and the file with the devices. The phone is played here.

use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aere_secure::{
    DeviceHandshake, DeviceStep, DirectLine, Heard, Invite, Said, Side, is_presence,
};
use aere_wire::{
    DeviceKind, DirectWord, Ending, Event, Greeting, Numbered, Refusal, Request as Asked,
};
use loft_protocol::DoorStatus;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::devices::watch;
use super::fake::Fake;
use super::room::Phone;
use crate::{Door, Machine, Settings};

/// Nothing here takes that long. Without it a fault would hang.
const LONG: Duration = Duration::from_secs(30);

struct Place {
    folder: tempfile::TempDir,
    engine: Arc<Fake>,
}

impl Place {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        let home = folder.path().join("home");
        std::fs::create_dir_all(home.join("code/app")).expect("a project's folder");
        let engine = Fake::new(&home);
        Self { folder, engine }
    }

    fn settings(&self) -> Settings {
        Settings {
            machine: Machine {
                app: "1.2.3".into(),
                kind: "linux".into(),
                home: self.folder.path().join("home"),
                received: self.folder.path().join("door/received"),
            },
            name: "Workshop".into(),
            folder: self.folder.path().join("door"),
            ports: vec![0],
            is_announced: false,
            tailscale: Arc::new(|| None),
            // The phone is on this machine too.
            is_this_machine: Arc::new(|_| false),
        }
    }

    fn door(&self) -> Door {
        Door::open(self.settings(), self.engine.clone()).expect("a door")
    }
}

/// The status once it is as wanted.
async fn until(door: &Door, is_it: impl FnMut(&DoorStatus) -> bool) -> DoorStatus {
    let mut status = door.status();
    let found = tokio::time::timeout(LONG, status.wait_for(is_it)).await;
    found.expect("in time").expect("a door").clone()
}

struct Line {
    socket: TcpStream,
    line: DirectLine,
}

impl Line {
    async fn dial(port: u16) -> Self {
        let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .expect("a line");
        let mut new = Self::on(socket);
        assert_eq!(new.hear().await, Some(Heard::Opened));
        new
    }

    fn on(socket: TcpStream) -> Self {
        let line = DirectLine::new(Side::Dials);
        Self { socket, line }
    }

    async fn send(&mut self) {
        let out = self.line.outgoing();
        // It may be closed at that moment: what is read next says so.
        self.socket.write_all(&out).await.ok();
    }

    /// `None`: the socket is closed.
    async fn hear(&mut self) -> Option<Heard> {
        let hear = async {
            loop {
                self.send().await;
                if let Some(heard) = self.line.next_heard() {
                    return (!matches!(heard, Heard::Over(_))).then_some(heard);
                }
                let mut buffer = [0; 4096];
                match self.socket.read(&mut buffer).await {
                    Ok(0) | Err(_) => self.line.socket_ended(),
                    Ok(count) => self.line.take(&buffer[..count]),
                }
            }
        };
        tokio::time::timeout(LONG, hear).await.expect("in time")
    }

    async fn word(&mut self, word: DirectWord) -> DirectWord {
        self.line.say(&word);
        match self.hear().await {
            Some(Heard::Word(word)) => word,
            other => panic!("{other:?}"),
        }
    }

    /// `None`: that was the end of it.
    async fn said(&mut self) -> Option<Vec<u8>> {
        match self.hear().await {
            Some(Heard::Ours(Said::Line(line))) => Some(line),
            None | Some(Heard::Ours(Said::End)) => None,
            other => panic!("{other:?}"),
        }
    }

    fn begin(&mut self, phone: &Phone) -> DeviceHandshake {
        assert!(self.line.begin_use());
        let binding = self.line.binding().map(str::to_owned);
        let device =
            DeviceHandshake::new(phone.identity.clone(), "Phone", phone.kind, None, binding);
        assert!(self.line.ask(&aere_wire::line(&device.hello())));
        device
    }

    /// The next step that says something about getting in.
    async fn step(&mut self, device: &mut DeviceHandshake) -> Option<DeviceStep> {
        loop {
            let said = self.said().await?;
            let greeting = aere_wire::read::<Greeting>(&said).expect("a greeting");
            match device.receive(&greeting) {
                DeviceStep::Send(greeting) => assert!(self.line.ask(&aere_wire::line(&greeting))),
                DeviceStep::Welcome { host, name, app } => {
                    assert!(self.line.is_now(&host));
                    return Some(DeviceStep::Welcome { host, name, app });
                }
                step => return Some(step),
            }
        }
    }

    async fn event(&mut self) -> Option<Event> {
        let said = self.said().await?;
        aere_wire::read::<Numbered>(&said).expect("an event").event
    }

    /// Passes over all before.
    async fn event_that(&mut self, is_it: impl Fn(&Event) -> bool) -> Event {
        loop {
            let event = self.event().await.expect("it isn't over yet");
            if is_it(&event) {
                return event;
            }
        }
    }
}

/// Allowed by the person, with the page open.
async fn paired(door: &Door, phone: &Phone) -> Line {
    let _page = door.look();
    let port = until(door, |status| status.port.is_some())
        .await
        .port
        .expect("a port");
    let mut line = Line::dial(port).await;
    line.line.say(&DirectWord::Connects {});
    let mut device = line.begin(phone);
    let Some(DeviceStep::ShowCode(code)) = line.step(&mut device).await else {
        panic!("the person is asked");
    };
    let asking = until(door, |status| status.asking.is_some())
        .await
        .asking
        .expect("a question");
    assert_eq!(
        (asking.code.as_str(), asking.name.as_str(), asking.is_phone),
        (code.as_str(), "Phone", true)
    );
    assert_eq!(door.answer(true, code).await, Ok(true));
    assert!(matches!(
        line.step(&mut device).await,
        Some(DeviceStep::Welcome { .. })
    ));
    let status = until(door, |status| status.asking.is_none()).await;
    assert!(status.is_sharing);
    line
}

#[tokio::test]
async fn a_phone_is_allowed_with_its_digits_and_opens_a_chat() {
    let place = Place::new();
    let door = place.door();
    assert_eq!(door.status().borrow().port, None);
    let phone = Phone::new(DeviceKind::Phone);
    let mut line = paired(&door, &phone).await;
    let projects = line
        .event_that(|event| matches!(event, Event::Projects { .. }))
        .await;
    let Event::Projects { projects } = projects else {
        unreachable!();
    };
    assert_eq!(projects.about.map(|about| about.kind), Some("linux".into()));
    assert!(line.line.ask(&aere_wire::line(&watch())));
    line.event_that(|event| matches!(event, Event::Chat { .. }))
        .await;
    let status = until(&door, |status| status.devices.iter().any(|one| one.is_here)).await;
    assert_eq!(
        (status.devices[0].name.as_str(), status.devices[0].is_phone),
        ("Phone", true)
    );

    // The page is closed, and it still comes in. The engine was started anew meanwhile.
    drop(line);
    door.close().await;
    let door = place.door();
    let port = until(&door, |status| status.port.is_some())
        .await
        .port
        .expect("a port");
    let mut line = Line::dial(port).await;
    let mut device = line.begin(&phone);
    let step = line.step(&mut device).await;
    let Some(DeviceStep::Welcome { name, app, .. }) = step else {
        panic!("{step:?}");
    };
    assert_eq!((name.as_str(), app.as_str()), ("Workshop", "1.2.3"));

    // It is taken out of the list.
    let id = phone.identity.id().to_owned();
    assert_eq!(door.remove(id).await, Ok(()));
    let ended = Event::Ended {
        why: Ending::Removed,
    };
    line.event_that(|event| *event == ended).await;
    while line.hear().await.is_some() {}
    let status = until(&door, |status| status.port.is_none()).await;
    assert!(status.devices.is_empty());
}

#[tokio::test]
async fn one_that_nobody_allowed_gets_nothing() {
    let place = Place::new();
    let door = place.door();
    let _page = door.look();
    let port = until(&door, |status| status.port.is_some())
        .await
        .port
        .expect("a port");
    // Without a greeting: its lines are passed over, then it is let go.
    let mut line = Line::dial(port).await;
    assert!(line.line.begin_use());
    for _ in 0..5 {
        assert!(line.line.ask(&aere_wire::line(&watch())));
    }
    assert_eq!(line.said().await, None);

    // It greets, and asks before the person said yes.
    let phone = Phone::new(DeviceKind::Phone);
    let mut line = Line::dial(port).await;
    line.line.say(&DirectWord::Connects {});
    let mut device = line.begin(&phone);
    let Some(DeviceStep::ShowCode(code)) = line.step(&mut device).await else {
        panic!("the person is asked");
    };
    assert!(line.line.ask(&aere_wire::line(&watch())));
    line.send().await;
    assert_eq!(door.answer(false, code).await, Ok(true));
    let step = line.step(&mut device).await;
    assert_eq!(step, Some(DeviceStep::Refused(Refusal::Denied)));
    assert_eq!(line.said().await, None);
    assert!(place.engine.told().is_empty());
    assert!(door.status().borrow().devices.is_empty());
}

#[tokio::test]
async fn a_machine_says_who_it_is_only_while_its_page_is_open() {
    let place = Place::new();
    let door = place.door();
    let phone = Phone::new(DeviceKind::Phone);
    let first = paired(&door, &phone).await;
    let status = until(&door, |status| !status.is_looking).await;
    assert_eq!(status.invite, None);
    let port = status.port.expect("it listens for the phone");
    let mut line = Line::dial(port).await;
    let word = line.word(DirectWord::WhoAreYou {}).await;
    assert_eq!(word, DirectWord::Me { nearby: None });

    let page = door.look();
    until(&door, |status| status.is_looking).await;
    let DirectWord::Me {
        nearby: Some(nearby),
    } = line.word(DirectWord::WhoAreYou {}).await
    else {
        panic!("it says who it is");
    };
    assert_eq!(
        (nearby.name.as_str(), nearby.port),
        ("Workshop", Some(port))
    );
    // It proves that for this line.
    let sign = nearby.sign;
    let DirectWord::ItsMe { proof: Some(proof) } =
        line.word(DirectWord::AreYou { sign: sign.clone() }).await
    else {
        panic!("it is that one");
    };
    let mut device = line.begin(&phone);
    let Some(DeviceStep::Welcome { host, .. }) = line.step(&mut device).await else {
        panic!("it is known");
    };
    assert_eq!(aere_secure::sign_of(&host), sign);
    assert!(is_presence(
        &proof,
        &host,
        line.line.binding().expect("a line")
    ));
    // Without a network there is nowhere to invite to.
    let networks = if_addrs::get_if_addrs().unwrap_or_default();
    let invite = door.status().borrow().invite.clone();
    assert_eq!(
        invite.is_some(),
        !crate::nearby::addresses(&networks).is_empty()
    );
    if let Some(invite) = invite {
        let invite = Invite::read(&invite)
            .expect("an invite")
            .expect("a good one");
        assert_eq!((invite.sign, invite.route.port), (sign, port));
    }
    let mut other = Line::dial(port).await;
    let word = other
        .word(DirectWord::AreYou {
            sign: "0123456789abcdef".into(),
        })
        .await;
    assert_eq!(word, DirectWord::ItsMe { proof: None });
    drop((first, page));
}

#[tokio::test]
async fn sharing_off_sends_everybody_away() {
    let place = Place::new();
    let door = place.door();
    let phone = Phone::new(DeviceKind::Phone);
    let mut line = paired(&door, &phone).await;
    door.share(false).await.expect("saved");
    let ended = Event::Ended {
        why: Ending::SharingOff,
    };
    line.event_that(|event| *event == ended).await;
    let status = until(&door, |status| status.port.is_none()).await;
    assert_eq!((status.is_sharing, status.devices.len()), (false, 1));
    while line.hear().await.is_some() {}
}

#[tokio::test]
async fn a_program_on_this_machine_isnt_heard() {
    let place = Place::new();
    for (is_this_machine, hears) in [
        (Arc::new(crate::is_this_machine) as Arc<_>, None),
        (place.settings().is_this_machine, Some(Heard::Opened)),
    ] {
        let mut settings = place.settings();
        settings.is_this_machine = is_this_machine;
        let door = Door::open(settings, place.engine.clone()).expect("a door");
        let _page = door.look();
        let port = until(&door, |status| status.port.is_some())
            .await
            .port
            .expect("a port");
        let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await;
        let mut line = Line::on(socket.expect("a line"));
        assert_eq!(line.hear().await, hears);
        door.close().await;
    }
}

/// Those who are in don't count among the strangers of their network.
#[tokio::test]
async fn one_that_is_in_leaves_room_for_strangers() {
    let place = Place::new();
    let door = place.door();
    let phone = Phone::new(DeviceKind::Phone);
    let _in = paired(&door, &phone).await;
    let port = door.status().borrow().port.expect("a port");
    let mut others = Vec::new();
    for _ in 0..8 {
        others.push(Line::dial(port).await);
    }
    let over = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await;
    let mut over = Line::on(over.expect("a line"));
    assert_eq!(over.hear().await, None, "eight are enough");
}

/// The digits are on both screens, and the person here closes the page before they press.
#[tokio::test]
async fn the_page_may_be_closed_while_somebody_is_asked_about() {
    let place = Place::new();
    let door = place.door();
    let page = door.look();
    let port = until(&door, |status| status.port.is_some())
        .await
        .port
        .expect("a port");
    let mut line = Line::dial(port).await;
    line.line.say(&DirectWord::Connects {});
    let phone = Phone::new(DeviceKind::Phone);
    let mut device = line.begin(&phone);
    let Some(DeviceStep::ShowCode(code)) = line.step(&mut device).await else {
        panic!("the person is asked");
    };
    until(&door, |status| status.asking.is_some()).await;
    drop(page);
    let status = until(&door, |status| !status.is_looking).await;
    assert!(status.port.is_some() && status.asking.is_some());
    assert_eq!(door.answer(true, code).await, Ok(true));
    let step = line.step(&mut device).await;
    assert!(matches!(step, Some(DeviceStep::Welcome { .. })), "{step:?}");
}

#[tokio::test]
async fn a_port_that_is_taken_is_passed_over() {
    let place = Place::new();
    let other = tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await;
    let other = other.expect("a port");
    let taken = other.local_addr().expect("its address").port();
    let mut settings = place.settings();
    settings.ports = vec![taken, 0];
    let door = Door::open(settings, place.engine.clone()).expect("a door");
    let page = door.look();
    let status = until(&door, |status| status.port.is_some()).await;
    assert_ne!(status.port, Some(taken));
    drop(page);
    door.close().await;

    let mut settings = place.settings();
    settings.ports = vec![taken];
    let door = Door::open(settings, place.engine.clone()).expect("a door");
    let _page = door.look();
    let status = until(&door, |status| status.problem.is_some()).await;
    assert_eq!((status.port, status.invite), (None, None));
    door.close().await;
}

#[tokio::test]
async fn the_list_is_written_when_it_changes_and_not_when_somebody_knocks() {
    let place = Place::new();
    let door = place.door();
    let file = place.folder.path().join("door/devices.json");
    // Something in its place.
    std::fs::create_dir(&file).expect("a folder");
    assert_eq!(door.share(true).await, Err(crate::Unsaved));
    until(&door, |status| status.problem.is_some()).await;
    std::fs::remove_dir(&file).expect("it is empty");
    assert_eq!(door.share(true).await, Ok(()));
    until(&door, |status| status.problem.is_none()).await;
    assert!(file.is_file());

    std::fs::remove_file(&file).expect("it is there");
    let mut seat = door.attach().await.expect("a seat");
    let phone = Phone::new(DeviceKind::Phone);
    let device = DeviceHandshake::new(phone.identity.clone(), "Phone", phone.kind, None, None);
    seat.hear_line(aere_wire::line(&device.hello())).await;
    seat.next_line().await.expect("a greeting");
    drop(seat);
    door.close().await;
    assert!(!file.exists());
}

#[tokio::test]
async fn over_ssh_the_same_is_said_without_a_port() {
    let place = Place::new();
    let door = place.door();
    let phone = Phone::new(DeviceKind::Phone);
    // Nobody shares yet.
    let mut seat = door.attach().await.expect("a seat");
    let said = seat.next_line().await.expect("a word");
    let why = Refusal::SharingOff;
    assert_eq!(aere_wire::read(&said), Some(Greeting::Refused { why }));
    assert_eq!(seat.next_line().await, None);

    door.share(true).await.expect("saved");
    let mut seat = door.attach().await.expect("a seat");
    let mut device = DeviceHandshake::new(phone.identity.clone(), "Phone", phone.kind, None, None);
    seat.hear_line(aere_wire::line(&device.hello())).await;
    loop {
        let said = seat.next_line().await.expect("it goes on");
        let greeting = aere_wire::read::<Greeting>(&said).expect("a greeting");
        match device.receive(&greeting) {
            DeviceStep::Send(greeting) => seat.hear_line(aere_wire::line(&greeting)).await,
            DeviceStep::ShowCode(code) => {
                until(&door, |status| status.asking.is_some()).await;
                assert_eq!(door.answer(true, code).await, Ok(true));
            }
            DeviceStep::Welcome { .. } => break,
            step => panic!("{step:?}"),
        }
    }
    seat.hear_line(aere_wire::line(&Asked::Ping {})).await;
    loop {
        let said = seat.next_line().await.expect("it goes on");
        let event = aere_wire::read::<Numbered>(&said).expect("an event").event;
        if event == Some(Event::Pong {}) {
            break;
        }
    }
    let status = door.status().borrow().clone();
    assert_eq!((status.port, status.devices.len()), (None, 1));
    drop(seat);
    until(&door, |status| {
        status.devices.iter().all(|one| !one.is_here)
    })
    .await;
}

#[tokio::test]
async fn the_file_with_the_devices_is_the_persons_own_and_nothing_can_be_put_into_it() {
    let place = Place::new();
    let door = place.door();
    let phone = Phone::new(DeviceKind::Phone);
    drop(paired(&door, &phone).await);
    door.close().await;
    let file = place.folder.path().join("door/devices.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("it is there")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().expect("a folder")), 0o700);
    }
    let text = std::fs::read_to_string(&file).expect("the file");
    // Another key in place of the phone's.
    let other = Phone::new(DeviceKind::Phone);
    let changed = text.replace(phone.identity.id(), other.identity.id());
    assert_ne!(changed, text);
    std::fs::write(&file, changed).expect("written");
    let door = place.door();
    let mut seat = door.attach().await.expect("a seat");
    let mut device = DeviceHandshake::new(other.identity.clone(), "Phone", other.kind, None, None);
    seat.hear_line(aere_wire::line(&device.hello())).await;
    let code = loop {
        let said = seat.next_line().await.expect("it goes on");
        let greeting = aere_wire::read::<Greeting>(&said).expect("a greeting");
        match device.receive(&greeting) {
            DeviceStep::Send(greeting) => seat.hear_line(aere_wire::line(&greeting)).await,
            DeviceStep::ShowCode(code) => break code,
            step => panic!("{step:?}"),
        }
    };
    assert!(!code.is_empty(), "it is asked about");

    // A file that can't be read is an empty list.
    drop(seat);
    door.close().await;
    std::fs::write(&file, "{\"devices\": 5").expect("written");
    let door = place.door();
    door.share(true).await.expect("saved");
    assert!(door.status().borrow().devices.is_empty());
}
