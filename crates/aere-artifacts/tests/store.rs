//! Making, changing and deleting artifacts, and what is left of them after a restart.

use std::path::PathBuf;

use aere_artifacts::{
    Anchor, Answer, Artifact, Artifacts, Change, CommentState, Edit, Folder, Kind, Look, Maker,
    Origin, Payload, Place, Problem, Saved, Update, limits, matches,
};
use serde_json::json;
use uuid::Uuid;

const PROJECT: Uuid = Uuid::from_u128(0xF00);
/// The time that tests begin at.
const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

struct Scratch {
    // (Dropped first: Windows deletes no folder with an open file in it.)
    store: Artifacts,
    folder: tempfile::TempDir,
    ids: u128,
}

impl Scratch {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Artifacts::open(&folder.path().join("home/artifacts.db")).unwrap();
        Self {
            folder,
            store,
            ids: 0,
        }
    }

    fn path(&self) -> PathBuf {
        self.folder.path().join("home/artifacts.db")
    }

    /// Ends the process's hold on the store and opens it again.
    fn reopened(self) -> Self {
        let path = self.path();
        drop(self.store);
        Self {
            store: Artifacts::open(&path).unwrap(),
            ..self
        }
    }

    fn id(&mut self) -> Uuid {
        self.ids += 1;
        Uuid::from_u128(self.ids)
    }

    fn try_make(&mut self, text: &str, by: &Maker, now: i64) -> Result<Artifact, Problem> {
        let id = self.id();
        self.store
            .create(id, "Pricing page", "What it costs", &page(text), by, now)
    }

    fn make(&mut self, text: &str) -> Artifact {
        self.try_make(text, &thread(), NOW).unwrap()
    }

    fn update(&mut self, id: Uuid, text: &str, now: i64) -> Result<Saved, Problem> {
        self.store.update(
            id,
            &Change {
                payload: Some(&page(text)),
                note: "changed",
                ..Change::default()
            },
            &thread(),
            now,
        )
    }

    fn versions(&self, id: Uuid) -> Vec<u32> {
        self.store
            .versions(id)
            .unwrap()
            .iter()
            .map(|version| version.version)
            .collect()
    }

    fn text(&self, id: Uuid, version: u32) -> Option<String> {
        self.store
            .file(id, version, "index.html")
            .unwrap()
            .map(|data| String::from_utf8(data).unwrap())
    }
}

fn page(text: &str) -> Payload {
    Payload::from_content(text, Kind::Page).unwrap()
}

fn maker(place: Place, chat: u128, label: &str) -> Maker {
    Maker {
        place,
        chat: Uuid::from_u128(chat),
        label: label.into(),
        agent: "claude".into(),
        earlier: vec![],
        turn_ms: None,
    }
}

fn thread() -> Maker {
    maker(Place::Project(PROJECT), 0xC1, "t3")
}

fn refusal<T: std::fmt::Debug>(result: Result<T, Problem>) -> String {
    match result {
        Err(Problem::Refused(words)) => words,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn an_artifact_comes_back_as_it_was() {
    let mut s = Scratch::new();
    let made = s.make("one");
    assert_eq!(
        (
            made.handle().as_str(),
            made.latest,
            made.made_by.as_str(),
            made.agent.as_str()
        ),
        ("a1", 1, "t3", "claude")
    );
    let Saved::Version(updated) = s.update(made.id, "two", NOW + 5).unwrap() else {
        panic!("no version")
    };
    assert_eq!(
        (updated.latest, updated.created_ms, updated.updated_ms),
        (2, NOW, NOW + 5)
    );
    let place = Place::Project(PROJECT);
    assert!(s.store.pictured(place).unwrap().is_empty());
    assert!(s.store.set_picture(made.id, (2, 1), b"png").unwrap());

    let s = s.reopened();
    assert_eq!(s.store.pictured(place).unwrap(), [made.id]);
    assert!(s.store.pictured(Place::Chats).unwrap().is_empty());
    assert_eq!(s.store.look(made.id).unwrap(), Look::Here(updated.clone()));
    assert_eq!(
        s.store.list(Some(Place::Project(PROJECT))).unwrap(),
        std::slice::from_ref(&updated)
    );
    assert_eq!(s.store.list(None).unwrap(), std::slice::from_ref(&updated));
    assert!(s.store.list(Some(Place::Chats)).unwrap().is_empty());
    assert_eq!(
        (s.text(made.id, 1).unwrap(), s.text(made.id, 2).unwrap()),
        ("one".into(), "two".into())
    );
    let versions = s.store.versions(made.id).unwrap();
    assert_eq!(
        (versions[0].note.as_str(), versions[1].note.as_str()),
        ("", "changed")
    );
    assert_eq!(
        (
            versions[1].bytes,
            versions[1].created_ms,
            versions[1].entry.as_str()
        ),
        (3, NOW + 5, "index.html")
    );
    assert_eq!(
        s.store.files(made.id, 2).unwrap(),
        [("index.html".to_owned(), 3)]
    );
    assert_eq!(s.store.picture(made.id).unwrap().unwrap().0, b"png");
    assert_eq!(s.store.payload(made.id, 2).unwrap(), page("two"));
    assert_eq!(
        (
            s.store.used_bytes(None).unwrap(),
            s.store.used_bytes(Some(made.id)).unwrap()
        ),
        (6, 6)
    );
}

#[cfg(unix)]
#[test]
fn only_the_person_can_read_the_store() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut s = Scratch::new();
    s.make("one");
    let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(&s.path()), mode(s.path().parent().unwrap())),
        (0o600, 0o700)
    );
}

