// Added for Aere Agents.
//! Real shells, as the person's other devices use them.

use crate::BusMsg;
use crate::device_shells::ShellRead;
use crate::terminals::{Opened, Terminals};
use loft_protocol::TerminalId;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::{self, Receiver};

/// Long enough for a busy machine; only a hung test waits for it.
const HUNG: Duration = Duration::from_secs(60);
const PHONE: &str = "phone";

struct Room {
    all: Terminals,
    bus: Receiver<BusMsg>,
    dir: tempfile::TempDir,
}

impl Room {
    fn new() -> Self {
        let (to, bus) = broadcast::channel(4096);
        Self {
            all: Terminals::new(to),
            bus,
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn env(&self) -> HashMap<String, String> {
        let home = self.dir.path().to_string_lossy().into_owned();
        let env = [
            ("SHELL", "/bin/sh".to_owned()),
            ("PATH", "/usr/bin:/bin".to_owned()),
            ("PS1", "$ ".to_owned()),
            ("HOME", home),
        ];
        env.map(|(name, value)| (name.to_owned(), value)).into()
    }

    fn open(&self, key: &str) -> TerminalId {
        self.open_of(PHONE, key)
    }

    fn open_of(&self, owner: &str, key: &str) -> TerminalId {
        let id = TerminalId::new();
        let opened = Opened {
            owner: owner.into(),
            project: None,
        };
        let place = (self.dir.path(), (80, 24));
        let made = self
            .all
            .open_for(id.clone(), opened, place, key.into(), &self.env());
        made.unwrap();
        id
    }

    fn types(&self, id: &TerminalId, text: &str) -> tokio::sync::oneshot::Receiver<()> {
        let goes_on = Arc::new(AtomicBool::new(false));
        self.all.type_from_afar(id, text.into(), goes_on)
    }

    /// Looks again whenever something happened.
    async fn until<T>(&mut self, mut found: impl FnMut(&Terminals) -> Option<T>) -> T {
        let found = async {
            loop {
                if let Some(found) = found(&self.all) {
                    return found;
                }
                // (It may be more than the test keeps up with.)
                let told = self.bus.recv().await;
                assert!(!matches!(told, Err(RecvError::Closed)));
            }
        };
        tokio::time::timeout(HUNG, found).await.expect("in time")
    }

    async fn says(&mut self, id: &TerminalId, text: &str) {
        self.until(|all| wrote(all, id).contains(text).then_some(()))
            .await;
    }

    async fn hears<T>(&mut self, mut is_it: impl FnMut(BusMsg) -> Option<T>) -> T {
        let heard = async {
            loop {
                let told = self.bus.recv().await.expect("something happens");
                if let Some(found) = is_it(told) {
                    return found;
                }
            }
        };
        tokio::time::timeout(HUNG, heard).await.expect("in time")
    }
}

fn wrote(all: &Terminals, id: &TerminalId) -> String {
    match all.read(id, 0, usize::MAX) {
        ShellRead::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_device_reads_on_where_it_was() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    room.types(&id, "printf 'o%se\\n' n\r").await.ok();
    room.says(&id, "one").await;
    let first = room.all.beginning(&id, None).unwrap();
    assert_eq!((first.place, first.is_cut), (0, false));
    assert_eq!(first.modes, "");
    // What came since, and no more at once than it asked for.
    let have = room.all.beginning(&id, Some(first.end)).unwrap();
    assert_eq!((have.place, have.is_cut), (first.end, false));
    let two = room.all.read(&id, 0, 2);
    assert!(matches!(two, ShellRead::Bytes(bytes) if bytes.len() == 2));
    // A place that this shell hasn't come to: from the start.
    let wrong = room.all.beginning(&id, Some(u64::MAX)).unwrap();
    assert_eq!(wrong.place, 0);
    let past = room.all.read(&id, u64::MAX, 10);
    assert_eq!(past, ShellRead::Bytes(Vec::new()));
}

/// Somebody who comes to a program that filled the window long ago needs what
/// it switched on then.
#[tokio::test]
async fn a_late_device_hears_what_is_switched_on() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    let line = "stty -echo; printf '\\033[?1049h\\033[?25l'; \
                yes 0123456789012345678901234567890123456789 | head -c 9000000; echo; echo d''one\r";
    room.types(&id, line).await.ok();
    let mut end = 0;
    let has_all = async {
        loop {
            match room.bus.recv().await {
                Ok(BusMsg::TerminalOutput { end: now, .. }) => end = now,
                Err(RecvError::Closed) => panic!("it goes on"),
                _ => {}
            }
            // (A prompt comes after it, and a Mac's has the computer's whole name.)
            let last = room.all.read(&id, end.saturating_sub(1_000), 1_000);
            if matches!(last, ShellRead::Bytes(last) if last.windows(4).any(|it| it == b"done")) {
                return;
            }
        }
    };
    let is_there = tokio::time::timeout(HUNG, has_all).await;
    let begins = room.all.beginning(&id, None).unwrap();
    if is_there.is_err() {
        let last = room.all.read(&id, begins.end.saturating_sub(500), 500);
        let ShellRead::Bytes(last) = last else {
            panic!("{last:?}");
        };
        let last = String::from_utf8_lossy(&last);
        panic!("in time: heard of {end}, wrote {}: {last:?}", begins.end);
    }
    assert!(begins.is_cut && begins.end - begins.place <= 2 * 1024 * 1024);
    assert_eq!(begins.modes, "\u{1b}[?25l\u{1b}[?1049h");
    // It begins with a whole line.
    let line = room.all.read(&id, begins.place, 10);
    assert_eq!(line, ShellRead::Bytes(b"0123456789".to_vec()));
    // Its start isn't kept any more.
    assert_eq!(room.all.read(&id, 0, 10), ShellRead::Behind);
    let late = room.all.beginning(&id, Some(0)).unwrap();
    assert_eq!(late.place, begins.place);
}

/// Said for each time it wrote, that would fill the bus, and every chat on it
/// would start over.
#[tokio::test]
async fn one_that_writes_without_end_leaves_room_for_the_others() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    let began = std::time::Instant::now();
    let line = "yes 0123456789 | head -c 30000000; exit\r";
    room.types(&id, line).await.ok();
    // Nobody hears it meanwhile.
    let all = &room.all;
    let ends = async {
        while all.is_running(&id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(HUNG, ends).await.expect("in time");
    let most = began.elapsed().as_millis() / 4 + 10;
    let (mut count, mut last) = (0, 0);
    let is_over = |told| match told {
        BusMsg::TerminalOutput { end, .. } => {
            (count, last) = (count + 1, end);
            None
        }
        BusMsg::TerminalExited { .. } => Some(()),
        _ => None,
    };
    room.hears(is_over).await;
    assert!(count <= most, "{count} of {most}");
    // What it wrote last was said before its end.
    assert_eq!(room.all.beginning(&id, None).unwrap().end, last);
    assert!(last > 30_000_000);
}

#[tokio::test]
async fn it_says_which_program_runs() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    let one = room.all.listed().remove(0);
    assert_eq!((one.name.as_str(), one.is_busy), ("sh", false));
    assert_eq!(one.opened.unwrap().owner, PHONE);
    room.types(&id, "echo r''uns; exec 3>&1; cat\r").await.ok();
    room.says(&id, "runs").await;
    // (`cat` says nothing by itself: what is typed comes back from it.)
    let mut round = 0;
    loop {
        round += 1;
        room.types(&id, &format!("round{round}\r")).await.ok();
        let line = format!("round{round}\r\nround{round}");
        room.says(&id, &line).await;
        let one = room.all.listed().remove(0);
        if (one.name.as_str(), one.is_busy) == ("cat", true) {
            break;
        }
    }
}

#[tokio::test]
async fn what_was_typed_ends_with_the_yes() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    let is_over = Arc::new(AtomicBool::new(true));
    let typed = room
        .all
        .type_from_afar(&id, b"echo n''ever\r".to_vec(), is_over);
    // It is done with, and none of it is in.
    assert!(typed.await.is_err());
    room.types(&id, "echo a''fter\r").await.ok();
    room.says(&id, "after").await;
    assert!(!wrote(&room.all, &id).contains("ever"));
    // Nor is anybody held up by one that is gone.
    room.all.close(&id).unwrap();
    assert!(room.types(&id, "x").await.is_err());
}

/// A program that reads nothing: neither the one who types nor another
/// terminal waits for it.
#[tokio::test]
async fn one_that_doesnt_read_holds_nobody_up() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    room.types(&id, "stty raw -echo; echo r''eady; exec sleep 1000\r")
        .await
        .ok();
    room.says(&id, "ready").await;
    let is_over = Arc::new(AtomicBool::new(false));
    let much = vec![b'x'; 1024 * 1024];
    let mut typed = room.all.type_from_afar(&id, much, is_over.clone());
    assert!(typed.try_recv().is_err());
    let other = room.open("home#at:2");
    room.types(&other, "echo o''ther\r").await.ok();
    room.says(&other, "other").await;
    is_over.store(true, Ordering::SeqCst);
    room.all.close(&id).unwrap();
    let ended = tokio::time::timeout(HUNG, typed).await;
    assert!(ended.is_ok(), "it isn't waited for any more");
}

