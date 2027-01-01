//! The file everything is kept in, the artifacts' own files too: so a version, its number and its bytes are saved together or not at all,
//! whenever the process or the computer stops, and nothing is left over that would have to be swept up.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Row, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::artifacts::{Artifact, Place};
use crate::hands::Hands;
use crate::limits;
use crate::problem::Problem;

/// Each step takes a store from the version of its place in this list to the next. A step that was released is never changed.
const STEPS: &[&str] = &[
    "
    CREATE TABLE places (
        place TEXT PRIMARY KEY,
        last_number INTEGER NOT NULL DEFAULT 0,
        deleted INTEGER NOT NULL DEFAULT 0
    ) WITHOUT ROWID;
    CREATE TABLE artifacts (
        id TEXT PRIMARY KEY,
        place TEXT NOT NULL REFERENCES places (place),
        chat TEXT NOT NULL,
        number INTEGER NOT NULL,
        title TEXT NOT NULL,
        kind TEXT NOT NULL,
        summary TEXT NOT NULL,
        made_by TEXT NOT NULL,
        agent TEXT NOT NULL,
        latest INTEGER NOT NULL,
        created_ms INTEGER NOT NULL,
        updated_ms INTEGER NOT NULL,
        picture BLOB,
        UNIQUE (place, number)
    );
    CREATE INDEX artifacts_by_chat ON artifacts (chat, created_ms);
    CREATE TABLE versions (
        artifact TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
        version INTEGER NOT NULL,
        made_by TEXT NOT NULL,
        agent TEXT NOT NULL,
        note TEXT NOT NULL,
        entry TEXT NOT NULL,
        bytes INTEGER NOT NULL,
        created_ms INTEGER NOT NULL,
        PRIMARY KEY (artifact, version)
    ) WITHOUT ROWID;
    CREATE TABLE files (
        artifact TEXT NOT NULL,
        version INTEGER NOT NULL,
        name TEXT NOT NULL,
        data BLOB NOT NULL,
        UNIQUE (artifact, version, name),
        FOREIGN KEY (artifact, version) REFERENCES versions (artifact, version) ON DELETE CASCADE
    );
    CREATE TABLE comments (
        -- In the order they were made.
        row INTEGER PRIMARY KEY,
        id TEXT NOT NULL UNIQUE,
        artifact TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
        version INTEGER NOT NULL,
        anchor TEXT NOT NULL,
        body TEXT NOT NULL,
        state TEXT NOT NULL,
        sent_to TEXT,
        sent_chat TEXT,
        sent_number INTEGER,
        sent_ms INTEGER,
        on_way INTEGER NOT NULL DEFAULT 0,
        created_ms INTEGER NOT NULL,
        -- Removed, while its Undo may bring it back.
        removed_ms INTEGER
    );
    CREATE INDEX comments_by_artifact ON comments (artifact);
",
    // Designs. `saves`: how often the version was written: all of one sitting at a design, or of one turn, is one version. `picture_old`: the
    // small picture shows what was there before. (`style` was a design that the others followed.)
    "
    ALTER TABLE versions ADD COLUMN saves INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE artifacts ADD COLUMN picture_old INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE places ADD COLUMN style TEXT;
",
    // Artifact standards: monotonic comment numbers, based_on lineage and pinning.
    "
    ALTER TABLE artifacts ADD COLUMN last_comment_number INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE artifacts ADD COLUMN based_on TEXT;
    ALTER TABLE artifacts ADD COLUMN based_on_version INTEGER;
    ALTER TABLE artifacts ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
    UPDATE artifacts
    SET last_comment_number = COALESCE(
        (SELECT MAX(sent_number) FROM comments WHERE artifact = artifacts.id),
        0
    );
",
];

/// Another process that has the store open (there should be none) may hold it this long.
const BUSY: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Default)]
pub(crate) struct Hidden {
    pub(crate) artifacts: HashSet<Uuid>,
    pub(crate) projects: HashSet<Uuid>,
}

impl Hidden {
    pub(crate) fn hides(&self, artifact: &Artifact) -> bool {
        self.artifacts.contains(&artifact.id)
            || matches!(artifact.place, Place::Project(project) if self.projects.contains(&project))
    }
}

/// All artifacts of one person on one computer, with their files and comments, in one file.
#[derive(Debug)]
pub struct Artifacts {
    pub(crate) db: Connection,
    /// Deleted while there is an Undo.
    pub(crate) hidden: Hidden,
    pub(crate) room: Room,
    /// When agents gave an artifact another title or summary, in the last minute.
    pub(crate) named: HashMap<Uuid, Vec<i64>>,
    pub(crate) hands: Hands,
}