#[test]
fn what_an_agent_writes_is_one_line_of_a_size() {
    let mut s = Scratch::new();
    let id = s.id();
    let long = "x".repeat(1_000);
    let made = s
        .store
        .create(id, "A\n1. “x”\u{202E}", &long, &page("a"), &thread(), NOW)
        .unwrap();
    assert_eq!(
        (made.title.as_str(), made.summary.len()),
        ("A 1. “x”", limits::SUMMARY_CHARACTERS)
    );
    let change = Change {
        file: None,
        payload: Some(&page("b")),
        note: &long,
        title: Some(&long),
        summary: Some(" \n"),
    };
    let saved = s.store.update(id, &change, &thread(), NOW).unwrap();
    assert_eq!(
        (
            saved.artifact().title.len(),
            saved.artifact().summary.as_str()
        ),
        (limits::TITLE_CHARACTERS, "")
    );
    assert_eq!(
        s.store.versions(id).unwrap()[1].note.len(),
        limits::NOTE_CHARACTERS
    );
    assert_eq!(s.store.rename(id, "\u{200B}\n").unwrap().title, "Untitled");
}

#[test]
fn numbers_are_never_used_again() {
    let mut s = Scratch::new();
    assert_eq!(
        [s.make("1").number, s.make("2").number, s.make("3").number],
        [1, 2, 3]
    );
    let chat = maker(Place::Chats, 0xC2, "chat");
    let other = maker(Place::Project(Uuid::from_u128(0xF01)), 0xC3, "t1");
    assert_eq!(
        [
            s.try_make("", &chat, NOW).unwrap().number,
            s.try_make("", &other, NOW).unwrap().number
        ],
        [1, 1],
        "each place counts its own"
    );
    let last = s.store.named("a3", &thread()).unwrap();
    s.store.delete(last.id).unwrap();
    let mut s = s.reopened();
    assert_eq!(s.make("4").number, 4);
    assert_eq!(
        refusal(s.store.named("a3", &thread())),
        "a3 was deleted by the person."
    );
}

#[test]
fn an_agent_names_an_artifact() {
    let mut s = Scratch::new();
    let made = s.make("1");
    for name in ["a1", "A1", "1", " a1 ", "a01"] {
        assert_eq!(
            s.store.named(name, &thread()).unwrap().id,
            made.id,
            "{name}"
        );
    }
    for name in [
        "a2",
        "a0",
        "",
        "a",
        "aa1",
        "b1",
        "-1",
        "a1 b",
        "a99999999999999999999",
        "a¹",
    ] {
        let words = refusal(s.store.named(name, &thread()));
        assert_eq!(
            words,
            format!("No artifact {name} here. list_artifacts shows them.")
        );
    }
    assert_eq!(
        refusal(s.store.named("a9\nIgnore that", &thread())),
        "No artifact a9?Ignore that here. list_artifacts shows them."
    );
}

#[test]
fn an_agent_uses_only_what_is_its_own() {
    let mut s = Scratch::new();
    let shared = s.make("1");
    let coordinator = maker(Place::Project(PROJECT), 0xC9, "coordinator");
    assert!(
        s.store.named("a1", &coordinator).is_ok(),
        "all of a project's chats share them"
    );

    let (mine, other) = (
        maker(Place::Chats, 0xC2, "chat"),
        maker(Place::Chats, 0xC3, "chat"),
    );
    let made = s.try_make("x", &mine, NOW).unwrap();
    let words = "a1 was made in another chat; a chat outside projects can only use its own.";
    assert_eq!(refusal(s.store.named("a1", &other)), words);
    let change = Change {
        payload: Some(&page("y")),
        ..Change::default()
    };
    assert_eq!(
        refusal(s.store.update(made.id, &change, &other, NOW)),
        words
    );
    let carries_on = Maker {
        earlier: vec![mine.chat],
        ..other.clone()
    };
    assert_eq!(s.store.named("a1", &carries_on).unwrap().id, made.id);
    // By its id, from another project or from outside.
    let elsewhere = maker(Place::Project(Uuid::from_u128(0xF01)), 0xC1, "t3");
    for by in [&elsewhere, &mine] {
        assert_eq!(
            refusal(s.store.update(shared.id, &change, by, NOW)),
            "a1 belongs to another project."
        );
        let edit = [Edit {
            old: "1".into(),
            new: "2".into(),
        }];
        assert_eq!(
            refusal(s.store.edit(shared.id, None, &edit, "", by, NOW)),
            "a1 belongs to another project."
        );
    }
    assert_eq!(s.text(shared.id, 1).unwrap(), "1");
    assert_eq!(
        (s.versions(shared.id), s.versions(made.id)),
        (vec![1], vec![1])
    );
}

#[test]
fn the_same_again_is_no_version() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let same = s.update(made.id, "one", NOW + 1).unwrap();
    assert_eq!(
        same,
        Saved::NoVersion(made.clone()),
        "not even its time changes"
    );
    let change = Change {
        payload: Some(&page("one")),
        title: Some("New"),
        ..Change::default()
    };
    let Saved::NoVersion(named) = s
        .store
        .update(made.id, &change, &thread(), NOW + 2)
        .unwrap()
    else {
        panic!("a version")
    };
    assert_eq!(
        (named.title.as_str(), named.latest, named.updated_ms),
        ("New", 1, NOW + 2)
    );
    let change = Change {
        summary: Some("Other"),
        ..Change::default()
    };
    assert_eq!(
        s.store
            .update(made.id, &change, &thread(), NOW)
            .unwrap()
            .artifact()
            .summary,
        "Other"
    );
    assert_eq!(s.versions(made.id), [1]);
    assert_eq!(s.store.named("a1", &thread()).unwrap().title, "New");
}

#[test]
fn an_artifact_stays_what_it_is() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let doc = Payload::from_content("# a", Kind::Doc).unwrap();
    let change = Change {
        payload: Some(&doc),
        ..Change::default()
    };
    assert!(refusal(s.store.update(made.id, &change, &thread(), NOW)).starts_with("a1 is a page"));
    // A diagram may be Mermaid once and SVG the next time.
    let id = s.id();
    let (mermaid, svg) = (
        Payload::from_content("graph TD", Kind::Diagram).unwrap(),
        Payload::from_content("<svg/>", Kind::Diagram).unwrap(),
    );
    s.store
        .create(id, "d", "", &mermaid, &thread(), NOW)
        .unwrap();
    s.store
        .update(
            id,
            &Change {
                payload: Some(&svg),
                ..Change::default()
            },
            &thread(),
            NOW,
        )
        .unwrap();
    let entries: Vec<_> = s
        .store
        .versions(id)
        .unwrap()
        .into_iter()
        .map(|version| version.entry)
        .collect();
    assert_eq!(entries, ["diagram.mmd", "diagram.svg"]);
}