#[tokio::test]
async fn it_has_the_size_of_the_window_in_use() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    let sized = |told: BusMsg| match told {
        BusMsg::TerminalSized {
            cols,
            rows,
            is_elsewhere,
            ..
        } => Some((cols, rows, is_elsewhere)),
        _ => None,
    };
    room.all.beginning(&id, None).unwrap();
    room.all.use_elsewhere(&id, (50, 20));
    assert_eq!(room.hears(sized).await, (50, 20, true));
    room.types(&id, "stty size\r").await.ok();
    room.says(&id, "20 50").await;
    // The person works at this computer again.
    room.all.resize(&id, 100, 30, true).unwrap();
    assert_eq!(room.hears(sized).await, (100, 30, false));
    room.all.use_elsewhere(&id, (50, 20));
    assert_eq!(room.hears(sized).await, (50, 20, true));
    // Nobody looks from there any more.
    room.all.leave(&id);
    assert_eq!(room.hears(sized).await, (50, 20, false));
    assert!(!room.all.is_watched(&id));
}

/// What a window here does by itself is no use of it by the person.
#[tokio::test]
async fn only_the_person_takes_it_from_a_device() {
    let mut room = Room::new();
    let id = room.open("home#at:1");
    let sized = |told: BusMsg| match told {
        BusMsg::TerminalSized {
            cols,
            rows,
            is_elsewhere,
            ..
        } => Some((cols, rows, is_elsewhere)),
        _ => None,
    };
    room.all.beginning(&id, None).unwrap();
    room.all.use_elsewhere(&id, (50, 20));
    assert_eq!(room.hears(sized).await, (50, 20, true));
    // It left and is back at once. A window here heard the first, and takes
    // its own size again.
    room.all.leave(&id);
    assert_eq!(room.hears(sized).await, (50, 20, false));
    room.all.beginning(&id, None).unwrap();
    room.all.use_elsewhere(&id, (50, 20));
    room.all.resize(&id, 100, 30, false).unwrap();
    room.all.input(&id, b"\x1b[0n", true).unwrap();
    assert!(!room.all.is_used_here(&id));
    let shown = room.all.reattach("home#at:1", 100, 30).unwrap();
    assert_eq!((shown.cols, shown.rows, shown.is_elsewhere), (50, 20, true));
    assert_eq!(room.hears(sized).await, (50, 20, true));
    // The person goes into it: nothing else was said until then.
    room.all.resize(&id, 100, 30, true).unwrap();
    assert_eq!(room.hears(sized).await, (100, 30, false));
    assert!(room.all.is_used_here(&id));

    // Nobody uses it elsewhere: a window has the size it likes, and whoever
    // types is there.
    room.all.use_elsewhere(&id, (50, 20));
    room.all.leave(&id);
    room.all.resize(&id, 100, 30, false).unwrap();
    let listed = &room.all.listed()[0];
    assert_eq!((listed.info.cols, listed.info.rows), (100, 30));
    assert!(!room.all.is_used_here(&id));
    // Going into it is enough, with the size it has already.
    room.all.resize(&id, 100, 30, true).unwrap();
    assert!(room.all.is_used_here(&id));
    room.all.use_elsewhere(&id, (50, 20));
    room.all.leave(&id);
    room.all.input(&id, b"\r", false).unwrap();
    assert!(room.all.is_used_here(&id));
}