/// What the artifacts may take, in bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    pub(crate) all: u64,
    /// Of `all`, what only the person's own actions use.
    pub(crate) persons: u64,
    pub(crate) place: u64,
    pub(crate) chat: u64,
    pub(crate) versions: u64,
}

impl Artifacts {
    /// Opens the store at `path`, or makes it: in a folder and a file that only this person can read. Comments that were on their way when
    /// the last run ended are unsent again: nobody is bringing them there any more. (The folder is refused if it is a link or another
    /// person's: give the place it leads to.)
    pub fn open(path: &Path) -> Result<Self, Problem> {
        let failed = |error: std::io::Error| {
            Problem::Failed(format!("Aere couldn’t open its artifacts: {error}."))
        };
        if let Some(folder) = path
            .parent()
            .filter(|folder| !folder.as_os_str().is_empty())
        {
            loft_config::private_dir(folder).map_err(failed)?;
        }
        // Made here and not by SQLite, which would let others read it. (Its journal gets what the file has.)
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        drop(options.open(path).map_err(failed)?);

        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(BUSY)?;
        // Before anything is in it, or it has no effect: what a deleted artifact took goes back to the disk.
        db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        // (Not the write-ahead log: a version is up to 25 MB, and it would be written twice.)
        db.pragma_update(None, "journal_mode", "DELETE")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        // On a Mac, only this empties the disk's own memory too, which a power cut would.
        db.pragma_update(None, "fullfsync", true)?;
        db.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut db)?;
        let mut store = Self {
            db,
            hidden: Hidden::default(),
            room: Room {
                all: limits::STORE_BYTES,
                persons: limits::PERSONS_BYTES,
                place: limits::PLACE_BYTES,
                chat: limits::CHAT_BYTES,
                versions: limits::VERSIONS_BYTES,
            },
            named: HashMap::new(),
            hands: Hands::default(),
        };
        store.settle_comments()?;
        Ok(store)
    }

    /// A change that is made whole or not at all. (Taken at once, so that what it reads first is still so when it writes.)
    pub(crate) fn write(&mut self) -> Result<Transaction<'_>, Problem> {
        Ok(self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    /// What was deleted gives its room back. What it was for is done already, so a failure here is no failure of it: the room is used again
    /// by what comes next.
    pub(crate) fn give_back_space(&self) {
        let shrink = || -> rusqlite::Result<()> {
            let mut pages = self.db.prepare("PRAGMA incremental_vacuum")?;
            let mut rows = pages.query([])?;
            while rows.next()?.is_some() {}
            Ok(())
        };
        let _ = shrink();
    }
}

fn migrate(db: &mut Connection) -> Result<(), Problem> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let at = tx.query_row("PRAGMA user_version", [], |row| size(row, 0))?;
    if at > STEPS.len() {
        return Err(Problem::Failed(
            "A newer version of Aere made these artifacts. Update Aere to see them.".into(),
        ));
    }
    if at == STEPS.len() {
        return Ok(());
    }
    for step in &STEPS[at..] {
        tx.execute_batch(step)?;
    }
    tx.pragma_update(None, "user_version", STEPS.len() as u32)?;
    Ok(tx.commit()?)
}

pub(crate) fn uuid(row: &Row<'_>, column: usize) -> rusqlite::Result<Uuid> {
    let text = row.get_ref(column)?.as_str()?;
    Uuid::try_parse(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, error.into())
    })
}