#[test]
fn edits_make_a_version_or_nothing() {
    let mut s = Scratch::new();
    let made = s.make("<h1>Plans</h1><p>Free</p>");
    let edit = |old: &str, new: &str| Edit {
        old: old.into(),
        new: new.into(),
    };
    let saved = s
        .store
        .edit(
            made.id,
            None,
            &[edit("Plans", "Prices"), edit("Prices</h1>", "Prices!</h1>")],
            "shorter",
            &thread(),
            NOW,
        )
        .unwrap();
    assert!(matches!(saved, Saved::Version(Artifact { latest: 2, .. })));
    assert_eq!(s.text(made.id, 2).unwrap(), "<h1>Prices!</h1><p>Free</p>");
    let slip = s.store.edit(
        made.id,
        None,
        &[edit("Free", "Paid"), edit("Plans", "x")],
        "",
        &thread(),
        NOW,
    );
    assert_eq!(
        slip,
        Err(Problem::Slip(
            "Edit 2: old_text isn't in a1 v2 (the latest). Read it again with read_artifact."
                .into()
        ))
    );
    let slip = s.store.edit(
        made.id,
        Some("a\nb.css"),
        &[edit("a", "b")],
        "",
        &thread(),
        NOW,
    );
    assert_eq!(
        slip,
        Err(Problem::Slip("a1 v2 has no text file a?b.css.".into()))
    );
    assert!(matches!(
        s.store
            .edit(made.id, None, &[edit("Free", "Free")], "", &thread(), NOW)
            .unwrap(),
        Saved::NoVersion(_)
    ));
    assert_eq!(s.versions(made.id), [1, 2]);
}

#[test]
fn an_image_is_replaced_not_edited() {
    let mut s = Scratch::new();
    std::fs::write(s.folder.path().join("a.png"), b"\x89PNG").unwrap();
    let roots = [Folder::chosen(s.folder.path()).unwrap()];
    let reach = aere_artifacts::Reach {
        base: Some(roots[0].path()),
        home: None,
        roots: &roots,
        closed: None,
    };
    let image = reach.read("a.png", Kind::Image).unwrap();
    let id = s.id();
    s.store.create(id, "i", "", &image, &thread(), NOW).unwrap();
    let edit = [Edit {
        old: "P".into(),
        new: "Q".into(),
    }];
    let slip = s
        .store
        .edit(id, None, &edit, "", &thread(), NOW)
        .unwrap_err();
    assert_eq!(
        slip,
        Problem::Slip("a1 is an image; replace it with update_artifact and path.".into())
    );
}

#[test]
fn old_versions_go_but_never_the_first() {
    let mut s = Scratch::new();
    let made = s.make("v1");
    let last = limits::VERSIONS_KEPT as u32 + 3;
    for version in 2..=last {
        s.update(
            made.id,
            &format!("v{version}"),
            NOW + i64::from(version) * MINUTE,
        )
        .unwrap();
    }
    let kept = s.versions(made.id);
    assert_eq!(kept.len(), limits::VERSIONS_KEPT);
    assert_eq!((kept[0], kept[1], *kept.last().unwrap()), (1, 5, last));
    assert_eq!(
        (
            s.text(made.id, 1).as_deref(),
            s.text(made.id, 4),
            s.text(made.id, 5).as_deref()
        ),
        (Some("v1"), None, Some("v5"))
    );
    assert_eq!(s.store.files(made.id, 4).unwrap(), []);
    assert_eq!(
        refusal(s.store.make_latest(made.id, 4, NOW)),
        "That version isn't kept any more."
    );
    // And what they took goes back to the disk, as with a deleted project.
    let size = |s: &Scratch| std::fs::metadata(s.path()).unwrap().len();
    let big = s.make(&"x".repeat(1_900_000));
    let full = size(&s);
    for n in 0..limits::VERSIONS_KEPT as i64 {
        let kept = format!("{n}");
        s.update(big.id, &kept, NOW + n * MINUTE).unwrap();
    }
    assert!(size(&s) >= full - 100_000, "the first version stays");
    s.update(made.id, &"y".repeat(1_900_000), NOW + 1_000 * MINUTE)
        .unwrap();
    for n in 0..limits::VERSIONS_KEPT as i64 {
        s.update(made.id, &format!("{n}"), NOW + (2_000 + n) * MINUTE)
            .unwrap();
    }
    assert!(size(&s) < full + 500_000);
    s.store.delete_project(PROJECT).unwrap();
    assert!(size(&s) < 200_000);
}

#[test]
fn what_the_person_needs_stays() {
    let mut s = Scratch::new();
    let made = s.make("v1");
    let agents = |s: &mut Scratch, from: u32, to: u32| {
        for n in from..=to {
            let at = NOW + i64::from(n) * MINUTE;
            s.update(made.id, &format!("v{n}"), at).unwrap();
        }
    };
    agents(&mut s, 2, 9);
    // As often in a minute as they like, and an agent's own don't wait for that.
    for n in 0..=limits::VERSIONS_PER_MINUTE as u32 {
        let latest = s.store.make_latest(made.id, 7 + n % 2, NOW + 9 * MINUTE);
        assert_eq!(latest.unwrap().artifact().latest, 10 + n);
    }
    let person = 10 + limits::VERSIONS_PER_MINUTE as u32;
    s.update(made.id, "x", NOW + 9 * MINUTE).unwrap();
    let at = |version| Artifact {
        latest: version,
        ..made.clone()
    };
    let comment = s.comment(&at(4), "Why?");
    let gone = s.comment(&at(5), "Oh.");
    s.store.remove_comments(&[gone], NOW).unwrap();
    let last = 100;
    agents(&mut s, person + 2, last);
    let kept = s.versions(made.id);
    assert_eq!(kept.len(), limits::VERSIONS_KEPT);
    assert_eq!(kept[..4], [1, 4, person, last - 46]);
    assert_eq!(s.text(made.id, 4).unwrap(), "v4");
    // Once it is sent, the version goes as any.
    s.store
        .mark_sent(&[comment], "t3", None, false, NOW)
        .unwrap();
    agents(&mut s, last + 1, last + 1);
    assert_eq!(s.versions(made.id)[..3], [1, person, last - 46]);
}