#[tokio::test]
async fn one_that_ended_isnt_opened_again() {
    let mut room = Room::new();
    let (ends, closed) = (room.open("home#at:1"), room.open("home#at:2"));
    assert!(room.all.is_running(&ends) && room.all.is_running(&closed));
    room.types(&ends, "exit 3\r").await.ok();
    let code = |told: BusMsg| match told {
        BusMsg::TerminalExited { code, .. } => Some(code),
        _ => None,
    };
    assert_eq!(room.hears(code).await, Some(3));
    room.all.close(&closed).unwrap();
    assert_eq!(room.all.may_open(&ends), Err(false));
    assert_eq!(room.all.may_open(&closed), Err(false));
    assert_eq!(room.all.may_open(&TerminalId::new()), Ok(()));
    assert!(room.all.listed().is_empty());
    // What it wrote can still be read.
    assert!(room.all.beginning(&ends, None).is_some());
}

#[tokio::test]
async fn a_device_that_is_taken_out_takes_its_own_along() {
    let mut room = Room::new();
    let (its, of_another) = (room.open("home#at:1"), room.open_of("mac", "home#at:2"));
    let dir = room.dir.path().to_owned();
    let env = room.env();
    let opened = room.all.open(&dir, (80, 24), None, None, &env);
    let of_here = opened.unwrap().id;
    room.all.close_of_device(Some(PHONE));
    assert!(!room.all.is_running(&its));
    assert!(room.all.is_running(&of_another) && room.all.is_running(&of_here));
    room.all.close_of_device(None);
    assert!(!room.all.is_running(&of_another) && room.all.is_running(&of_here));
    room.until(|all| (all.listed().len() == 1).then_some(()))
        .await;
}

