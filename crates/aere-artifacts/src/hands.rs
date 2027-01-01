//! Who is at a design, or at a document that the person types in. The person changes a design by hand on its canvas and an agent draws it frame by frame, each with many small saves: all of
//! one sitting of the person's is one version ("6 changes"), and all of one turn of an agent's. What the person changed isn't lost to an agent
//! that hasn't seen it: it can't replace that file before it read it again.
//!
//! Kept only in memory. After a start, a new sitting is a new version, and an agent reads once more what the person's last version changed.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::Connection;
use uuid::Uuid;

use crate::artifacts::{Artifact, Maker, Version, files_of, versions_of};
use crate::design::{DESIGN_FILE, Files};
use crate::problem::Problem;

/// Without a change for this long, the person's next one begins a new version.
const SITTING: i64 = 10 * 60_000;

type PieceRanges = HashMap<(Uuid, Uuid), HashMap<String, (u64, Vec<(usize, usize)>)>>;

#[derive(Debug, Default)]
pub(crate) struct Hands {
    sittings: HashMap<Uuid, Sitting>,
    turns: HashMap<Uuid, Turn>,
    persons: HashMap<Uuid, Persons>,
    /// What each chat has read of the person's changes to an artifact: the count of a file that it has seen.
    seen: HashMap<(Uuid, Uuid), HashMap<String, u64>>,
    /// Partial reads of the person's latest change: (change count, covered character ranges).
    ranges: PieceRanges,
    /// Saves into the version that there was, in the last minute.
    pub(crate) joins: HashMap<Uuid, Vec<i64>>,
    /// The highest number that a comment on a design got.
    pub(crate) highest: HashMap<Uuid, u32>,
}

#[derive(Clone, Copy, Debug)]
struct Sitting {
    version: u32,
    steps: i64,
    last_ms: i64,
}

/// The turn in which a chat last saved a design, and the version that it made.
#[derive(Clone, Copy, Debug)]
struct Turn {
    chat: Uuid,
    began_ms: i64,
    version: u32,
}

/// The files that the person changed last, each with a count that goes up, and the newest version of theirs that is in it.
#[derive(Clone, Debug, Default)]
struct Persons {
    version: u32,
    files: BTreeMap<String, u64>,
    count: u64,
}

pub(crate) fn note(steps: i64) -> String {
    if steps <= 1 {
        "1 change".into()
    } else {
        format!("{steps} changes")
    }
}

/// What an agent sees of a file that it reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    Whole,
    /// Its beginning: it is longer than an answer.
    Part,
    /// A picture, say.
    NoText,
    /// The file isn't there any more. What is left is in [`DESIGN_FILE`].
    Gone,
}

impl Hands {
    /// The version that the person's sitting goes on in, and how many changes are in it.
    pub(crate) fn sitting(&self, artifact: &Artifact, now: i64) -> (Option<u32>, i64) {
        let sitting = self.sittings.get(&artifact.id).filter(|sitting| {
            sitting.version == artifact.latest && (0..SITTING).contains(&(now - sitting.last_ms))
        });
        sitting.map_or((None, 0), |sitting| {
            (Some(sitting.version), sitting.steps.max(0))
        })
    }

    pub(crate) fn sat(&mut self, id: Uuid, version: u32, steps: i64, now: i64) {
        self.sittings.insert(
            id,
            Sitting {
                version,
                steps,
                last_ms: now,
            },
        );
    }

    /// The same as before was saved: the sitting goes on.
    pub(crate) fn still_sits(&mut self, id: Uuid, now: i64) {
        if let Some(sitting) = self.sittings.get_mut(&id) {
            sitting.last_ms = now;
        }
    }

    pub(crate) fn end_sitting(&mut self, id: Uuid) {
        self.sittings.remove(&id);
    }

    /// The version that this turn of the chat's already made of the design.
    pub(crate) fn turns_version(&self, id: Uuid, by: &Maker) -> Option<u32> {
        let turn = self.turns.get(&id)?;
        (turn.chat == by.chat && Some(turn.began_ms) == by.turn_ms).then_some(turn.version)
    }

    pub(crate) fn saved_in_turn(&mut self, id: Uuid, by: &Maker, version: u32) {
        if let Some(began_ms) = by.turn_ms {
            let turn = Turn {
                chat: by.chat,
                began_ms,
                version,
            };
            self.turns.insert(id, turn);
        }
    }

    pub(crate) fn forget(&mut self, id: Uuid) {
        self.sittings.remove(&id);
        self.turns.remove(&id);
        self.persons.remove(&id);
        self.seen.retain(|(of, _), _| *of != id);
        self.ranges.retain(|(of, _), _| *of != id);
        self.joins.remove(&id);
    }