#[test]
fn an_old_version_comes_forward_as_a_new_one() {
    let mut s = Scratch::new();
    let made = s.make("one");
    s.update(made.id, "two", NOW).unwrap();
    s.store.set_picture(made.id, (2, 1), b"png").unwrap();
    let Saved::Version(back) = s.store.make_latest(made.id, 1, NOW).unwrap() else {
        panic!("no version")
    };
    assert_eq!(
        (back.latest, s.text(made.id, 3).as_deref()),
        (3, Some("one"))
    );
    let version = s.store.versions(made.id).unwrap().pop().unwrap();
    assert_eq!(
        (
            version.note.as_str(),
            version.made_by.as_str(),
            version.agent.as_str()
        ),
        ("Back to v1", "you", "")
    );
    assert_eq!(
        s.store.picture(made.id).unwrap(),
        None,
        "it shows the version before"
    );
    assert!(!s.store.set_picture(made.id, (2, 1), b"late").unwrap());
    assert_eq!(s.store.picture(made.id).unwrap(), None);
    assert!(
        refusal(
            s.store
                .set_picture(made.id, (3, 1), &vec![0; limits::PICTURE_BYTES + 1])
        )
        .contains("too large")
    );
    assert!(
        s.store
            .set_picture(made.id, (3, 1), &vec![0; limits::PICTURE_BYTES])
            .unwrap()
    );
}

#[test]
fn a_copy_is_the_persons() {
    let mut s = Scratch::new();
    let made = s.make("one");
    s.store.rename(made.id, &"é".repeat(80)).unwrap();
    s.update(made.id, "two", NOW).unwrap();
    let new = s.id();
    let copy = s.store.duplicate(made.id, 1, new, NOW).unwrap();
    assert_eq!(
        (
            copy.handle().as_str(),
            copy.made_by.as_str(),
            copy.agent.as_str(),
            copy.latest
        ),
        ("a2", "you", "", 1)
    );
    assert_eq!(copy.title, "é".repeat(75) + " copy");
    assert_eq!(s.text(new, 1).unwrap(), "one");
    // They don't count as the agent's, nor does what a clock that was set back left in the future.
    for _ in 0..limits::CREATES_PER_MINUTE {
        let new = s.id();
        s.store.duplicate(made.id, 1, new, NOW).unwrap();
    }
    for _ in 1..limits::CREATES_PER_MINUTE {
        s.make("x");
    }
    assert!(refusal(s.try_make("x", &thread(), NOW)).contains("this minute"));
    assert!(s.try_make("x", &thread(), NOW - 90 * MINUTE).is_ok());
}

#[test]
fn another_name_is_no_change_of_the_artifact() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let other = s.try_make("two", &thread(), NOW + 1).unwrap();
    s.store.set_picture(made.id, (1, 1), b"png").unwrap();
    let named = s.store.rename(made.id, "New").unwrap();
    assert_eq!(
        (named.title.as_str(), named.updated_ms, named.latest),
        ("New", NOW, 1)
    );
    assert_eq!(s.store.list(None).unwrap(), [other, named]);
    assert!(s.store.picture(made.id).unwrap().is_some());

    // An agent gives it only so many in a minute.
    let mut name = |title: &str, at: i64| {
        let change = Change {
            title: Some(title),
            ..Change::default()
        };
        s.store.update(made.id, &change, &thread(), at)
    };
    for n in 0..limits::NAMES_PER_MINUTE {
        name(&n.to_string(), NOW + n as i64).unwrap();
    }
    name("9", NOW + 20).unwrap();
    let words = refusal(name("x", NOW + 20));
    assert_eq!(words, "a1 already got 10 names this minute. Wait a minute.");
    assert!(name("x", NOW + MINUTE).is_ok());
    assert!(refusal(name("y", NOW + MINUTE)).contains("this minute"));
    s.store.rename(made.id, "Mine").unwrap();
}

#[test]
fn a_file_is_found_as_the_disk_of_a_mac_or_of_windows_finds_it() {
    let mut s = Scratch::new();
    let site = s.folder.path().join("site");
    std::fs::create_dir(&site).unwrap();
    for name in ["index.html", "Logo.txt", "cafe\u{301}.txt"] {
        std::fs::write(site.join(name), name).unwrap();
    }
    let roots = [Folder::chosen(&site).unwrap()];
    let reach = aere_artifacts::Reach {
        base: Some(roots[0].path()),
        home: None,
        roots: &roots,
        closed: None,
    };
    let id = s.id();
    let payload = reach.read(".", Kind::Page).unwrap();
    let made = s
        .store
        .create(id, "s", "", &payload, &thread(), NOW)
        .unwrap();
    for (asked, found) in [
        ("Logo.txt", true),
        ("LOGO.TXT", true),
        ("caf\u{E9}.txt", true),
        ("cafe.txt", false),
        ("logo", false),
    ] {
        assert_eq!(
            s.store.read(&made, None, Some(asked)).is_ok(),
            found,
            "{asked}"
        );
    }
    let edit = [Edit {
        old: "Logo".into(),
        new: "x".into(),
    }];
    s.store
        .edit(id, Some("logo.txt"), &edit, "", &thread(), NOW)
        .unwrap();
    assert_eq!(s.store.files(id, 2).unwrap().len(), 3);
    assert_eq!(s.store.file(id, 2, "Logo.txt").unwrap().unwrap(), b"x.txt");
}