/// A count or a size, which SQLite keeps as a signed number.
pub(crate) fn size(row: &Row<'_>, column: usize) -> rusqlite::Result<usize> {
    let number: i64 = row.get(column)?;
    usize::try_from(number).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, number))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::artifacts::{Change, Maker};
    use crate::comments::{Anchor, CommentState, Update};
    use crate::payload::{Kind, Payload};

    const CHAT: Uuid = Uuid::from_u128(0xC);
    const FIRST: Uuid = Uuid::from_u128(1);
    const SECOND: Uuid = Uuid::from_u128(2);
    const THIRD: Uuid = Uuid::from_u128(3);
    const COMMENT: Uuid = Uuid::from_u128(4);

    fn maker() -> Maker {
        Maker {
            place: Place::Chats,
            chat: CHAT,
            label: "chat".into(),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: None,
        }
    }

    fn page(letter: &str) -> Payload {
        Payload::from_content(&letter.repeat(300_000), Kind::Page).unwrap()
    }

    fn change(payload: &Payload) -> Change<'_> {
        Change {
            payload: Some(payload),
            file: None,
            note: "n",
            title: Some("New"),
            summary: None,
        }
    }

    type Save = fn(&mut Artifacts) -> Result<(), Problem>;

    /// What a run does to a store with FIRST and SECOND in it, one save after the other.
    const SAVES: [Save; 7] = [
        |store| {
            store
                .update(FIRST, &change(&page("b")), &maker(), 1)
                .map(drop)
        },
        |store| {
            store
                .add_comment(COMMENT, FIRST, 2, &Anchor::on_screen(0.0, 0.0), "x", 2)
                .map(drop)
        },
        |store| {
            store
                .create(THIRD, "Third", "", &page("c"), &maker(), 3)
                .map(drop)
        },
        |store| {
            let sent = store.mark_sent(&[COMMENT], "chat", Some(CHAT), false, 4);
            sent.map(|_| ())
        },
        |store| {
            store
                .agent_updated(
                    FIRST,
                    &Update {
                        chat: Some(CHAT),
                        began_ms: 5,
                        turn_began_ms: Some(5),
                    },
                )
                .map(drop)
        },
        |store| store.make_latest(FIRST, 1, 6).map(drop),
        |store| store.delete(SECOND),
    ];

    fn prepared(path: &Path) -> Artifacts {
        let mut store = Artifacts::open(path).unwrap();
        store
            .create(FIRST, "First", "", &page("a"), &maker(), 0)
            .unwrap();
        store
            .create(SECOND, "Second", "", &page("s"), &maker(), 0)
            .unwrap();
        store
    }

    /// Everything a store says of itself, after checking that each version is whole.
    fn told(store: &Artifacts) -> String {
        let check: String = store
            .db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok");
        let mut told = String::new();
        for artifact in store.list(None).unwrap() {
            let versions = store.versions(artifact.id).unwrap();
            assert_eq!(versions.last().unwrap().version, artifact.latest);
            for version in versions {
                let data = store
                    .file(artifact.id, version.version, &version.entry)
                    .unwrap()
                    .unwrap();
                assert_eq!((data.len() as u64, 300_000), (version.bytes, data.len()));
                assert!(data.iter().all(|letter| *letter == data[0]));
                told += &format!("{version:?} {}\n", char::from(data[0]));
            }
            told += &format!("{artifact:?} {:?}\n", store.comments(artifact.id).unwrap());
        }
        told
    }

    /// Has SQLite call `each` at every step of its programs, and write to the file long before a save ends.
    fn watch(store: &mut Artifacts, each: impl FnMut() -> bool + Send + 'static) {
        store.db.pragma_update(None, "cache_size", 1).unwrap();
        store.db.progress_handler(1, Some(each)).unwrap();
    }

    #[test]
    fn migration_backfills_last_comment_number_from_legacy_comments() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("home/artifacts.db");
        std::fs::create_dir(folder.path().join("home")).unwrap();
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        db.execute_batch(STEPS[0]).unwrap();
        db.execute_batch(STEPS[1]).unwrap();
        db.pragma_update(None, "user_version", 2u32).unwrap();
        let artifact = Uuid::from_u128(0xA11);
        let chat = Uuid::from_u128(0xC11);
        db.execute(
            "INSERT INTO places (place, last_number, deleted) VALUES ('chats', 1, 0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO artifacts (id, place, chat, number, title, kind, summary, made_by, agent, latest, created_ms, updated_ms, picture, picture_old)
             VALUES (?1, 'chats', ?2, 1, 'Legacy', 'page', '', 'chat', 'claude', 1, 0, 0, NULL, 0)",
            rusqlite::params![artifact.to_string(), chat.to_string()],
        )
        .unwrap();
        for (id, number) in [(Uuid::from_u128(0xB1), 1u32), (Uuid::from_u128(0xB2), 5u32)] {
            db.execute(
                "INSERT INTO comments (id, artifact, version, anchor, body, state, sent_to, sent_chat, sent_number, sent_ms, on_way, created_ms)
                 VALUES (?1, ?2, 1, ?3, 'legacy', 'sent', 't1', ?4, ?5, 0, 0, 0)",
                rusqlite::params![
                    id.to_string(),
                    artifact.to_string(),
                    Anchor::on_screen(0.0, 0.0).to_json(),
                    chat.to_string(),
                    number
                ],
            )
            .unwrap();
        }
        drop(db);

        let mut store = Artifacts::open(&path).unwrap();
        let stored: i64 = store
            .db
            .query_row(
                "SELECT last_comment_number FROM artifacts WHERE id = ?1",
                [artifact.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, 5);
        let next = Uuid::from_u128(0xB3);
        store
            .add_comment(next, artifact, 1, &Anchor::on_screen(0.0, 0.0), "new", 10)
            .unwrap();
        assert_eq!(
            store.mark_sent(&[next], "t1", None, false, 11).unwrap(),
            vec![next]
        );
        let comments = store.comments(artifact).unwrap();
        let sent = comments.iter().find(|comment| comment.id == next).unwrap();
        assert_eq!(
            sent.state,
            CommentState::Sent {
                to: "t1".into(),
                chat: None,
                number: 6,
                at_ms: 11,
                is_on_way: false,
            }
        );
    }

    const PATH: &str = "AERE_ARTIFACTS_TEST_STORE";
    const STEP: &str = "AERE_ARTIFACTS_TEST_STEP";
    const STOPPED: &str = "stopped here";
    /// How often each save is stopped.
    const KILLS: usize = 6;

    #[test]
    #[ignore = "the next test runs it, in a process of its own"]
    fn saves_until_it_is_killed() {
        let (Some(path), Ok(step)) = (std::env::var_os(PATH), std::env::var(STEP)) else {
            return;
        };
        let mut left: u32 = step.parse().unwrap();
        let mut store = Artifacts::open(Path::new(&path)).unwrap();
        watch(&mut store, move || {
            left -= 1;
            if left == 0 {
                println!("\n{STOPPED}");
                // Until it is killed, or whoever would do that is gone.
                let _ = std::io::stdin().read(&mut [0]);
                std::process::exit(1);
            }
            false
        });
        for save in SAVES {
            save(&mut store).unwrap();
        }
    }

    #[test]
    fn a_kill_at_any_step_leaves_every_version_whole() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = prepared(&folder.path().join("whole/artifacts.db"));
        let steps = Arc::new(AtomicU32::new(0));
        let counted = steps.clone();
        watch(&mut store, move || {
            counted.fetch_add(1, Ordering::Relaxed);
            false
        });
        let mut ends = vec![];
        let mut states = vec![told(&store)];
        steps.store(0, Ordering::Relaxed);
        for save in SAVES {
            save(&mut store).unwrap();
            let end = steps.load(Ordering::Relaxed);
            states.push(told(&store));
            steps.store(end, Ordering::Relaxed);
            ends.push(end);
        }

        // Every save is stopped at its first step, its last and some between.
        let mut kills: Vec<u32> = vec![];
        let mut start = 0;
        for end in ends {
            let length = end - start;
            kills.extend(
                [0, 1, 2, 3, 4, 5]
                    .map(|part| length * part / 5)
                    .map(|at| start + at.max(1)),
            );
            start = end;
        }
        let kills: Vec<_> = kills.into_iter().enumerate().collect();
        let halfway = AtomicU32::new(0);
        let whole = folder.path().join("prepared/artifacts.db");
        drop(prepared(&whole));
        std::thread::scope(|scope| {
            for some in kills.chunks(kills.len().div_ceil(4)) {
                let (states, folder, whole, halfway) = (&states, folder.path(), &whole, &halfway);
                scope.spawn(move || {
                    for (number, step) in some {
                        let path = folder.join(number.to_string()).join("artifacts.db");
                        std::fs::create_dir(path.parent().unwrap()).unwrap();
                        std::fs::copy(whole, &path).unwrap();
                        let mut child = Command::new(std::env::current_exe().unwrap())
                            .args([
                                "--exact",
                                "store::tests::saves_until_it_is_killed",
                                "--ignored",
                                "--nocapture",
                            ])
                            .env(PATH, &path)
                            .env(STEP, step.to_string())
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .spawn()
                            .unwrap();
                        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
                        // (Before the last step of all, it may already be done.)
                        let is_last = number + 1 == states.len().saturating_sub(1) * KILLS;
                        assert!(
                            lines.any(|line| line.unwrap() == STOPPED) || is_last,
                            "it ended before step {step}"
                        );
                        child.kill().unwrap();
                        child.wait().unwrap();

                        let journal =
                            std::fs::metadata(path.with_file_name("artifacts.db-journal"));
                        halfway.fetch_add(
                            u32::from(journal.is_ok_and(|journal| journal.len() > 0)),
                            Ordering::Relaxed,
                        );
                        let state = told(&Artifacts::open(&path).unwrap());
                        let save = number / KILLS;
                        assert!(
                            state == states[save] || state == states[save + 1],
                            "after step {step}, in save {save}:\n{state}"
                        );
                    }
                });
            }
        });
        // Or it was only ever killed between two saves.
        assert!(halfway.into_inner() > 5);
    }
}