    // The person's changes that an agent hasn't seen.

    pub(crate) fn person_changed(&mut self, id: Uuid, version: u32, files: BTreeSet<String>) {
        let known = self.persons.entry(id).or_default();
        known.count += 1;
        (known.files).extend(files.into_iter().map(|file| (file, known.count)));
        known.version = known.version.max(version);
    }

    /// Versions of the person's that weren't drawn in this run: from before it, or an older one made the newest.
    pub(crate) fn learn(&mut self, db: &Connection, id: Uuid) -> Result<(), Problem> {
        let known = self.persons.get(&id).map_or(0, |known| known.version);
        let versions = versions_of(db, id)?;
        let is_new = |version: &Version| version.agent.is_empty() && version.version > known;
        let Some(newest) = versions.iter().rposition(is_new) else {
            return Ok(());
        };
        let mut first = newest;
        while first > 0 && is_new(&versions[first - 1]) {
            first -= 1;
        }
        let before = match first.checked_sub(1) {
            Some(before) => files_of(db, id, versions[before].version)?,
            None => Files::new(),
        };
        let last = versions[newest].version;
        let changed = different(&before, &files_of(db, id, last)?);
        self.person_changed(id, last, changed);
        Ok(())
    }

    /// The chat reads `file` of the newest version. (Its `design.json` also says which pages are gone.)
    pub(crate) fn read(&mut self, id: Uuid, chat: Uuid, file: &str, there: &BTreeSet<String>) {
        let Some(known) = self.persons.get(&id) else {
            return;
        };
        let seen = self.seen.entry((id, chat)).or_default();
        for (name, count) in &known.files {
            if name == file || (file == DESIGN_FILE && !there.contains(name)) {
                seen.insert(name.clone(), *count);
            }
        }
    }

    /// How many times the person changed `file` of `artifact`, if at all.
    pub(crate) fn person_count(&self, id: Uuid, file: &str) -> Option<u64> {
        self.persons.get(&id)?.files.get(file).copied()
    }

    /// The chat read the character range `offset..end` of `file`, which is `total` characters
    /// long, of the person's change `count`. Once the ranges cover the whole file it counts as read.
    #[allow(
        clippy::too_many_arguments,
        reason = "piece read keeps range, total, change count and chat explicit"
    )]
    pub(crate) fn read_piece(
        &mut self,
        id: Uuid,
        chat: Uuid,
        file: &str,
        count: u64,
        offset: usize,
        end: usize,
        total: usize,
    ) {
        let pieces = self.ranges.entry((id, chat)).or_default();
        let entry = pieces
            .entry(file.to_owned())
            .or_insert_with(|| (count, Vec::new()));
        if entry.0 != count {
            *entry = (count, Vec::new());
        }
        if end > offset {
            entry.1.push((offset, end));
            entry.1.sort_unstable();
            let mut merged: Vec<(usize, usize)> = Vec::new();
            for (from, to) in entry.1.drain(..) {
                if let Some(last) = merged.last_mut()
                    && from <= last.1
                {
                    last.1 = last.1.max(to);
                    continue;
                }
                merged.push((from, to));
            }
            let covers = total == 0
                || merged.first().is_some_and(|(from, _)| *from == 0)
                    && merged
                        .iter()
                        .next_back()
                        .is_some_and(|(_, to)| *to >= total);
            *entry = (count, merged);
            if covers {
                self.seen
                    .entry((id, chat))
                    .or_default()
                    .insert(file.to_owned(), count);
            }
        }
    }

    /// Why the chat can't replace the document, whose text is `entry`, now. (A picture beside it isn't read.)
    pub(crate) fn unseen_text(
        &self,
        artifact: &Artifact,
        chat: Uuid,
        entry: &str,
        shown: impl Fn(&str) -> Shown,
    ) -> Option<String> {
        let changed = self.persons.get(&artifact.id)?.files.get(entry)?;
        let had = self.seen.get(&(artifact.id, chat));
        let has_seen = had.and_then(|had| had.get(entry)) >= Some(changed);
        let handle = artifact.handle();
        (!has_seen).then(|| match shown(entry) {
            Shown::Part => format!(
                "The person changed {handle}. It is too long to be read whole, but edit_artifact can change it."
            ),
            _ => format!("The person changed {handle}. Read it again with read_artifact."),
        })
    }

    /// Why the chat can't replace `file` of the design now, or (`None`) all of it: the person changed it, and the agent hasn't looked since.
    /// (A picture can't be read: nothing waits for that.) `is_page`: it replaces the design's only page, and where that stands stays.
    pub(crate) fn unseen(
        &self,
        artifact: &Artifact,
        chat: Uuid,
        file: Option<&str>,
        is_page: bool,
        shown: impl Fn(&str) -> Shown,
    ) -> Option<String> {
        const NAMED: usize = 12;
        let known = self.persons.get(&artifact.id)?;
        let had = self.seen.get(&(artifact.id, chat));
        let new: Vec<(&str, Shown)> = (known.files.iter())
            .filter(|(name, count)| {
                had.and_then(|had| had.get(*name)).unwrap_or(&0) < *count
                    && file.is_none_or(|file| file == *name)
                    && !(is_page && file.is_none() && *name == DESIGN_FILE)
            })
            .map(|(name, _)| (name.as_str(), shown(name)))
            .filter(|(_, shown)| *shown != Shown::NoText)
            .collect();
        if new.is_empty() {
            return None;
        }
        let named = |files: &[&str]| files[..files.len().min(NAMED)].join(", ");
        let all: Vec<_> = new.iter().map(|(name, _)| *name).collect();
        let what = format!(
            "The person changed {} in {}.",
            named(&all),
            artifact.handle()
        );
        let (mut long, mut rest) = (Vec::new(), Vec::new());
        for (name, how) in new {
            let (name, how) = match how {
                Shown::Gone => (DESIGN_FILE, shown(DESIGN_FILE)),
                _ => (name, how),
            };
            let list = match how {
                Shown::Part => &mut long,
                _ => &mut rest,
            };
            if !list.contains(&name) {
                list.push(name);
            }
        }
        if long.is_empty() {
            let which = if all.len() == 1 { "it" } else { "each of them" };
            return Some(format!(
                "{what} Read {which} again with read_artifact and file (design.json says which pages are gone)."
            ));
        }
        let rest = match &rest[..] {
            [] => String::new(),
            rest => format!(" Read again with read_artifact and file: {}.", named(rest)),
        };
        Some(format!(
            "{what}{rest} Too long to be read whole, but edit_artifact can change: {}.",
            named(&long)
        ))
    }
}