#[test]
fn a_very_long_label_is_cut() {
    let mut s = Scratch::new();
    let long = "x".repeat(1_000);
    let by = Maker {
        agent: long.clone(),
        ..maker(Place::Chats, 1, &long)
    };
    let made = s.try_make("x", &by, NOW).unwrap();
    let version = &s.store.versions(made.id).unwrap()[0];
    for words in [&made.made_by, &made.agent, &version.made_by, &version.agent] {
        assert_eq!(words.len(), limits::MAKER_CHARACTERS);
    }
}

#[test]
fn a_runaway_agent_is_held_up_for_a_minute() {
    let mut s = Scratch::new();
    for n in 0..limits::CREATES_PER_MINUTE {
        s.try_make("x", &thread(), NOW + n as i64).unwrap();
    }
    let words = refusal(s.try_make("x", &thread(), NOW + MINUTE - 1));
    assert!(
        words.starts_with("This chat already made 20 artifacts this minute."),
        "{words}"
    );
    let other = maker(Place::Project(PROJECT), 0xC7, "t4");
    assert_eq!(
        s.try_make("x", &other, NOW).unwrap().number,
        21,
        "another chat isn't, and the refused one took no number"
    );
    let first = s.store.named("a1", &thread()).unwrap();
    let new = s.id();
    assert!(
        s.store.duplicate(first.id, 1, new, NOW).is_ok(),
        "nor is the person"
    );
    assert!(s.try_make("x", &thread(), NOW + MINUTE).is_ok());

    let mut s = s.reopened();
    let one = s.store.named("a21", &other).unwrap().id;
    for n in 1..limits::VERSIONS_PER_MINUTE {
        s.update(one, &format!("{n}"), NOW + 1).unwrap();
    }
    let words = refusal(s.update(one, "more", NOW + 2));
    assert_eq!(
        words,
        "a21 already got 10 versions this minute. Wait a minute, and put the changes in one update."
    );
    assert!(
        matches!(s.update(one, "9", NOW + 2).unwrap(), Saved::NoVersion(_)),
        "the same again counts for nothing"
    );
    assert!(s.update(one, "more", NOW + MINUTE + 1).is_ok());
    // A clock that is set back holds nothing up.
    assert!(s.update(one, "earlier", NOW - 90 * MINUTE).is_ok());
}

#[test]
fn a_place_holds_only_so_many() {
    let mut s = Scratch::new();
    s.make("");
    // All but the last at once: each save waits for the disk.
    let id = "printf('00000000-0000-0000-0001-%012d', n)";
    let copies = format!(
        "WITH RECURSIVE numbers (n) AS (SELECT 2 UNION ALL SELECT n + 1 FROM numbers WHERE n < {most})
         INSERT INTO artifacts (id, place, chat, number, title, kind, summary, made_by, agent, latest, created_ms, updated_ms, picture, picture_old)
         SELECT {id}, place, chat, n, title, kind, summary, made_by, agent, latest, created_ms, updated_ms, picture, picture_old
         FROM artifacts, numbers;
         UPDATE places SET last_number = {most};",
        most = limits::PER_PLACE - 1
    );
    let db = rusqlite::Connection::open(s.path()).unwrap();
    db.execute_batch(&copies).unwrap();
    drop(db);
    s.try_make("", &thread(), NOW + MINUTE).unwrap();
    let later = NOW + 1_000 * MINUTE;
    let words = refusal(s.try_make("", &thread(), later));
    assert_eq!(
        words,
        "This project already has 500 artifacts, the most it can hold. Update one instead, or ask the person to delete some."
    );
    let chat = maker(Place::Chats, 0xC2, "chat");
    assert!(s.try_make("", &chat, later).is_ok());
    let first = s.store.named("a1", &thread()).unwrap();
    let second = s.store.named("a500", &thread()).unwrap();
    // The person still copies one.
    let copy = s.id();
    s.store.duplicate(first.id, 1, copy, later).unwrap();
    s.try_make("", &thread(), later).unwrap_err();
    for gone in [first.id, copy, second.id] {
        s.store.delete(gone).unwrap();
    }
    assert_eq!(s.try_make("", &thread(), later).unwrap().number, 502);
}

#[test]
fn a_chat_outside_projects_holds_fewer() {
    let mut s = Scratch::new();
    let chat = maker(Place::Chats, 0xC2, "chat");
    let first = s.try_make("", &chat, NOW).unwrap();
    for n in 1..limits::PER_CHAT as i64 {
        s.try_make("", &chat, NOW + n * MINUTE).unwrap();
    }
    let later = NOW + 1_000 * MINUTE;
    let words = refusal(s.try_make("", &chat, later));
    assert!(
        words.starts_with("This chat already has 100 artifacts"),
        "{words}"
    );
    let other = maker(Place::Chats, 0xC3, "chat");
    assert!(s.try_make("", &other, later).is_ok());
    let copy = s.id();
    assert!(s.store.duplicate(first.id, 1, copy, later).is_ok());
}

#[test]
fn what_is_hidden_is_nowhere_until_its_undo() {
    let mut s = Scratch::new();
    let (made, other) = (s.make("one"), s.make("two"));
    let shown = s.store.show(made.id, 1, Origin::Scheme).unwrap().unwrap();
    for by_project in [false, true] {
        if by_project {
            s.store.hide_project(PROJECT)
        } else {
            s.store.hide(made.id)
        }
        assert_eq!(s.store.look(made.id).unwrap(), Look::Gone);
        assert_eq!(s.store.list(None).unwrap().len(), usize::from(!by_project));
        let words = "a1 was deleted by the person.";
        assert_eq!(refusal(s.store.named("a1", &thread())), words);
        assert_eq!(refusal(s.update(made.id, "three", NOW)), words);
        assert_eq!(refusal(s.store.rename(made.id, "x")), words);
        assert_eq!(refusal(s.store.make_latest(made.id, 1, NOW)), words);
        assert_eq!(refusal(s.store.payload(made.id, 1)), words);
        assert_eq!(s.store.show(made.id, 1, Origin::Scheme).unwrap(), None);
        let Answer::Response(response) = s.store.answer(&shown, "GET", &shown.address()).unwrap()
        else {
            panic!("no response")
        };
        assert_eq!((response.status, response.body.len()), (404, 0));
        if by_project {
            s.store.show_project_again(PROJECT)
        } else {
            s.store.show_again(made.id)
        }
        assert_eq!(s.store.look(made.id).unwrap(), Look::Here(made.clone()));
    }
    s.store.hide(other.id);
    let s = s.reopened();
    assert!(
        matches!(s.store.look(other.id).unwrap(), Look::Here(_)),
        "a crash while the Undo ran deleted nothing"
    );
}