#[tokio::test]
async fn devices_have_so_many_and_no_more() {
    let room = Room::new();
    for count in 0..super::terminals::MAX_OF_DEVICES {
        assert_eq!(room.all.may_open(&TerminalId::new()), Ok(()), "{count}");
        room.open(&format!("home#at:{count}"));
    }
    assert_eq!(room.all.may_open(&TerminalId::new()), Err(true));
    room.all.close_of_device(None);
    assert_eq!(room.all.may_open(&TerminalId::new()), Ok(()));
}

/// The chat they were opened in went on as another one.
#[tokio::test]
async fn those_of_devices_go_on_with_their_chat() {
    let room = Room::new();
    let id = room.open("thread:old#at:1");
    let dir = room.dir.path().to_owned();
    let key = Some("thread:old#main".to_owned());
    let opened = room.all.open(&dir, (80, 24), key, None, &room.env());
    let of_here = opened.unwrap().id;
    room.all.move_of_devices("thread:old#at:", "thread:new#at:");
    let ids = |prefix| -> Vec<_> {
        let found = room.all.list_prefix(prefix).into_iter();
        found.map(|one| one.id).collect()
    };
    assert_eq!(ids("thread:new#"), [id]);
    assert_eq!(ids("thread:old#"), [of_here]);
}