/// The names of the files that aren't the same in both.
pub(crate) fn different(old: &Files, new: &Files) -> BTreeSet<String> {
    (old.keys().chain(new.keys()))
        .filter(|name| old.get(*name) != new.get(*name))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::artifacts::{Change, Drew, Look, Place, Saved};
    use crate::design::{Design, Drawn};
    use crate::edit::Edit;
    use crate::payload::{Kind, Payload};
    use crate::store::Artifacts;

    const SHOP: Uuid = Uuid::from_u128(1);
    const MINUTE: i64 = 60_000;

    struct Shelf {
        all: Artifacts,
        _folder: tempfile::TempDir,
    }

    fn agent(chat: u128, turn_ms: i64) -> Maker {
        Maker {
            place: Place::Project(Uuid::from_u128(9)),
            chat: Uuid::from_u128(chat),
            label: format!("t{chat}"),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: Some(turn_ms),
        }
    }

    fn files(all: &[(&str, &str)]) -> Files {
        let frames: Vec<_> = all.iter().map(|(file, _)| json!({"file": file})).collect();
        let design = Design::read(json!({ "frames": frames }).to_string().as_bytes()).write();
        let pages = all
            .iter()
            .map(|(file, page)| ((*file).to_owned(), page.as_bytes().to_vec()));
        pages.chain([(DESIGN_FILE.to_owned(), design)]).collect()
    }

    /// A design with the frames a.html and b.html, that t1 made in the turn that began at 0.
    fn shelf() -> Shelf {
        let folder = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&folder.path().join("a.db")).unwrap();
        let payload = Payload::design(
            files(&[("a.html", "A"), ("b.html", "B")]),
            Kind::Design,
            false,
        )
        .unwrap();
        all.create(SHOP, "Shop", "", &payload, &agent(1, 0), 0)
            .unwrap();
        Shelf {
            all,
            _folder: folder,
        }
    }

    impl Shelf {
        fn latest(&self) -> Version {
            self.all.versions(SHOP).unwrap().pop().unwrap()
        }

        fn page(&self, file: &str) -> String {
            let data = self.all.file(SHOP, self.latest().version, file).unwrap();
            String::from_utf8(data.unwrap()).unwrap()
        }

        /// The person types `page` over the frame `file`.
        fn types(&mut self, file: &str, page: &str, steps: i64, now: i64) -> Drew {
            let design = self.page(DESIGN_FILE).into_bytes();
            let drawn = Drawn {
                design: design.clone(),
                files: [(file.to_owned(), Some(page.as_bytes().to_vec()))].into(),
            };
            let shown = Some((self.latest().version, self.latest().saves));
            self.all
                .draw(SHOP, &drawn, steps, Some(&design), shown, now)
                .unwrap()
        }

        fn gives(
            &mut self,
            by: &Maker,
            file: Option<&str>,
            page: &str,
            now: i64,
        ) -> Result<Saved, Problem> {
            let payload = Payload::from_content(page, Kind::Design).unwrap();
            self.updates(by, &payload, file, now)
        }

        fn updates(
            &mut self,
            by: &Maker,
            payload: &Payload,
            file: Option<&str>,
            now: i64,
        ) -> Result<Saved, Problem> {
            let change = Change {
                payload: Some(payload),
                file,
                note: "Drawn",
                ..Change::default()
            };
            self.all.update(SHOP, &change, by, now)
        }

        fn reads(&mut self, by: &Maker, file: &str) {
            let crate::artifacts::Look::Here(shop) = self.all.look(SHOP).unwrap() else {
                panic!()
            };
            self.all.agent_reads(&shop, shop.latest, file, by).unwrap();
        }
    }

    #[test]
    fn a_sitting_is_one_version() {
        let mut shelf = shelf();
        let first = shelf.types("a.html", "A1", 1, MINUTE);
        assert!(first.is_alone && matches!(first.saved, Saved::Version(_)));
        assert_eq!(first.shows, (2, 1));
        let second = shelf.types("a.html", "A2", 2, 9 * MINUTE);
        assert_eq!(second.shows, (2, 2));
        assert!(matches!(second.saved, Saved::Joined(_)));
        let row = shelf.latest();
        assert_eq!(
            (row.note.as_str(), row.made_by.as_str()),
            ("3 changes", "you")
        );
        assert_eq!(shelf.page("a.html"), "A2");
        // An undo takes one off.
        shelf.types("a.html", "A1", -1, 10 * MINUTE);
        assert_eq!(shelf.latest().note, "2 changes");
        // Ten minutes later, or once the design was closed, it is a new one.
        shelf.types("a.html", "A3", 1, 20 * MINUTE);
        assert_eq!(
            (shelf.latest().version, shelf.latest().note),
            (3, "1 change".into())
        );
        shelf.all.end_sitting(SHOP);
        shelf.types("a.html", "A4", 1, 20 * MINUTE);
        assert_eq!(shelf.latest().version, 4);
        // After somebody else's too.
        let by = agent(1, 30 * MINUTE);
        shelf.reads(&by, "a.html");
        shelf
            .gives(&by, Some("b.html"), "<p>B", 30 * MINUTE)
            .unwrap();
        shelf.types("a.html", "A5", 1, 30 * MINUTE);
        assert_eq!(shelf.latest().version, 6);
        // What says nothing new is no version.
        assert!(matches!(
            shelf.types("a.html", "A5", 1, 30 * MINUTE).saved,
            Saved::NoVersion(_)
        ));
    }

    #[test]
    fn a_turn_is_one_version_whose_note_says_all() {
        let mut shelf = shelf();
        let (made, later) = (agent(1, 0), agent(1, 5));
        // What it does in the turn that made it is still the first.
        shelf.gives(&made, Some("c.html"), "<p>C", 1).unwrap();
        assert_eq!(
            (shelf.latest().version, shelf.latest().note),
            (1, String::new())
        );
        assert_eq!(
            Design::read(shelf.page(DESIGN_FILE).as_bytes())
                .frames
                .len(),
            3
        );
        let edit = |shelf: &mut Shelf, new: &str, note: &str| {
            let edits = [Edit {
                old: "<p>".into(),
                new: new.into(),
            }];
            shelf
                .all
                .edit(SHOP, Some("c.html"), &edits, note, &later, 6)
                .unwrap()
        };
        assert!(matches!(edit(&mut shelf, "<p >", "One"), Saved::Version(_)));
        shelf.gives(&later, Some("a.html"), "<p>A", 7).unwrap();
        shelf.gives(&later, Some("b.html"), "<p>B", 8).unwrap();
        let row = shelf.latest();
        assert_eq!(
            (row.version, row.saves, row.note.as_str()),
            (2, 3, "One; Drawn")
        );
        let Ok(crate::artifacts::Look::Here(shop)) = shelf.all.look(SHOP) else {
            panic!()
        };
        assert!(shelf.all.is_drawn_by(&shop, &later) && !shelf.all.is_drawn_by(&shop, &made));
        // Another chat's is a version of its own.
        shelf
            .gives(&agent(2, 5), Some("b.html"), "<p>B2", 9)
            .unwrap();
        assert_eq!(shelf.latest().version, 3);
    }

    #[test]
    fn joining_has_a_limit_too() {
        let mut shelf = shelf();
        let by = agent(1, 5);
        for round in 0..=60 {
            shelf
                .gives(&by, Some("a.html"), &format!("<p>{round}"), 10)
                .unwrap();
        }
        let refused = shelf.gives(&by, Some("a.html"), "<p>more", 10).unwrap_err();
        assert!(
            refused
                .words()
                .contains("already got 60 changes this minute"),
            "{refused}"
        );
        shelf
            .gives(&by, Some("a.html"), "<p>more", 10 + MINUTE)
            .unwrap();
        assert_eq!(shelf.latest().version, 2);
    }

    #[test]
    fn an_agent_cant_replace_what_it_hasnt_seen() {
        let mut shelf = shelf();
        let by = agent(1, 5);
        shelf.types("a.html", "Mine", 1, 6);
        let refused = shelf.gives(&by, Some("a.html"), "<p>Its", 7).unwrap_err();
        assert_eq!(
            refused,
            Problem::Slip(
                "The person changed a.html in a1. Read it again with read_artifact and file (design.json says which pages are gone).".into()
            )
        );
        // The other frame it can, and an edit fits only what is there.
        shelf.gives(&by, Some("b.html"), "<p>Its", 7).unwrap();
        assert_eq!(shelf.page("a.html"), "Mine");
        // All of it: not before it read that.
        let whole = Payload::design(files(&[("a.html", "Its")]), Kind::Design, false).unwrap();
        assert!(shelf.updates(&by, &whole, None, 8).is_err());
        shelf.reads(&by, "a.html");
        shelf.updates(&by, &whole, None, 8).unwrap();
        // Another chat hasn't read it.
        assert!(
            shelf
                .gives(&agent(2, 5), Some("a.html"), "<p>Its", 9)
                .is_err()
        );
        // It changes again: read again.
        shelf.types("a.html", "Mine 2", 1, 10);
        assert!(shelf.gives(&by, None, "<p>Its", 11).is_err());
        shelf.reads(&by, "b.html");
        assert!(shelf.gives(&by, None, "<p>Its", 11).is_err());
        shelf.reads(&by, "a.html");
        shelf.gives(&by, None, "<p>Its", 11).unwrap();
    }

    #[test]
    fn what_is_too_long_to_be_read_is_edited() {
        let mut shelf = shelf();
        let by = agent(1, 5);
        shelf.types("a.html", &"é".repeat(60_001), 1, 6);
        let refused = shelf.gives(&by, Some("a.html"), "<p>Its", 7).unwrap_err();
        let long = "Too long to be read whole, but edit_artifact can change: a.html.";
        assert_eq!(
            refused.words(),
            format!("The person changed a.html in a1. {long}")
        );
        shelf.types("b.html", "Mine", 1, 8);
        let whole = Payload::design(files(&[("a.html", "Its")]), Kind::Design, false).unwrap();
        let refused = shelf.updates(&by, &whole, None, 9).unwrap_err();
        assert_eq!(
            refused.words(),
            format!(
                "The person changed a.html, b.html in a1. Read again with read_artifact and file: b.html. {long}"
            )
        );
        // A page that is gone is read of in design.json.
        let design = shelf.page(DESIGN_FILE).into_bytes();
        let drawn = Drawn {
            design: Design::read(&design).write(),
            files: [("b.html".to_owned(), None)].into(),
        };
        (shelf.all.draw(SHOP, &drawn, 1, Some(&design), None, 10)).unwrap();
        let refused = shelf.updates(&by, &whole, None, 11).unwrap_err();
        let rest = "Read again with read_artifact and file: design.json.";
        assert!(
            refused.words().ends_with(&format!("in a1. {rest} {long}")),
            "{refused}"
        );
        shelf.types("a.html", &"é".repeat(60_000), 1, 12);
        let refused = shelf.gives(&by, Some("a.html"), "<p>Its", 13).unwrap_err();
        assert!(refused.words().contains("Read it again"), "{refused}");
        // By another name for the same file, too.
        shelf.reads(&by, "A.html");
        shelf.gives(&by, Some("a.html"), "<p>Its", 13).unwrap();
    }

    #[test]
    fn a_picture_the_person_changed_holds_nothing_up() {
        let mut shelf = shelf();
        let by = agent(1, 5);
        let with = |picture: u8| {
            let mut files = files(&[("a.html", "Its")]);
            files.insert(
                "shop.png".into(),
                [b"\x89PNG\r\n\x1a\n\xff", &[picture][..]].concat(),
            );
            Payload::design(files, Kind::Design, false).unwrap()
        };
        shelf.updates(&by, &with(1), None, 6).unwrap();
        shelf.updates(&agent(1, 7), &with(2), None, 7).unwrap();
        // The person goes back to the version with the other picture.
        shelf.all.make_latest(SHOP, 2, 8).unwrap();
        let known = |shelf: &Shelf| {
            shelf.all.hands.persons[&SHOP]
                .files
                .contains_key("shop.png")
        };
        shelf.updates(&agent(1, 9), &with(3), None, 9).unwrap();
        assert!(known(&shelf));
    }

    #[test]
    fn what_the_person_changed_is_known_after_a_start() {
        let mut shelf = shelf();
        shelf.types("a.html", "Mine", 1, 6);
        shelf
            .gives(&agent(2, 7), Some("b.html"), "<p>B", 7)
            .unwrap();
        shelf.all.hands = Hands::default();
        let by = agent(1, 8);
        assert!(shelf.gives(&by, Some("a.html"), "<p>Its", 9).is_err());
        shelf.gives(&by, Some("b.html"), "<p>Its", 9).unwrap();
        // A page that the person took away can't be read: design.json says it is gone.
        shelf.all.hands = Hands::default();
        let design = shelf.page(DESIGN_FILE).into_bytes();
        let drawn = Drawn {
            design: Design::read(&design).write(),
            files: [("b.html".to_owned(), None)].into(),
        };
        shelf
            .all
            .draw(SHOP, &drawn, 1, Some(&design), None, 10)
            .unwrap();
        let whole = Payload::design(files(&[("a.html", "Its")]), Kind::Design, false).unwrap();
        shelf.reads(&by, "a.html");
        assert!(shelf.updates(&by, &whole, None, 11).is_err());
        shelf.reads(&by, DESIGN_FILE);
        shelf.updates(&by, &whole, None, 11).unwrap();
    }

    #[test]
    fn slips_say_what_is_wrong() {
        let mut shelf = shelf();
        let by = agent(1, 5);
        let mut slip = |file: Option<&str>| match shelf.gives(&by, file, "<p>", 6) {
            Err(Problem::Slip(words)) => words,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            slip(None),
            "a1 has 2 frames. Say with file which one content is for: a.html, b.html."
        );
        assert!(slip(Some("design.json")).contains("Change design.json with edit_artifact"));
        let whole = Payload::design(
            files(&[("a.html", "Its"), ("b.html", "")]),
            Kind::Design,
            false,
        )
        .unwrap();
        let refused = shelf.updates(&by, &whole, Some("a.html"), 6).unwrap_err();
        assert!(
            refused.words().starts_with("file is for one page"),
            "{refused}"
        );
        for (given, words) in [
            (
                files(&[("a.html", "")])
                    .into_iter()
                    .filter(|(name, _)| name != "a.html")
                    .collect(),
                "design.json names a.html, which isn't in the folder.",
            ),
            (Files::new(), "No page in that folder"),
            (
                Files::from([(DESIGN_FILE.to_owned(), b"{}".to_vec())]),
                "design.json has no frames Aere can read.",
            ),
        ] {
            let refused = Payload::design(given, Kind::Design, false).unwrap_err();
            assert!(refused.words().starts_with(words), "{refused}");
        }
        assert!(Payload::from_content("Hello", Kind::Design).is_err());
    }

    /// It would leave a design without frames.
    #[test]
    fn what_cant_be_read_of_the_persons_changes_is_refused() {
        let mut shelf = shelf();
        for design in [&b""[..], b"[]", b"{\"frames\":"] {
            let drawn = Drawn {
                design: design.to_vec(),
                files: Files::new()
                    .into_iter()
                    .map(|(n, d)| (n, Some(d)))
                    .collect(),
            };
            let refused = shelf.all.draw(SHOP, &drawn, 1, None, None, 5);
            assert!(refused.is_err(), "{design:?}");
        }
        assert_eq!(shelf.all.shows(SHOP).unwrap(), (1, 1));
        // Of a sitting only what differs is written, and all of it is there.
        shelf.types("a.html", "A1", 1, 6);
        shelf.types("b.html", "B1", 1, 7);
        assert_eq!(
            (shelf.page("a.html"), shelf.page("b.html")),
            ("A1".into(), "B1".into())
        );
    }

    #[test]
    fn a_design_keeps_its_picture_until_there_is_a_new_one() {
        let mut shelf = shelf();
        let place = Place::Project(Uuid::from_u128(9));
        assert!(shelf.all.set_picture(SHOP, (1, 1), b"png").unwrap());
        assert_eq!(shelf.all.pictured(place).unwrap(), [SHOP]);
        shelf.types("a.html", "Mine", 1, 6);
        assert!(shelf.all.pictured(place).unwrap().is_empty());
        assert_eq!(
            shelf.all.picture(SHOP).unwrap(),
            Some((b"png".to_vec(), true))
        );
        // Drawn before the last change: better than nothing, and not the last word.
        shelf.types("a.html", "Mine again", 1, 7);
        assert_eq!(shelf.all.shows(SHOP).unwrap(), (2, 2));
        assert!(!shelf.all.set_picture(SHOP, (2, 1), b"new").unwrap());
        assert_eq!(
            shelf.all.picture(SHOP).unwrap(),
            Some((b"new".to_vec(), true))
        );
        assert!(shelf.all.set_picture(SHOP, (2, 2), b"new").unwrap());
        assert_eq!(shelf.all.pictured(place).unwrap(), [SHOP]);
    }

    const PLAN: Uuid = Uuid::from_u128(2);

    /// A document that t1 made in the turn that began at 0.
    fn plan(text: &str) -> Shelf {
        let mut shelf = shelf();
        let payload = Payload::from_content(text, Kind::Doc).unwrap();
        (shelf.all)
            .create(PLAN, "Plan", "", &payload, &agent(1, 0), 0)
            .unwrap();
        shelf
    }

    impl Shelf {
        fn text(&self) -> (u32, String, String) {
            let last = self.all.versions(PLAN).unwrap().pop().unwrap();
            let text = self.all.file(PLAN, last.version, "doc.md").unwrap();
            (
                last.version,
                String::from_utf8(text.unwrap()).unwrap(),
                last.note,
            )
        }

        fn writes(&mut self, base: &str, text: &str, now: i64) -> Result<Drew, Problem> {
            let drawn = Drawn {
                design: text.as_bytes().to_vec(),
                files: Default::default(),
            };
            let base = Some(base.as_bytes());
            self.all.draw(PLAN, &drawn, 1, base, Some((1, 1)), now)
        }

        fn given(&mut self, by: &Maker, text: &str, now: i64) -> Result<Saved, Problem> {
            let payload = Payload::from_content(text, Kind::Doc).unwrap();
            let change = Change {
                payload: Some(&payload),
                note: "New",
                ..Change::default()
            };
            self.all.update(PLAN, &change, by, now)
        }
    }

    #[test]
    fn what_isnt_saved_is_shown_on_what_is() {
        let drawn = |text: &str, page: Option<&str>| Drawn {
            design: text.as_bytes().to_vec(),
            files: page
                .map(|page| ("a.html".to_owned(), Some(page.as_bytes().to_vec())))
                .into_iter()
                .collect(),
        };
        let mut shelf = plan("# Plan\n\nSow the peas early\n\nWater the beans late\n");
        // Water the beans late changes, each made on the first text, and one of an agent's since.
        let old = "# Plan\n\nSow the peas early\n\nWater the beans late\n";
        let (one, two) = (
            drawn(
                "# Plan\n\nSow the peas early!\n\nWater the beans late\n",
                None,
            ),
            drawn(
                "# Plan\n\nSow the peas early\n\nWater the beans late?\n",
                None,
            ),
        );
        let edits = [Edit {
            old: "# Plan".into(),
            new: "# Our plan".into(),
        }];
        let by = agent(1, 5);
        shelf.all.edit(PLAN, None, &edits, "", &by, 9).unwrap();
        let changes = [(&one, Some(old.as_bytes())), (&two, Some(old.as_bytes()))];
        let drafted = shelf.all.drafted(PLAN, &changes).unwrap().unwrap();
        let all = "# Our plan\n\nSow the peas early!\n\nWater the beans late?\n";
        assert_eq!(drafted.drawn, drawn(all, None));
        assert_eq!(drafted.state["design"], all);
        assert_eq!(
            drafted.base,
            b"# Our plan\n\nSow the peas early\n\nWater the beans late\n"
        );
        assert_eq!(
            (drafted.shows.0, shelf.text().0),
            (2, 2),
            "nothing is saved"
        );
        let base = Some(&*drafted.base);
        let shows = Some(drafted.shows);
        let drew = shelf.all.draw(PLAN, &drafted.drawn, 2, base, shows, 10);
        assert!(drew.unwrap().is_alone);
        assert_eq!(shelf.text().1, all);

        // A design's frame, on another that an agent wrote meanwhile.
        let design = shelf.page(DESIGN_FILE);
        shelf.reads(&by, "b.html");
        shelf.gives(&by, Some("b.html"), "<p>B2</p>", 11).unwrap();
        let typed = drawn(&design, Some("Mine"));
        let changes = [(&typed, Some(design.as_bytes()))];
        let drafted = shelf.all.drafted(SHOP, &changes).unwrap().unwrap();
        let pages = &drafted.state["files"];
        assert_eq!(
            (&pages["a.html"], &pages["b.html"]),
            (&json!("Mine"), &json!("<p>B2</p>"))
        );
        assert_eq!(drafted.drawn.files, typed.files);
        assert_eq!(shelf.page("a.html"), "A");
        shelf.all.delete(SHOP).unwrap();
        assert!(shelf.all.drafted(SHOP, &changes).unwrap().is_none());
    }

    #[test]
    fn a_document_is_typed_in() {
        let mut shelf = plan("# Plan\n\nOne\n\nTwo\n");
        let by = agent(1, 5);
        // A sitting is one version, and an agent's turns are one each.
        shelf
            .writes("# Plan\n\nOne\n\nTwo\n", "# Plan\n\nOne!\n\nTwo\n", 6)
            .unwrap();
        let drew = shelf
            .writes("# Plan\n\nOne!\n\nTwo\n", "# Plan\n\nOne!!\n\nTwo\n", 7)
            .unwrap();
        assert!(matches!(drew.saved, Saved::Joined(_)));
        assert_eq!(
            shelf.text(),
            (2, "# Plan\n\nOne!!\n\nTwo\n".into(), "2 changes".to_owned())
        );
        // The agent that hasn't read that can't write over it, but can change a piece of it.
        let refused = shelf.given(&by, "# Mine\n", 8).unwrap_err();
        let words = "The person changed a2. Read it again with read_artifact.";
        assert_eq!(refused, Problem::Slip(words.into()));
        let edits = [Edit {
            old: "Two".into(),
            new: "Three".into(),
        }];
        shelf.all.edit(PLAN, None, &edits, "", &by, 9).unwrap();
        assert!(shelf.given(&by, "# Mine\n", 9).is_err());
        // What the person typed meanwhile, and what the agent did: both are there.
        shelf
            .writes(
                "# Plan\n\nOne!!\n\nTwo\n",
                "# Our plan\n\nOne!!\n\nTwo\n",
                10,
            )
            .unwrap();
        assert_eq!(shelf.text().1, "# Our plan\n\nOne!!\n\nThree\n");
        let Look::Here(doc) = shelf.all.look(PLAN).unwrap() else {
            panic!()
        };
        shelf
            .all
            .agent_reads(&doc, doc.latest, "doc.md", &by)
            .unwrap();
        shelf.given(&by, "# Mine\n", 11).unwrap();
        assert_eq!(shelf.text().1, "# Mine\n");
        // After a start too.
        shelf.writes("# Mine\n", "# Ours\n", 12).unwrap();
        shelf.all.hands = Hands::default();
        assert!(shelf.given(&by, "# Mine\n", 13).is_err());
        // Its picture stays until there is a new one, and all of it may go.
        let shows = shelf.all.shows(PLAN).unwrap();
        assert!(shelf.all.set_picture(PLAN, shows, b"png").unwrap());
        shelf.writes("# Ours\n", "", 14).unwrap();
        assert_eq!(shelf.text().1, "");
        let kept = shelf.all.picture(PLAN).unwrap();
        assert_eq!(kept, Some((b"png".to_vec(), true)));
    }

    #[test]
    fn what_is_no_text_isnt_typed_in() {
        let mut shelf = plan("# Plan");
        let drawn = Drawn {
            design: b"\xFF".to_vec(),
            files: Default::default(),
        };
        assert!(shelf.all.draw(PLAN, &drawn, 1, None, None, 5).is_err());
        assert_eq!(shelf.text().0, 1);
        let picture = Payload::from_content("graph TD", Kind::Diagram).unwrap();
        let id = Uuid::from_u128(3);
        (shelf.all)
            .create(id, "Flow", "", &picture, &agent(1, 0), 0)
            .unwrap();
        let drawn = Drawn {
            design: b"graph LR".to_vec(),
            files: Default::default(),
        };
        assert!(shelf.all.draw(id, &drawn, 1, None, None, 5).is_err());
    }
}