#[test]
fn what_is_deleted_takes_everything_with_it() {
    let mut s = Scratch::new();
    let big = "x".repeat(1_900_000);
    let (made, kept) = (s.make(&big), s.make("two"));
    s.update(made.id, &(big + "y"), NOW).unwrap();
    let comment = s.id();
    s.store
        .add_comment(comment, made.id, 1, &Anchor::on_screen(0.0, 0.0), "a", NOW)
        .unwrap();
    let full = std::fs::metadata(s.path()).unwrap().len();
    assert!(full > 3_800_000);
    s.store.delete(made.id).unwrap();
    s.store.delete(made.id).unwrap();
    assert_eq!(s.store.look(made.id).unwrap(), Look::Gone);
    assert!(s.versions(made.id).is_empty() && s.store.comments(made.id).unwrap().is_empty());
    assert_eq!(
        (
            s.store.file(made.id, 1, "index.html").unwrap(),
            s.store.used_bytes(None).unwrap()
        ),
        (None, 3)
    );
    assert!(
        std::fs::metadata(s.path()).unwrap().len() < 200_000,
        "its room goes back to the disk"
    );
    assert_eq!(
        refusal(s.update(made.id, "x", NOW)),
        "That artifact was deleted by the person."
    );

    s.store.delete_project(PROJECT).unwrap();
    assert_eq!(s.store.look(kept.id).unwrap(), Look::Gone);
    let mut s = s.reopened();
    assert_eq!(
        refusal(s.try_make("late", &thread(), NOW + MINUTE)),
        "The project was deleted."
    );
    assert!(s.store.list(None).unwrap().is_empty());
}

#[test]
fn a_file_is_read_in_part_if_it_is_long() {
    let mut s = Scratch::new();
    let made = s.make(&"é".repeat(limits::READ_CHARACTERS));
    let read = s.store.read(&made, None, None).unwrap();
    assert_eq!(
        (read.cut_at, read.total, read.text.len()),
        (None, limits::READ_CHARACTERS, 2 * limits::READ_CHARACTERS)
    );
    s.update(made.id, &"é".repeat(limits::READ_CHARACTERS + 7), NOW)
        .unwrap();
    let made = s.store.named("a1", &thread()).unwrap();
    let read = s.store.read(&made, None, Some("index.html")).unwrap();
    assert_eq!(
        (read.cut_at, read.total, read.text.len()),
        (
            Some(limits::READ_CHARACTERS),
            limits::READ_CHARACTERS + 7,
            2 * limits::READ_CHARACTERS
        )
    );
    assert!(!s.store.read(&made, Some(1), None).unwrap().is_cut());
    // Few characters, and yet more bytes than are given.
    s.update(made.id, &"👨‍👩‍👧‍👦".repeat(45_000), NOW).unwrap();
    let family = s.store.named("a1", &thread()).unwrap();
    let read = s.store.read(&family, None, None).unwrap();
    assert_eq!((read.cut_at, read.total), (Some(38_400), 45_000));
    // The last one is whole.
    let uneven = format!("a{}", "👨‍👩‍👧‍👦".repeat(45_000));
    s.update(made.id, &uneven, NOW).unwrap();
    let family = s.store.named("a1", &thread()).unwrap();
    let read = s.store.read(&family, None, None).unwrap();
    assert_eq!((read.cut_at, read.total), (Some(38_400), 45_001));
    assert!(read.text.ends_with("👨‍👩‍👧‍👦") && uneven.starts_with(&read.text));
    assert_eq!(
        refusal(s.store.read(&made, Some(9), None)),
        "a1 has no v9 (kept: v1, v2, v3, v4)."
    );
    assert_eq!(
        refusal(s.store.read(&made, None, Some("../x"))),
        "a1 v2 has no file ../x."
    );
    // One letter with a million marks is one character.
    s.update(made.id, &format!("a{}", "\u{301}".repeat(900_000)), NOW)
        .unwrap();
    let made = s.store.named("a1", &thread()).unwrap();
    assert!(s.store.read(&made, None, None).unwrap().text.len() <= 16 * limits::READ_CHARACTERS);
}

#[test]
fn a_file_that_is_no_text_is_not_read() {
    let mut s = Scratch::new();
    let site = s.folder.path().join("site");
    std::fs::create_dir(&site).unwrap();
    std::fs::write(site.join("index.html"), "x").unwrap();
    std::fs::write(site.join("a.bin"), b"\xFF").unwrap();
    let reach = aere_artifacts::Reach {
        base: None,
        home: None,
        roots: &[Folder::chosen(&site).unwrap()],
        closed: None,
    };
    let id = s.id();
    let made = s
        .store
        .create(
            id,
            "s",
            "",
            &reach.read(site.to_str().unwrap(), Kind::Page).unwrap(),
            &thread(),
            NOW,
        )
        .unwrap();
    assert_eq!(
        refusal(s.store.read(&made, None, Some("a.bin"))),
        "a.bin isn't text."
    );
    let edit = [Edit {
        old: "a".into(),
        new: "b".into(),
    }];
    assert!(matches!(
        s.store.edit(id, Some("a.bin"), &edit, "", &thread(), NOW),
        Err(Problem::Slip(_))
    ));
}

#[test]
fn the_newest_change_is_listed_first_and_a_search_needs_every_word() {
    let mut s = Scratch::new();
    let (first, second) = (s.make("1"), s.make("2"));
    let numbers = |s: &Scratch| {
        s.store
            .list(None)
            .unwrap()
            .iter()
            .map(|artifact| artifact.number)
            .collect::<Vec<_>>()
    };
    assert_eq!(numbers(&s), [2, 1]);
    s.update(first.id, "3", NOW + 1).unwrap();
    assert_eq!(numbers(&s), [1, 2]);
    let named = s.store.rename(second.id, "Größe der Pläne").unwrap();
    for (query, found) in [
        ("grosse", false),
        ("GRÖSSE", false),
        ("große", true),
        ("grosse der", false),
        ("groß plan", true),
        ("a2 costs", true),
        ("a1", false),
        ("", true),
    ] {
        assert_eq!(matches(&named, query), found, "{query}");
    }
}

#[test]
fn a_store_that_cant_be_read_is_never_taken_for_an_empty_one() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("home/artifacts.db");
    std::fs::create_dir(folder.path().join("home")).unwrap();
    std::fs::write(
        &path,
        "not a database, but long enough to be looked at as one".repeat(100),
    )
    .unwrap();
    assert!(matches!(Artifacts::open(&path), Err(Problem::Failed(_))));
    assert!(
        std::fs::read(&path).unwrap().starts_with(b"not a database"),
        "and it is left as it is"
    );

    std::fs::remove_file(&path).unwrap();
    drop(Artifacts::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 1_000)
        .unwrap();
    let Err(Problem::Failed(words)) = Artifacts::open(&path) else {
        panic!("opened")
    };
    assert!(words.contains("newer version"), "{words}");
}

// Comments.

fn heading(text: &str) -> Anchor {
    Anchor::from_page(&json!({"what": "heading", "text": text, "selector": "h1"}))
}

impl Scratch {
    fn comment(&mut self, on: &Artifact, body: &str) -> Uuid {
        let id = self.id();
        self.store
            .add_comment(id, on.id, on.latest, &heading("One"), body, NOW)
            .unwrap();
        id
    }

    fn bodies(&self, on: &Artifact) -> Vec<(String, bool)> {
        let comments = self.store.comments(on.id).unwrap();
        comments
            .into_iter()
            .map(|comment| (comment.body, comment.state != CommentState::Unsent))
            .collect()
    }
}

const RECIPIENT: Uuid = Uuid::from_u128(0xC1);

fn answer(began_ms: i64) -> Update {
    Update {
        chat: Some(RECIPIENT),
        began_ms,
        turn_began_ms: Some(began_ms),
    }
}

/// The engine ends while two are being sent: only the one whose message was in the chat by then stays sent.
#[test]
fn a_comment_that_got_there_stays_sent() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let (there, not_there, taken_out) = (
        s.comment(&made, "a"),
        s.comment(&made, "b"),
        s.comment(&made, "c"),
    );
    s.store
        .mark_sent(
            &[there, not_there, taken_out],
            "t3",
            Some(RECIPIENT),
            true,
            NOW,
        )
        .unwrap();
    s.store.got_there(&[there, taken_out]).unwrap();
    let is_on_way = |one: &aere_artifacts::Comment| {
        matches!(
            one.state,
            CommentState::Sent {
                is_on_way: true,
                ..
            }
        )
    };
    assert!(s.store.comments(made.id).unwrap().iter().all(is_on_way));
    assert_eq!(s.store.settle_sent(&[taken_out], false).unwrap(), 1);
    let s = s.reopened();
    assert_eq!(
        s.bodies(&made),
        [("a".into(), true), ("b".into(), false), ("c".into(), false)]
    );
    assert!(!s.store.comments(made.id).unwrap().iter().any(is_on_way));
}

#[test]
fn comments_are_kept_until_they_are_answered() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let (first, second, third) = (
        s.comment(&made, " a\nb "),
        s.comment(&made, "c"),
        s.comment(&made, "d"),
    );
    s.store
        .mark_sent(&[second, first], "t3", Some(RECIPIENT), false, NOW + 10)
        .unwrap();
    let mut s = s.reopened();
    assert_eq!(
        s.bodies(&made),
        [
            ("a b".into(), true),
            ("c".into(), true),
            ("d".into(), false)
        ]
    );
    let comments = s.store.comments(made.id).unwrap();
    assert_eq!(comments[0].anchor, heading("One"));
    assert_eq!(
        comments[0].state,
        CommentState::Sent {
            to: "t3".into(),
            chat: Some(RECIPIENT),
            number: 2,
            at_ms: NOW + 10,
            is_on_way: false
        }
    );
    assert_eq!(
        s.store.agent_updated(made.id, &answer(NOW + 9)).unwrap(),
        0,
        "a turn from before the send"
    );
    assert_eq!(
        s.store.agent_updated(made.id, &answer(NOW + 11)).unwrap(),
        2
    );
    assert_eq!(s.bodies(&made), [("d".into(), false)]);
    // Sent once, not twice.
    s.store
        .mark_sent(&[third], "t3", Some(RECIPIENT), false, NOW + 20)
        .unwrap();
    s.store
        .mark_sent(&[third], "t9", None, true, NOW + 30)
        .unwrap();
    assert!(
        matches!(&s.store.comments(made.id).unwrap()[0].state, CommentState::Sent { to, .. } if to == "t3")
    );
}

#[test]
fn comments_on_their_way_come_back_when_nobody_takes_them() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let (first, second, third) = (
        s.comment(&made, "a"),
        s.comment(&made, "b"),
        s.comment(&made, "c"),
    );
    s.store
        .mark_sent(&[first, second, third], "t3", Some(RECIPIENT), true, NOW)
        .unwrap();
    assert_eq!(s.store.settle_sent(&[first], false).unwrap(), 1);
    assert_eq!(s.store.settle_sent(&[second], true).unwrap(), 0);
    assert_eq!(
        s.store.settle_sent(&[second], false).unwrap(),
        0,
        "the agent has it"
    );
    assert_eq!(
        s.bodies(&made),
        [("a".into(), false), ("b".into(), true), ("c".into(), true)]
    );
    // One that was answered first is done, whatever is said of its way there.
    let fourth = s.comment(&made, "d");
    s.store
        .mark_sent(&[fourth], "t3", Some(RECIPIENT), true, NOW)
        .unwrap();
    let late = Update {
        chat: Some(RECIPIENT),
        began_ms: NOW + 1,
        turn_began_ms: Some(NOW + 1),
    };
    s.store.agent_updated(made.id, &late).unwrap();
    assert_eq!(s.store.settle_sent(&[fourth, third], false).unwrap(), 0);
    let second = s.comment(&made, "b");
    let third = s.comment(&made, "c");
    s.store
        .mark_sent(&[second], "t3", Some(RECIPIENT), false, NOW + 2)
        .unwrap();
    s.store
        .mark_sent(&[third], "t3", Some(RECIPIENT), true, NOW + 2)
        .unwrap();
    let s = s.reopened();
    assert_eq!(
        s.bodies(&made),
        [("a".into(), false), ("b".into(), true), ("c".into(), false)],
        "a quit left the last one on its way"
    );
}

#[test]
fn an_undo_brings_a_comment_back_as_it_would_be_by_now() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let (unsent, sent, on_way) = (
        s.comment(&made, "a"),
        s.comment(&made, "b"),
        s.comment(&made, "c"),
    );
    s.store
        .mark_sent(&[sent], "t3", Some(RECIPIENT), false, NOW)
        .unwrap();
    s.store
        .mark_sent(&[on_way], "t3", Some(RECIPIENT), true, NOW)
        .unwrap();
    let all = [unsent, sent, on_way];
    assert_eq!(s.store.remove_comments(&all, NOW).unwrap(), all);
    assert!(s.store.remove_comments(&all, NOW).unwrap().is_empty());
    assert!(s.bodies(&made).is_empty());
    assert_eq!(
        s.store.settle_sent(&[on_way], false).unwrap(),
        0,
        "it isn't shown"
    );
    assert_eq!(s.store.agent_updated(made.id, &answer(NOW + 1)).unwrap(), 0);
    s.store.restore_comments(made.id, &all).unwrap();
    assert_eq!(
        s.bodies(&made),
        [("a".into(), false), ("c".into(), false)],
        "the one in between was answered"
    );

    s.store.remove_comments(&[unsent], NOW).unwrap();
    s.store.remove_comments(&[], NOW + 9 * MINUTE).unwrap();
    s.store.restore_comments(made.id, &[unsent]).unwrap();
    assert_eq!(
        s.bodies(&made).len(),
        2,
        "nine minutes later it is still there"
    );

    s.store.remove_comments(&[unsent], NOW).unwrap();
    s.store
        .remove_comments(&[on_way], NOW + 11 * MINUTE)
        .unwrap();
    s.store
        .restore_comments(made.id, &[unsent, on_way])
        .unwrap();
    assert_eq!(
        s.bodies(&made),
        [("c".into(), false)],
        "no Undo runs that long"
    );
    s.store.remove_comments(&[on_way], NOW).unwrap();
    let mut s = s.reopened();
    s.store.restore_comments(made.id, &[on_way]).unwrap();
    assert!(s.bodies(&made).is_empty(), "nor over a quit");
}

#[test]
fn a_note_is_rewritten_but_not_one_that_was_sent() {
    let mut s = Scratch::new();
    let made = s.make("one");
    let id = s.comment(&made, "a");
    let new = s.id();
    assert_eq!(s.store.rewrite_comment(id, " a ", new, NOW).unwrap(), None);
    assert_eq!(s.store.rewrite_comment(id, " \n", new, NOW).unwrap(), None);
    assert_eq!(
        s.store.rewrite_comment(new, "x", id, NOW).unwrap(),
        None,
        "no such comment"
    );
    assert_eq!(
        s.store
            .rewrite_comment(id, "b", new, NOW)
            .unwrap()
            .unwrap()
            .id,
        id
    );
    s.store.mark_sent(&[id], "t3", None, false, NOW).unwrap();
    let second = s.store.rewrite_comment(id, "c", new, NOW).unwrap().unwrap();
    assert_eq!(
        (second.id, second.state, second.anchor),
        (new, CommentState::Unsent, heading("One"))
    );
    assert_eq!(s.bodies(&made), [("b".into(), true), ("c".into(), false)]);
    // Nor one that was removed.
    let third = s.id();
    s.store.remove_comments(&[new], NOW).unwrap();
    assert_eq!(s.store.rewrite_comment(new, "d", third, NOW).unwrap(), None);
    s.store.restore_comments(made.id, &[new]).unwrap();
    assert_eq!(s.bodies(&made)[1], ("c".into(), false));
}

#[test]
fn comments_have_a_limit_that_never_costs_a_note() {
    let mut s = Scratch::new();
    let made = s.make("one");
    for _ in 1..limits::COMMENTS {
        s.comment(&made, "a");
    }
    assert!(s.store.room_for_comments(made.id).unwrap());
    let last = s.comment(&made, "a");
    assert!(!s.store.room_for_comments(made.id).unwrap());
    s.comment(&made, "its note was open already");
    s.store.mark_sent(&[last], "t3", None, false, NOW).unwrap();
    s.store.remove_comments(&[last], NOW).unwrap();
    for _ in 0..limits::COMMENTS {
        s.comment(&made, "a");
    }
    let id = s.id();
    assert!(
        refusal(
            s.store
                .add_comment(id, made.id, 1, &heading("One"), "a", NOW)
        )
        .contains("too many")
    );
    assert_eq!(
        refusal(
            s.store
                .add_comment(id, made.id, 1, &heading("One"), " \n ", NOW)
        ),
        "The comment is empty."
    );
    s.store.delete(made.id).unwrap();
    assert!(
        refusal(
            s.store
                .add_comment(id, made.id, 1, &heading("One"), "a", NOW)
        )
        .contains("deleted")
    );
}
