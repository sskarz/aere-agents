// Changed for Aere Agents.
//! SQLite persistence (ADR-0006).
//!
//! Domain events are numbered and applied to projection tables in one
//! transaction; the events themselves aren't kept. Projections store the
//! serialized entity in `data` plus a few indexed columns, so the wire model
//! stays the single source of shape.
//!
//! What is deleted is gone from the files on disk too, not only from the
//! tables.

use anyhow::{Context as _, Result};
use loft_protocol::{
    Automation, AutomationId, Event, EventEnvelope, HarnessId, Item, ItemBody, ItemId, Project,
    ProjectId, RuntimeRequest, Thread, ThreadId, ThreadStatus, Turn, TurnId, TurnStatus,
};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MIGRATIONS: &[&str] = &[
    // 1: initial schema
    r#"
    CREATE TABLE events (
        seq       INTEGER PRIMARY KEY AUTOINCREMENT,
        thread_id TEXT,
        at_ms     INTEGER NOT NULL,
        type      TEXT NOT NULL,
        payload   TEXT NOT NULL
    );
    CREATE INDEX events_thread ON events(thread_id, seq);

    CREATE TABLE projects (
        id            TEXT PRIMARY KEY,
        root_path     TEXT NOT NULL UNIQUE,
        created_at_ms INTEGER NOT NULL,
        data          TEXT NOT NULL
    );
    CREATE TABLE threads (
        id            TEXT PRIMARY KEY,
        project_id    TEXT NOT NULL REFERENCES projects(id),
        updated_at_ms INTEGER NOT NULL,
        data          TEXT NOT NULL
    );
    CREATE INDEX threads_project ON threads(project_id);
    CREATE TABLE turns (
        id        TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        ordinal   INTEGER NOT NULL,
        data      TEXT NOT NULL
    );
    CREATE INDEX turns_thread ON turns(thread_id, ordinal);
    CREATE TABLE items (
        id        TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        ordinal   INTEGER NOT NULL,
        data      TEXT NOT NULL
    );
    CREATE INDEX items_thread ON items(thread_id, ordinal);
    CREATE TABLE requests (
        id        TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        data      TEXT NOT NULL
    );
    CREATE INDEX requests_thread ON requests(thread_id);
    CREATE TABLE processes (
        pid           INTEGER PRIMARY KEY,
        started_at_ms INTEGER NOT NULL,
        kind          TEXT NOT NULL,
        thread_id     TEXT
    );
    "#,
    // 2: what views remember (`agentloft.setState`, ADR-0018). Not an
    // event: nobody needs its history, only its latest value.
    r#"
    CREATE TABLE view_state (
        thread_id     TEXT NOT NULL,
        item_id       TEXT NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        data          TEXT NOT NULL,
        PRIMARY KEY (thread_id, item_id)
    );
    "#,
    // 3: automations (prompts run on a schedule).
    r#"
    CREATE TABLE automations (
        id            TEXT PRIMARY KEY,
        created_at_ms INTEGER NOT NULL,
        data          TEXT NOT NULL
    );
    "#,
    // 4: each thread's queue (messages waiting for the running turn to end).
    r#"
    CREATE TABLE queues (
        thread_id TEXT PRIMARY KEY,
        data      TEXT NOT NULL
    );
    "#,
    // 5: partial indexes for instant crash-recovery queries, subagent lookups,
    // and sorted thread listing.
    r#"
    CREATE INDEX IF NOT EXISTS items_in_progress
        ON items(id) WHERE json_extract(data, '$.status') = 'in_progress';
    CREATE INDEX IF NOT EXISTS items_parent
        ON items(thread_id, json_extract(data, '$.parent_id'), ordinal);
    CREATE INDEX IF NOT EXISTS turns_running
        ON turns(id) WHERE json_extract(data, '$.status') = 'running';
    CREATE INDEX IF NOT EXISTS requests_open
        ON requests(id) WHERE json_extract(data, '$.status') = 'open';
    CREATE INDEX IF NOT EXISTS threads_updated
        ON threads(updated_at_ms DESC);
    CREATE INDEX IF NOT EXISTS threads_active_recovery
        ON threads(id) WHERE json_extract(data, '$.status') IN ('running', 'waiting_approval')
            OR json_array_length(data, '$.waiting_on') > 0
            OR json_extract(data, '$.handover') IS NOT NULL;
    "#,
    // 6: Windows folders were kept as `\\?\C:\…`: without that prefix, as
    // they are written everywhere else (and now looked up).
    r#"
    UPDATE OR IGNORE projects
        SET root_path = substr(root_path, 5),
            data = json_set(data, '$.root_path', substr(root_path, 5))
        WHERE root_path LIKE '\\?\_:%';
    UPDATE threads
        SET data = json_set(data, '$.cwd', substr(json_extract(data, '$.cwd'), 5))
        WHERE json_extract(data, '$.cwd') LIKE '\\?\_:%';
    UPDATE threads
        SET data = json_set(data, '$.workspace.path',
            substr(json_extract(data, '$.workspace.path'), 5))
        WHERE json_extract(data, '$.workspace.path') LIKE '\\?\_:%';
    "#,
    // 7: only the number of the last event is kept. Nothing read the log, and
    // it held every draft and every version of every thread.
    r#"
    CREATE TABLE last_event (
        only INTEGER PRIMARY KEY CHECK (only = 0),
        seq  INTEGER NOT NULL
    );
    INSERT INTO last_event SELECT 0, COALESCE(MAX(seq), 0) FROM events;
    DROP TABLE events;
    -- There until the file has been written anew (`Store::rewrite`).
    CREATE TABLE to_rewrite (only INTEGER);
    "#,
    // 8: each project's work: how many threads it ever had (their numbers
    // are not used again), and its coordinator's inbox (`aere-inbox`): its
    // bytes, and the number of the last step that was done. Not events: the
    // bytes are private, and only their newest state is of use.
    r#"
    CREATE TABLE IF NOT EXISTS project_work (
        project_id TEXT PRIMARY KEY,
        threads    INTEGER NOT NULL DEFAULT 0,
        inbox      BLOB,
        done       INTEGER NOT NULL DEFAULT 0,
        -- Bytes that couldn't be read as an inbox, for whoever looks into it.
        unreadable BLOB
    );
    -- The setup that a thread's new worktree still needs.
    CREATE TABLE IF NOT EXISTS setups (
        thread_id TEXT PRIMARY KEY,
        command   TEXT NOT NULL
    );
    -- For what the person wrote, which few of the items are.
    CREATE INDEX IF NOT EXISTS items_user_messages
        ON items(thread_id) WHERE json_extract(data, '$.body.kind') = 'user_message';
    -- As in 5, and those whose agent has to start again.
    DROP INDEX IF EXISTS threads_active_recovery;
    CREATE INDEX threads_active_recovery
        ON threads(id) WHERE json_extract(data, '$.status') IN ('running', 'waiting_approval')
            OR json_array_length(data, '$.waiting_on') > 0
            OR json_extract(data, '$.starts_again')
            OR json_extract(data, '$.handover') IS NOT NULL;
    "#,
    // 9: when each thread was last used, and whether its agent finished
    // something that nobody has looked at. Not kept in the threads alone:
    // whoever changes one writes it whole, with what it knew of these.
    r#"
    CREATE TABLE IF NOT EXISTS marks (
        thread_id  TEXT PRIMARY KEY,
        used_at_ms INTEGER NOT NULL DEFAULT 0,
        is_unread  INTEGER NOT NULL DEFAULT 0,
        -- A turn ended, but what it left running in the background hadn't.
        has_ended  INTEGER NOT NULL DEFAULT 0
    );
    INSERT OR IGNORE INTO marks(thread_id, used_at_ms)
        SELECT thread_id, MAX(CASE 'integer'
                WHEN json_type(data, '$.ended_at_ms') THEN json_extract(data, '$.ended_at_ms')
                WHEN json_type(data, '$.started_at_ms') THEN json_extract(data, '$.started_at_ms')
                ELSE 0 END)
        FROM turns WHERE json_valid(data) GROUP BY thread_id;
    UPDATE threads
        SET data = json_set(data, '$.used_at_ms',
            (SELECT used_at_ms FROM marks WHERE thread_id = threads.id))
        WHERE json_valid(data) AND id IN (SELECT thread_id FROM marks);
    "#,
    // 10: several projects may work in the same folder, and one's folder can
    // change. (SQLite can't take a UNIQUE away: the table is made anew.)
    r#"
    CREATE TABLE projects_new (
        id            TEXT PRIMARY KEY,
        root_path     TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        data          TEXT NOT NULL
    );
    INSERT INTO projects_new SELECT id, root_path, created_at_ms, data FROM projects;
    DROP TABLE projects;
    ALTER TABLE projects_new RENAME TO projects;
    CREATE INDEX projects_root ON projects(root_path);
    "#,
    // 11: the threads whose agent's shell may have left their folder. Kept
    // by itself: the step that did it may say later on that it was another.
    r#"
    CREATE TABLE IF NOT EXISTS shells_left (thread_id TEXT PRIMARY KEY);
    "#,
];

const MESSAGES_FROM_THE_END: &str = "SELECT data FROM items INDEXED BY items_thread
     WHERE thread_id = ?1
       AND json_extract(data, '$.body.kind') = 'user_message'
       AND json_extract(data, '$.parent_id') IS NULL
     ORDER BY ordinal DESC";

const PERSONS_WORDS: &str = "SELECT json_extract(items.data, '$.body.text')
     FROM threads JOIN items INDEXED BY items_user_messages ON items.thread_id = threads.id
     WHERE threads.project_id = ?1
       AND json_extract(items.data, '$.body.kind') = 'user_message'
       AND json_extract(items.data, '$.body.from') IS NULL
       AND json_extract(items.data, '$.parent_id') IS NULL
       AND coalesce(json_array_length(items.data, '$.body.attachments'), 0) = 0
       AND length(json_extract(items.data, '$.body.text')) <= ?2";

/// What a commit writes down of a project's inbox, in the same transaction
/// as the events.
#[derive(Debug)]
pub struct InboxWrite {
    pub project: ProjectId,
    /// The inbox as it is after these events, if they changed it.
    pub saved: Option<Vec<u8>>,
    /// The number of the step these events do.
    pub done: Option<u64>,
}

/// Result of assembling a length-prefixed `ServerMsg::Snapshot` wire frame for
/// `Topic::Thread` directly from SQLite's stored JSON blobs.
#[derive(Debug, PartialEq, Eq)]
pub enum RawThreadSnapshot {
    /// The thread does not exist or is currently set aside.
    Missing,
    /// The thread exceeds `max_whole` items or contains a row that requires
    /// full structured deserialization; fall back to `Core::snapshot`.
    Fallback,
    /// The assembled JSON payload would exceed `max_frame_bytes` (capped
    /// before extending the buffer).
    TooBig,
    /// Complete `[u32 be len][JSON]` wire frame for `ServerMsg::Snapshot`,
    /// paired with the consistent database sequence number `seq`.
    Ready { seq: u64, frame: Vec<u8> },
}

/// How long the copy made before an upgrade is kept.
const KEEP_COPY: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The most messages one search looks at.
const MAX_FOUND: usize = 10_000;
/// The longest text that is searched for, in letters.
const MAX_SOUGHT: usize = 200;

pub struct Store {
    conn: Connection,
    /// What nobody is to see now, though it is all still there.
    aside: Aside,
    /// The copy made before the last upgrade, while there may be one.
    copy: Option<PathBuf>,
    /// The daemon as a test kills it.
    #[cfg(feature = "test-support")]
    pub life: Life,
}

/// Threads and projects that the person deleted and can still take back
/// (`Event::ThreadAside`). Kept in memory alone: for a daemon that is killed
/// meanwhile, nothing was deleted.
#[derive(Default)]
struct Aside {
    threads: HashSet<ThreadId>,
    projects: HashSet<ProjectId>,
}

impl Aside {
    fn is_empty(&self) -> bool {
        self.threads.is_empty() && self.projects.is_empty()
    }

    fn has(&self, thread: &Thread) -> bool {
        self.threads.contains(&thread.id) || self.projects.contains(&thread.project_id)
    }

    /// Whether `event` is about something nobody is to see.
    fn hides(&self, conn: &Connection, event: &Event) -> Result<bool> {
        if self.is_empty() {
            return Ok(false);
        }
        Ok(match event {
            // They say themselves that it goes, or is back.
            Event::ThreadDeleted { .. }
            | Event::ProjectRemoved { .. }
            | Event::ThreadAside { .. }
            | Event::ProjectAside { .. }
            | Event::ProjectBack { .. } => false,
            Event::ThreadCreated { thread }
            | Event::ThreadUpdated { thread }
            | Event::ThreadBack { thread } => self.has(thread),
            Event::ProjectAdded { project } | Event::ProjectUpdated { project } => {
                self.projects.contains(&project.id)
            }
            Event::NotesChanged { project_id }
            | Event::AllowedChanged { project_id }
            | Event::ProjectContextChanged { project_id }
            | Event::ArtifactsChanged { project_id, .. } => self.projects.contains(project_id),
            Event::AutomationUpdated { automation } => {
                self.projects.contains(&automation.spec.project_id)
            }
            Event::NoticeShown { project_id, .. } => self.projects.contains(project_id),
            Event::AutomationDeleted { .. }
            | Event::MarketplacesChanged
            | Event::AgentHasChanged { .. }
            | Event::ModelsChanged { .. }
            | Event::DeleteSettled { .. }
            | Event::NoticeGone { .. } => false,
            Event::TurnStarted { .. }
            | Event::TurnUpdated { .. }
            | Event::ItemUpserted { .. }
            | Event::RequestOpened { .. }
            | Event::RequestUpdated { .. }
            | Event::QueueUpdated { .. } => match event.thread_id() {
                Some(thread) if self.threads.contains(thread) => true,
                Some(thread) if !self.projects.is_empty() => project_of(conn, thread)?
                    .is_some_and(|project| self.projects.contains(&project)),
                _ => false,
            },
        })
    }

    fn hear(&mut self, event: &Event) {
        match event {
            Event::ThreadAside { thread_id } => {
                self.threads.insert(thread_id.clone());
            }
            Event::ThreadBack { thread } => {
                self.threads.remove(&thread.id);
            }
            Event::ThreadDeleted { thread_id } => {
                self.threads.remove(thread_id);
            }
            Event::ProjectAside { project_id } => {
                self.projects.insert(project_id.clone());
            }
            Event::ProjectBack { project } => {
                self.projects.remove(&project.id);
            }
            Event::ProjectRemoved { project_id } => {
                self.projects.remove(project_id);
            }
            _ => {}
        }
    }
}

/// A daemon that a test ends at a chosen point: after so many writes none is
/// taken any more, as if it had been killed right after the last one.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Default)]
pub struct Life(std::sync::Arc<std::sync::Mutex<LifeState>>);

#[cfg(feature = "test-support")]
#[derive(Debug, Default)]
struct LifeState {
    writes: usize,
    ends_after: Option<usize>,
    /// The one write that is refused.
    fails: Option<usize>,
    refused: usize,
    /// The next look at whether a shell left can't be had.
    is_look_refused: bool,
}

#[cfg(feature = "test-support")]
impl Life {
    pub fn ends_after(&self, writes: usize) {
        self.lock().ends_after = Some(writes);
    }

    pub fn is_over(&self) -> bool {
        let state = self.lock();
        state.ends_after.is_some_and(|last| state.writes >= last)
    }

    /// The next write but `skip` is refused, as on a disk that is full just
    /// then. Those after it are taken.
    pub fn fails_once(&self, skip: usize) {
        let mut state = self.lock();
        state.fails = Some(state.writes + skip);
    }

    /// Whether that has happened.
    pub fn has_failed(&self) -> bool {
        self.lock().fails.is_none()
    }

    /// How many writes were refused.
    pub fn refused(&self) -> usize {
        self.lock().refused
    }

    pub fn writes(&self) -> usize {
        self.lock().writes
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LifeState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The next [`Store::has_shell_left`] fails.
    pub fn refuses_a_look(&self) {
        self.lock().is_look_refused = true;
    }

    fn look(&self) -> Result<()> {
        let is_refused = std::mem::take(&mut self.lock().is_look_refused);
        anyhow::ensure!(!is_refused, "the disk can't be read");
        Ok(())
    }

    fn check(&self) -> Result<()> {
        let is_over = self.is_over();
        let mut state = self.lock();
        let writes = state.writes;
        let fails = !is_over && state.fails.take_if(|at| *at == writes).is_some();
        state.refused += usize::from(is_over || fails);
        anyhow::ensure!(!is_over, "the daemon was killed");
        anyhow::ensure!(!fails, "the disk is full");
        Ok(())
    }

    fn wrote(&self) {
        self.lock().writes += 1;
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        private(path).with_context(|| format!("open {}", path.display()))?;
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut copy = path.as_os_str().to_owned();
        copy.push(".before-upgrade");
        Self::init(conn, Some(copy.into()))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, copy: Option<PathBuf>) -> Result<Self> {
        conn.set_prepared_statement_cache_capacity(64);
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA temp_store=MEMORY;
             PRAGMA cache_size=-4000;
             PRAGMA mmap_size=33554432;
             PRAGMA secure_delete=ON;",
        )?;
        let mut store = Self {
            conn,
            aside: Aside::default(),
            copy,
            #[cfg(feature = "test-support")]
            life: Life::default(),
        };
        store.migrate()?;
        store.shrink_memory();
        Ok(store)
    }

    /// Ask SQLite to release unused page-cache and scratch memory back to the
    /// allocator (called after startup migrations/recovery and on idle).
    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    fn migrate(&mut self) -> Result<()> {
        let version = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
        let version = usize::try_from(version).unwrap_or(usize::MAX);
        anyhow::ensure!(
            version <= MIGRATIONS.len(),
            "a newer version of the app has written here: update the app to open it"
        );
        if version == MIGRATIONS.len() {
            self.rewrite();
            if self.copy.as_deref().is_some_and(is_old) {
                self.drop_copy();
            }
            return Ok(());
        }
        if version > 0
            && let Some(copy) = &self.copy
        {
            self.copy_to(copy)
                .context("copying what is there before the upgrade")?;
        }
        // A table that others refer to may be made anew: that is looked at
        // again before each step counts. (Inside a transaction the setting
        // does nothing.)
        self.conn.pragma_update(None, "foreign_keys", false)?;
        let done = self.migrate_from(version);
        self.conn.pragma_update(None, "foreign_keys", true)?;
        done?;
        self.rewrite();
        self.empty_log();
        Ok(())
    }

    fn migrate_from(&mut self, version: usize) -> Result<()> {
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = self.conn.transaction()?;
            let lost = "SELECT COUNT(*) FROM pragma_foreign_key_check";
            let before: i64 = tx.query_row(lost, [], |r| r.get(0))?;
            tx.execute_batch(sql)
                .with_context(|| format!("migration {}", i + 1))?;
            let after: i64 = tx.query_row(lost, [], |r| r.get(0))?;
            anyhow::ensure!(after <= before, "migration {} lost something", i + 1);
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
            tracing::info!(version = i + 1, "applied migration");
        }
        Ok(())
    }

    /// Write the file anew after an upgrade from before `secure_delete`: what
    /// was deleted then is still in its unused parts. If that can't be done
    /// (a full disk), the next start tries again.
    fn rewrite(&self) {
        let left = "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'to_rewrite')";
        if !matches!(self.conn.query_row(left, [], |r| r.get(0)), Ok(true)) {
            return;
        }
        // Not in memory: it is as large as the file.
        let done = self
            .conn
            .execute_batch("PRAGMA temp_store=FILE; VACUUM; DROP TABLE to_rewrite;");
        if let Err(err) = done {
            tracing::warn!(%err, "the database couldn't be written anew yet");
        }
        let _ = self.conn.execute_batch("PRAGMA temp_store=MEMORY");
    }

    /// Write everything to a new file at `dest`, in place of an older one.
    fn copy_to(&self, dest: &Path) -> Result<()> {
        let mut unfinished = dest.as_os_str().to_owned();
        unfinished.push(".tmp");
        let unfinished = PathBuf::from(unfinished);
        remove(&unfinished)?;
        // An empty file is taken as it is, with its rights.
        private(&unfinished)?;
        self.conn
            .execute("VACUUM INTO ?1", params![unfinished.to_string_lossy()])?;
        std::fs::rename(&unfinished, dest)?;
        Ok(())
    }

    fn drop_copy(&mut self) {
        if let Some(copy) = &self.copy {
            match remove(copy) {
                Ok(()) => self.copy = None,
                Err(err) => tracing::warn!(%err, "the copy from before the upgrade stays"),
            }
        }
    }

    /// Write what the write-ahead log holds into the database and empty the
    /// log: older versions of what was changed stay in it until then.
    fn empty_log(&self) {
        let emptied = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                r.get::<_, i64>(0)
            });
        if !matches!(emptied, Ok(0)) {
            tracing::warn!(?emptied, "the database's log couldn't be emptied yet");
        }
    }

    // -- writes -------------------------------------------------------------

    /// Number events and apply them to projections atomically. One about a
    /// thread that is deleted (what its agent still said) is left out. One
    /// about something set aside is written down and not in what is returned:
    /// nobody hears of it.
    pub fn commit(&mut self, events: Vec<Event>) -> Result<Vec<EventEnvelope>> {
        self.commit_with(events, &[])
    }

    /// [`Store::commit`], and what it means for projects' inboxes.
    pub fn commit_with(
        &mut self,
        events: Vec<Event>,
        inboxes: &[InboxWrite],
    ) -> Result<Vec<EventEnvelope>> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        let tx = self.conn.transaction()?;
        for write in inboxes {
            tx.prepare_cached(
                "INSERT INTO project_work(project_id, inbox, done) VALUES (?1, ?2, COALESCE(?3, 0))
                 ON CONFLICT(project_id) DO UPDATE SET
                     inbox = COALESCE(?2, inbox), done = MAX(done, COALESCE(?3, 0))",
            )?
            .execute(params![
                write.project.as_str(),
                write.saved,
                write.done.map(|n| n as i64)
            ])?;
        }
        let mut out = Vec::with_capacity(events.len());
        let (mut deleted, mut finished) = (false, Vec::new());
        let tracks_aside = !self.aside.is_empty() || events.iter().any(changes_aside);
        let mut aside = tracks_aside.then(|| Aside {
            threads: self.aside.threads.clone(),
            projects: self.aside.projects.clone(),
        });
        for event in events {
            let has_thread = match (&event, event.thread_id()) {
                (Event::ThreadCreated { .. } | Event::ThreadDeleted { .. }, _) | (_, None) => true,
                (_, Some(thread)) => thread_exists(&tx, thread)?,
            };
            if !has_thread {
                tracing::debug!("an event about a thread that isn't there");
                continue;
            }
            deleted |= matches!(
                event,
                Event::ThreadDeleted { .. }
                    | Event::ProjectRemoved { .. }
                    | Event::AutomationDeleted { .. }
            );
            finished.extend(note_use(&tx, &event)?);
            apply(&tx, &event)?;
            let hidden = if let Some(aside) = &mut aside {
                aside.hear(&event);
                aside.hides(&tx, &event)?
            } else {
                false
            };
            if !hidden {
                out.push(numbered(&tx, event)?);
            }
        }
        say_how_they_stand(&tx, &mut out, &finished)?;
        tx.commit()?;
        if let Some(aside) = aside {
            self.aside = aside;
        }
        #[cfg(feature = "test-support")]
        self.life.wrote();
        if deleted {
            self.drop_copy();
            self.empty_log();
        }
        Ok(out)
    }

    /// The person looked at these threads. Answers what is to be told of it.
    pub fn mark_seen(&mut self, threads: &[ThreadId]) -> Result<Vec<EventEnvelope>> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        let tx = self.conn.transaction()?;
        let mut out = Vec::new();
        for id in threads {
            let sql = "UPDATE marks SET is_unread = 0 WHERE thread_id = ?1 AND is_unread";
            if tx.prepare_cached(sql)?.execute([id.as_str()])? == 0 {
                continue;
            }
            let Some(mut thread) = stored_thread(&tx, id)? else {
                continue;
            };
            thread.is_unread = false;
            if self.aside.has(&thread) {
                apply(&tx, &Event::ThreadUpdated { thread })?;
                continue;
            }
            let event = Event::ThreadUpdated { thread };
            apply(&tx, &event)?;
            out.push(numbered(&tx, event)?);
        }
        tx.commit()?;
        #[cfg(feature = "test-support")]
        self.life.wrote();
        Ok(out)
    }

    /// There is something new to see in it, though none of its turns ended now. Answers what is to be told of it, if that is news.
    pub fn mark_unseen(&mut self, id: &ThreadId) -> Result<Option<EventEnvelope>> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        let tx = self.conn.transaction()?;
        let sql = "UPDATE marks SET is_unread = 1 WHERE thread_id = ?1";
        tx.prepare_cached(sql)?.execute([id.as_str()])?;
        let Some(mut thread) = stored_thread(&tx, id)? else {
            return Ok(None);
        };
        // (Not in every chat: a project's own never is.)
        let (_, is_unread) = marks(&tx, &thread, false)?;
        let mut out = None;
        if is_unread != thread.is_unread {
            thread.is_unread = is_unread;
            let is_aside = self.aside.has(&thread);
            let event = Event::ThreadUpdated { thread };
            apply(&tx, &event)?;
            if !is_aside {
                out = Some(numbered(&tx, event)?);
            }
        }
        tx.commit()?;
        #[cfg(feature = "test-support")]
        self.life.wrote();
        Ok(out)
    }

    /// A project's inbox as it was last written, and the number of the last
    /// step that was done.
    pub fn inbox(&self, project: &ProjectId) -> Result<(Option<Vec<u8>>, u64)> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT inbox, done FROM project_work WHERE project_id = ?1")?;
        let row = stmt
            .query_row([project.as_str()], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as u64))
            })
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    /// The bytes can't be read: the project goes on without them, and they
    /// are kept.
    pub fn put_inbox_aside(&self, project: &ProjectId) -> Result<()> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        self.conn
            .prepare_cached(
                "UPDATE project_work SET unreadable = inbox, inbox = NULL WHERE project_id = ?1",
            )?
            .execute([project.as_str()])?;
        Ok(())
    }

    /// The number of a new thread of `project`: one that no other thread of
    /// it had, deleted ones included.
    pub fn new_thread_number(&self, project: &ProjectId) -> Result<u32> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        Ok(self
            .conn
            .prepare_cached(
                "INSERT INTO project_work(project_id, threads) VALUES (?1, 1)
                 ON CONFLICT(project_id) DO UPDATE SET threads = threads + 1
                 RETURNING threads",
            )?
            .query_row([project.as_str()], |r| r.get(0))?)
    }

    /// Projection-only update for a streaming item (it gets no number).
    pub fn snapshot_item(&mut self, item: &Item) -> Result<()> {
        if !thread_exists(&self.conn, &item.thread_id)? {
            return Ok(());
        }
        #[cfg(feature = "test-support")]
        self.life.check()?;
        upsert_item(&self.conn, item)
    }

    /// Projection-only batch update for streaming items in a single transaction.
    pub fn snapshot_items(&mut self, items: &[Item]) -> Result<()> {
        match items {
            [] => Ok(()),
            [one] => self.snapshot_item(one),
            many => {
                let mut alive: HashSet<&ThreadId> = HashSet::new();
                for item in many {
                    if !alive.contains(&item.thread_id)
                        && thread_exists(&self.conn, &item.thread_id)?
                    {
                        alive.insert(&item.thread_id);
                    }
                }
                if alive.is_empty() {
                    return Ok(());
                }
                #[cfg(feature = "test-support")]
                self.life.check()?;
                let tx = self.conn.transaction()?;
                for item in many {
                    if alive.contains(&item.thread_id) {
                        upsert_item(&tx, item)?;
                    }
                }
                tx.commit()?;
                Ok(())
            }
        }
    }

    pub fn record_process(&self, pid: u32, kind: &str, thread_id: Option<&ThreadId>) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO processes(pid, started_at_ms, kind, thread_id) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![pid, now_ms(), kind, thread_id.map(|t| t.as_str())])?;
        Ok(())
    }

    /// [`Store::record_process`] as of `at_ms` (tests: a record older than
    /// the process now holding its pid).
    #[doc(hidden)]
    pub fn record_process_at(&self, pid: u32, kind: &str, at_ms: i64) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO processes(pid, started_at_ms, kind, thread_id) VALUES (?1, ?2, ?3, NULL)",
            )?
            .execute(params![pid, at_ms, kind])?;
        Ok(())
    }

    pub fn forget_process(&self, pid: u32) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM processes WHERE pid = ?1")?
            .execute(params![pid])?;
        Ok(())
    }

    /// What sets up a thread's new worktree, until it ran or the person
    /// said no.
    pub fn set_setup(&self, thread: &ThreadId, command: Option<&str>) -> Result<()> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        match command {
            Some(command) => self
                .conn
                .prepare_cached(
                    "INSERT INTO setups(thread_id, command) VALUES (?1, ?2)
                     ON CONFLICT(thread_id) DO UPDATE SET command = excluded.command",
                )?
                .execute(params![thread.as_str(), command])?,
            None => self
                .conn
                .prepare_cached("DELETE FROM setups WHERE thread_id = ?1")?
                .execute(params![thread.as_str()])?,
        };
        Ok(())
    }

    pub fn setup(&self, thread: &ThreadId) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT command FROM setups WHERE thread_id = ?1")?;
        Ok(stmt
            .query_row(params![thread.as_str()], |r| r.get(0))
            .optional()?)
    }

    /// Keep what a view asked to remember (its latest value only).
    pub fn set_view_state(
        &self,
        thread: &ThreadId,
        item: &loft_protocol::ItemId,
        state: &serde_json::Value,
    ) -> Result<()> {
        if !thread_exists(&self.conn, thread)? {
            return Ok(());
        }
        self.conn
            .prepare_cached(
                "INSERT INTO view_state(thread_id, item_id, updated_at_ms, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(thread_id, item_id) DO UPDATE SET
                     updated_at_ms = excluded.updated_at_ms, data = excluded.data",
            )?
            .execute(params![thread.as_str(), item.as_str(), now_ms(), json(state)?])?;
        Ok(())
    }

    /// What a view remembered, if anything.
    pub fn view_state(
        &self,
        thread: &ThreadId,
        item: &loft_protocol::ItemId,
    ) -> Result<Option<serde_json::Value>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT data FROM view_state WHERE thread_id = ?1 AND item_id = ?2")?;
        let parsed = stmt
            .query_row(params![thread.as_str(), item.as_str()], |r| {
                Ok(serde_json::from_slice(r.get_ref(0)?.as_bytes().unwrap_or_default()).ok())
            })
            .optional()?
            .flatten();
        Ok(parsed)
    }

    /// Recorded agent processes: pid, kind, and when each was recorded.
    pub fn processes(&self) -> Result<Vec<(u32, String, i64)>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT pid, kind, started_at_ms FROM processes")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, u32>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // -- reads --------------------------------------------------------------

    pub fn max_seq(&self) -> Result<u64> {
        let seq: i64 = self
            .conn
            .prepare_cached("SELECT seq FROM last_event")?
            .query_row([], |r| r.get(0))?;
        Ok(seq as u64)
    }

    /// Assemble a length-prefixed (`[u32 be len][JSON]`) `ServerMsg::Snapshot`
    /// wire frame for `Topic::Thread` straight from SQLite's stored JSON blobs,
    /// validating every row's JSON syntax and protocol schema and capping the
    /// payload at `max_frame_bytes` before allocating.
    pub fn thread_snapshot_raw_frame(
        &mut self,
        sub_id: u64,
        id: &ThreadId,
        max_whole: usize,
        max_frame_bytes: usize,
    ) -> Result<RawThreadSnapshot> {
        use std::io::Write as _;

        if self.aside.threads.contains(id) {
            return Ok(RawThreadSnapshot::Missing);
        }
        let max_wire_bytes = max_frame_bytes.min(u32::MAX as usize).saturating_add(4);
        // Deferred read transaction keeps `seq` and all projection tables on a
        // single SQLite point-in-time snapshot even if another connection writes.
        let tx = self.conn.transaction()?;
        let seq: i64 = tx
            .prepare_cached("SELECT seq FROM last_event")?
            .query_row([], |r| r.get(0))?;
        let seq = seq as u64;
        let init_cap = (16 * 1024).min(max_wire_bytes);
        let mut buf = Vec::with_capacity(init_cap);
        let mut header = Vec::with_capacity(128);
        header.extend_from_slice(&[0u8; 4]);
        write!(
            &mut header,
            r#"{{"type":"snapshot","sub_id":{sub_id},"snapshot":{{"kind":"thread","seq":{seq},"thread":"#
        )?;
        if !try_extend(&mut buf, &header, max_wire_bytes) {
            return Ok(RawThreadSnapshot::TooBig);
        }
        enum ThreadRow {
            Aside,
            Fallback,
            TooBig,
            Ok,
        }
        let thread_state = {
            let mut thread_stmt =
                tx.prepare_cached("SELECT project_id, data FROM threads WHERE id = ?1")?;
            thread_stmt
                .query_row([id.as_str()], |row| {
                    if !self.aside.projects.is_empty() {
                        let project = row.get_ref(0)?.as_str()?;
                        if self.aside.projects.contains(&ProjectId(project.to_owned())) {
                            return Ok(ThreadRow::Aside);
                        }
                    }
                    let Some(bytes) = raw_json_bytes(row.get_ref(1)?) else {
                        return Ok(ThreadRow::Fallback);
                    };
                    if buf.len().saturating_add(bytes.len()) > max_wire_bytes {
                        return Ok(ThreadRow::TooBig);
                    }
                    if !raw_validate::is_valid_thread(bytes) {
                        return Ok(ThreadRow::Fallback);
                    }
                    if !try_extend(&mut buf, bytes, max_wire_bytes) {
                        return Ok(ThreadRow::TooBig);
                    }
                    Ok(ThreadRow::Ok)
                })
                .optional()?
        };
        match thread_state {
            None | Some(ThreadRow::Aside) => return Ok(RawThreadSnapshot::Missing),
            Some(ThreadRow::Fallback) => return Ok(RawThreadSnapshot::Fallback),
            Some(ThreadRow::TooBig) => return Ok(RawThreadSnapshot::TooBig),
            Some(ThreadRow::Ok) => {}
        }

        if !try_extend(&mut buf, br#","turns":["#, max_wire_bytes) {
            return Ok(RawThreadSnapshot::TooBig);
        }
        match append_raw_json_rows(
            &tx,
            "SELECT data FROM turns WHERE thread_id = ?1 ORDER BY ordinal",
            id.as_str(),
            None,
            max_wire_bytes,
            raw_validate::is_valid_turn,
            &mut buf,
        )? {
            RawAppend::Ok => {}
            RawAppend::Fallback => return Ok(RawThreadSnapshot::Fallback),
            RawAppend::TooBig => return Ok(RawThreadSnapshot::TooBig),
        }

        if !try_extend(&mut buf, br#"],"items":["#, max_wire_bytes) {
            return Ok(RawThreadSnapshot::TooBig);
        }
        match append_raw_json_rows(
            &tx,
            "SELECT data FROM items WHERE thread_id = ?1 ORDER BY ordinal",
            id.as_str(),
            Some(max_whole),
            max_wire_bytes,
            raw_validate::is_valid_item,
            &mut buf,
        )? {
            RawAppend::Ok => {}
            RawAppend::Fallback => return Ok(RawThreadSnapshot::Fallback),
            RawAppend::TooBig => return Ok(RawThreadSnapshot::TooBig),
        }

        if !try_extend(&mut buf, br#"],"requests":["#, max_wire_bytes) {
            return Ok(RawThreadSnapshot::TooBig);
        }
        match append_raw_json_rows(
            &tx,
            "SELECT data FROM requests WHERE thread_id = ?1",
            id.as_str(),
            None,
            max_wire_bytes,
            raw_validate::is_valid_request,
            &mut buf,
        )? {
            RawAppend::Ok => {}
            RawAppend::Fallback => return Ok(RawThreadSnapshot::Fallback),
            RawAppend::TooBig => return Ok(RawThreadSnapshot::TooBig),
        }
        if !try_extend(&mut buf, b"]", max_wire_bytes) {
            return Ok(RawThreadSnapshot::TooBig);
        }

        enum QueueRow {
            Ok,
            Fallback,
            TooBig,
        }
        let queue_state = {
            let mut queue_stmt =
                tx.prepare_cached("SELECT data FROM queues WHERE thread_id = ?1")?;
            queue_stmt
                .query_row([id.as_str()], |row| {
                    let Some(bytes) = raw_json_bytes(row.get_ref(0)?) else {
                        return Ok(QueueRow::Fallback);
                    };
                    if bytes.len() > max_wire_bytes {
                        return Ok(QueueRow::TooBig);
                    }
                    let Some(non_empty) = raw_validate::validate_queue(bytes) else {
                        return Ok(QueueRow::Fallback);
                    };
                    if non_empty {
                        if buf
                            .len()
                            .saturating_add(br#","queue":"#.len())
                            .saturating_add(bytes.len())
                            > max_wire_bytes
                        {
                            return Ok(QueueRow::TooBig);
                        }
                        if !try_extend(&mut buf, br#","queue":"#, max_wire_bytes)
                            || !try_extend(&mut buf, bytes, max_wire_bytes)
                        {
                            return Ok(QueueRow::TooBig);
                        }
                    }
                    Ok(QueueRow::Ok)
                })
                .optional()?
        };
        match queue_state {
            None | Some(QueueRow::Ok) => {}
            Some(QueueRow::Fallback) => return Ok(RawThreadSnapshot::Fallback),
            Some(QueueRow::TooBig) => return Ok(RawThreadSnapshot::TooBig),
        }

        if !try_extend(&mut buf, b"}}", max_wire_bytes) {
            return Ok(RawThreadSnapshot::TooBig);
        }
        let payload_len = u32::try_from(buf.len() - 4).context("thread snapshot exceeds u32")?;
        buf[..4].copy_from_slice(&payload_len.to_be_bytes());
        Ok(RawThreadSnapshot::Ready { seq, frame: buf })
    }

    /// All but those set aside, as in everything here that doesn't say
    /// otherwise.
    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut projects = self.projects_and_aside()?;
        projects.retain(|project| !self.aside.projects.contains(&project.id));
        Ok(projects)
    }

    /// With those set aside: for what must not take their folders for free.
    pub fn projects_and_aside(&self) -> Result<Vec<Project>> {
        self.query_data(
            "SELECT data FROM projects ORDER BY created_at_ms, rowid",
            [],
        )
    }

    pub fn project(&self, id: &ProjectId) -> Result<Option<Project>> {
        if self.aside.projects.contains(id) {
            return Ok(None);
        }
        self.project_even_aside(id)
    }

    pub fn project_even_aside(&self, id: &ProjectId) -> Result<Option<Project>> {
        self.query_one("SELECT data FROM projects WHERE id = ?1", [id.as_str()])
    }

    /// The project whose (first) folder this is: the oldest, if there are
    /// several.
    pub fn project_by_path(&self, root_path: &str) -> Result<Option<Project>> {
        let mut there = self.projects_by_path(root_path)?;
        there.retain(|project| !self.aside.projects.contains(&project.id));
        Ok(there.into_iter().next())
    }

    pub fn project_by_path_even_aside(&self, root_path: &str) -> Result<Option<Project>> {
        Ok(self.projects_by_path(root_path)?.into_iter().next())
    }

    fn projects_by_path(&self, root_path: &str) -> Result<Vec<Project>> {
        self.query_data(
            "SELECT data FROM projects WHERE root_path = ?1 ORDER BY created_at_ms, rowid",
            [root_path],
        )
    }

    /// Every turn that reported what it used, oldest first.
    pub fn turns_with_usage(&self) -> Result<Vec<Turn>> {
        self.query_data(
            "SELECT data FROM turns WHERE json_extract(data, '$.usage') IS NOT NULL \
             ORDER BY json_extract(data, '$.started_at_ms')",
            [],
        )
    }

    /// The thread's latest turn that says anything of the whole chat's use.
    pub fn last_whole_count(&self, thread: &ThreadId) -> Result<Option<Turn>> {
        self.query_one(
            "SELECT data FROM turns WHERE thread_id = ?1 \
             AND json_extract(data, '$.usage.whole') IS NOT NULL ORDER BY ordinal DESC LIMIT 1",
            [thread.as_str()],
        )
    }

    /// Whether another agent than `harness` did a turn of the thread after the
    /// turn `after`. (Turns from before that was kept say nothing.)
    pub fn had_another_agent(
        &self,
        thread: &ThreadId,
        harness: &HarnessId,
        after: Option<u32>,
    ) -> Result<bool> {
        let after = after.map_or(-1, i64::from);
        let mut stmt = self.conn.prepare_cached(
            "SELECT 1 FROM turns WHERE thread_id = ?1 AND ordinal > ?2 \
             AND json_extract(data, '$.harness') <> ?3 LIMIT 1",
        )?;
        Ok(stmt.exists(params![thread.as_str(), after, harness.as_str()])?)
    }

    /// Every automation, oldest first.
    pub fn automations(&self) -> Result<Vec<Automation>> {
        let mut automations = self.automations_and_aside()?;
        automations.retain(|it| !self.aside.projects.contains(&it.spec.project_id));
        Ok(automations)
    }

    pub fn automations_and_aside(&self) -> Result<Vec<Automation>> {
        self.query_data("SELECT data FROM automations ORDER BY created_at_ms", [])
    }

    pub fn automation(&self, id: &AutomationId) -> Result<Option<Automation>> {
        let automation: Option<Automation> =
            self.query_one("SELECT data FROM automations WHERE id = ?1", [id.as_str()])?;
        Ok(automation.filter(|it| !self.aside.projects.contains(&it.spec.project_id)))
    }

    pub fn threads(&self) -> Result<Vec<Thread>> {
        let mut threads = self.threads_and_aside()?;
        threads.retain(|thread| !self.aside.has(thread));
        Ok(threads)
    }

    /// With those set aside: for what must not take their folders and
    /// branches for free.
    pub fn threads_and_aside(&self) -> Result<Vec<Thread>> {
        self.query_data("SELECT data FROM threads ORDER BY updated_at_ms DESC", [])
    }

    /// The threads of one project, as [`Store::threads`] orders them.
    pub fn threads_of(&self, project: &ProjectId) -> Result<Vec<Thread>> {
        let mut threads = self.threads_of_and_aside(project)?;
        threads.retain(|thread| !self.aside.has(thread));
        Ok(threads)
    }

    pub fn threads_of_and_aside(&self, project: &ProjectId) -> Result<Vec<Thread>> {
        self.query_data(
            "SELECT data FROM threads WHERE project_id = ?1 ORDER BY updated_at_ms DESC",
            [project.as_str()],
        )
    }

    pub fn thread(&self, id: &ThreadId) -> Result<Option<Thread>> {
        let thread = self.thread_even_aside(id)?;
        Ok(thread.filter(|thread| !self.aside.has(thread)))
    }

    pub fn thread_even_aside(&self, id: &ThreadId) -> Result<Option<Thread>> {
        self.query_one("SELECT data FROM threads WHERE id = ?1", [id.as_str()])
    }

    pub fn last_turn(&self, thread: &ThreadId) -> Result<Option<Turn>> {
        self.query_one(
            "SELECT data FROM turns WHERE thread_id = ?1 ORDER BY ordinal DESC LIMIT 1",
            [thread.as_str()],
        )
    }

    pub fn turns(&self, thread: &ThreadId) -> Result<Vec<Turn>> {
        self.query_data(
            "SELECT data FROM turns WHERE thread_id = ?1 ORDER BY ordinal",
            [thread.as_str()],
        )
    }

    pub fn items(&self, thread: &ThreadId) -> Result<Vec<Item>> {
        self.query_data(
            "SELECT data FROM items WHERE thread_id = ?1 ORDER BY ordinal",
            [thread.as_str()],
        )
    }

    /// The messages that turn `turn`, the thread's latest, has so far. (Read
    /// from the end, so that a long chat costs no more than a short one.)
    pub fn messages_of_last_turn(&self, thread: &ThreadId, turn: &TurnId) -> Result<Vec<Item>> {
        let mut stmt = self.conn.prepare_cached(MESSAGES_FROM_THE_END)?;
        let mut rows = stmt.query([thread.as_str()])?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next()? {
            let Some(item) = read::<Item>(row.get_ref(0)?) else {
                continue;
            };
            if item.turn_id.as_ref() != Some(turn) {
                break;
            }
            messages.push(item);
        }
        messages.reverse();
        Ok(messages)
    }

    /// The person's own messages in all chats of a project that aren't
    /// longer than `most`, each whole. One that something came with isn't
    /// among them: its words may mean that.
    pub fn persons_words(&self, project: &ProjectId, most: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(PERSONS_WORDS)?;
        let most = i64::try_from(most).unwrap_or(i64::MAX);
        let rows = stmt.query_map((project.as_str(), most), |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// What a fork was told of the chat it is from: the item before all its
    /// others. No other item is read.
    pub fn context_summary(&self, thread: &ThreadId) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT json_extract(data, '$.body.text') FROM items
             WHERE thread_id = ?1 AND ordinal = 0
               AND json_extract(data, '$.body.kind') = 'context_summary'",
        )?;
        let text = stmt.query_row([thread.as_str()], |row| row.get(0));
        Ok(text.optional()?)
    }

    pub fn items_count(&self, thread: &ThreadId) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM items WHERE thread_id = ?1")?;
        let n: i64 = stmt.query_row([thread.as_str()], |r| r.get(0))?;
        Ok(n.max(0) as usize)
    }

    pub fn top_level_items(&self, thread: &ThreadId) -> Result<Vec<Item>> {
        self.query_data(
            "SELECT data FROM items
             WHERE thread_id = ?1 AND json_extract(data, '$.parent_id') IS NULL
             ORDER BY ordinal",
            [thread.as_str()],
        )
    }

    /// What was said in `thread` and which steps were taken, without what
    /// went into those and came out: that can be very much.
    pub fn told_items(&self, thread: &ThreadId) -> Result<Vec<Item>> {
        self.query_data(
            "SELECT CASE json_extract(data, '$.body.kind') WHEN 'tool_call'
                    THEN json_set(json_remove(data, '$.body.images'),
                                  '$.body.input', NULL, '$.body.output', NULL)
                    ELSE data END
             FROM items
             WHERE thread_id = ?1 AND json_extract(data, '$.parent_id') IS NULL
             ORDER BY ordinal",
            [thread.as_str()],
        )
    }

    pub fn subagent_items(&self, thread: &ThreadId, parent: &ItemId) -> Result<Vec<Item>> {
        self.query_data(
            "SELECT data FROM items
             WHERE thread_id = ?1 AND json_extract(data, '$.parent_id') = ?2
             ORDER BY ordinal",
            [thread.as_str(), parent.as_str()],
        )
    }

    /// Distinct `parent_id`s that have child subagent items in `thread`
    /// (index-only scan on `items_parent`).
    pub fn subagent_parents(&self, thread: &ThreadId) -> Result<Vec<ItemId>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT json_extract(data, '$.parent_id') FROM items
             WHERE thread_id = ?1 AND json_extract(data, '$.parent_id') IS NOT NULL",
        )?;
        let rows = stmt.query_map([thread.as_str()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(ItemId(row?));
        }
        Ok(out)
    }

    /// Threads that were running, waiting for approval, waiting on background
    /// work or for their agent to start again, handed over or on another machine at shutdown (used by `Core::recover` so startup
    /// never deserializes every idle thread's commands).
    pub fn threads_needing_recovery(&self) -> Result<Vec<Thread>> {
        self.query_data(
            "SELECT data FROM threads
             WHERE json_extract(data, '$.status') IN ('running', 'waiting_approval')
                OR json_array_length(data, '$.waiting_on') > 0
                OR json_extract(data, '$.starts_again')
                OR json_extract(data, '$.handover') IS NOT NULL
                OR json_array_length(data, '$.on_machines') > 0
                OR EXISTS (SELECT 1 FROM json_each(data, '$.added')
                           WHERE json_extract(value, '$.waits'))",
            [],
        )
    }

    /// One item of a thread, by id.
    pub fn item(&self, thread: &ThreadId, id: &ItemId) -> Result<Option<Item>> {
        self.query_one(
            "SELECT data FROM items WHERE id = ?1 AND thread_id = ?2",
            [id.as_str(), thread.as_str()],
        )
    }

    /// A thread's items from the newest back, one at a time, until `pick`
    /// takes one: "the last …" without reading the whole thread.
    pub fn find_item_newest_first<T>(
        &self,
        thread: &ThreadId,
        pick: impl FnMut(Item) -> Option<T>,
    ) -> Result<Option<T>> {
        self.find_item_with(thread, "", pick)
    }

    /// The same, looking only at those that have `text` in their stored form: the others aren't read, however much they hold.
    pub fn find_item_with<T>(
        &self,
        thread: &ThreadId,
        text: &str,
        mut pick: impl FnMut(Item) -> Option<T>,
    ) -> Result<Option<T>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT data FROM items WHERE thread_id = ?1 AND instr(data, ?2) > 0 ORDER BY ordinal DESC",
        )?;
        let mut rows = stmt.query([thread.as_str(), text])?;
        while let Some(row) = rows.next()? {
            let Some(item) = read(row.get_ref(0)?) else {
                continue;
            };
            if let Some(found) = pick(item) {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// [`Store::find_item_newest_first`] for the steps that run something or
    /// go somewhere (commands, helpers and those of no known kind), without
    /// what they gave. `None`: one that can't be read.
    pub fn find_run_newest_first<T>(
        &self,
        thread: &ThreadId,
        mut pick: impl FnMut(Option<Item>) -> Option<T>,
    ) -> Result<Option<T>> {
        // (What doesn't say what it is may be one.)
        let mut stmt = self.conn.prepare_cached(
            "SELECT CASE WHEN json_valid(data)
                    THEN json_remove(data, '$.body.output', '$.body.images') END
             FROM items
             WHERE thread_id = ?1 AND CASE WHEN json_valid(data)
                THEN ifnull(json_extract(data, '$.body.kind'), 'tool_call') = 'tool_call'
                    AND ifnull(json_extract(data, '$.body.tool_kind'), 'other')
                        NOT IN ('file_change', 'file_read', 'search', 'web_fetch', 'mcp', 'todo')
                ELSE 1 END
             ORDER BY ordinal DESC",
        )?;
        let mut rows = stmt.query([thread.as_str()])?;
        while let Some(row) = rows.next()? {
            if let Some(found) = pick(read(row.get_ref(0)?)) {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Whether [`Store::shell_left`] was said of the thread.
    pub fn has_shell_left(&self, thread: &ThreadId) -> Result<bool> {
        #[cfg(feature = "test-support")]
        self.life.look()?;
        let sql = "SELECT EXISTS (SELECT 1 FROM shells_left WHERE thread_id = ?1)";
        let mut stmt = self.conn.prepare_cached(sql)?;
        Ok(stmt.query_row([thread.as_str()], |r| r.get(0))?)
    }

    /// The shell of the thread's agent may stand somewhere else than in its
    /// folder, for as long as the thread is there.
    pub fn shell_left(&mut self, thread: &ThreadId) -> Result<()> {
        #[cfg(feature = "test-support")]
        self.life.check()?;
        self.conn
            .prepare_cached(
                "INSERT OR IGNORE INTO shells_left SELECT id FROM threads WHERE id = ?1",
            )?
            .execute([thread.as_str()])?;
        #[cfg(feature = "test-support")]
        self.life.wrote();
        Ok(())
    }

    /// When any of a thread's items last changed.
    pub fn last_item_update_ms(&self, thread: &ThreadId) -> Result<Option<i64>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT MAX(json_extract(data, '$.updated_at_ms')) FROM items WHERE thread_id = ?1",
        )?;
        Ok(stmt.query_row([thread.as_str()], |r| r.get(0))?)
    }

    /// Messages (yours and the agent's) whose stored form mentions `text`
    /// (case-insensitive for ASCII), in timeline order per thread, the thread
    /// that changed last first. A coarse
    /// prefilter: callers check the text itself. Only messages are read out:
    /// tool calls match most short searches and hold most of the bytes. `found`
    /// gets them one by one, at most [`MAX_FOUND`].
    pub fn messages_mentioning(&self, text: &str, mut found: impl FnMut(Item)) -> Result<()> {
        let text: String = text.chars().take(MAX_SOUGHT).collect();
        // Match the text as it appears inside the JSON (quotes, newlines
        // and backslashes are escaped there), as a literal LIKE pattern.
        let json = serde_json::to_string(&text)?;
        let inner = &json[1..json.len() - 1];
        let mut pattern = String::from("%");
        for c in inner.chars() {
            if matches!(c, '%' | '_' | '|') {
                pattern.push('|');
            }
            pattern.push(c);
        }
        pattern.push('%');
        // Without the texts: sorting would hold all of them.
        let mut stmt = self.conn.prepare_cached(
            "SELECT id FROM items WHERE data LIKE ?1 ESCAPE '|'
               AND json_extract(data, '$.body.kind') IN ('user_message', 'assistant_message')
             ORDER BY (SELECT updated_at_ms FROM threads WHERE threads.id = thread_id) DESC,
                 thread_id, ordinal
             LIMIT ?2",
        )?;
        let ids = stmt
            .query_map(params![pattern, MAX_FOUND as i64], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        for id in ids {
            self.query_data("SELECT data FROM items WHERE id = ?1", [id])?
                .into_iter()
                .for_each(&mut found);
        }
        Ok(())
    }

    pub fn requests(&self, thread: &ThreadId) -> Result<Vec<RuntimeRequest>> {
        self.query_data(
            "SELECT data FROM requests WHERE thread_id = ?1",
            [thread.as_str()],
        )
    }

    /// The messages waiting in a thread's queue, in order.
    pub fn queue(&self, thread: &ThreadId) -> Result<Vec<loft_protocol::QueuedMessage>> {
        Ok(self
            .query_one(
                "SELECT data FROM queues WHERE thread_id = ?1",
                [thread.as_str()],
            )?
            .unwrap_or_default())
    }

    /// All turns that were left running (crash recovery).
    pub fn running_turns(&self) -> Result<Vec<Turn>> {
        self.query_data(
            "SELECT data FROM turns WHERE json_extract(data, '$.status') = 'running'",
            [],
        )
    }

    pub fn open_requests(&self) -> Result<Vec<RuntimeRequest>> {
        self.query_data(
            "SELECT data FROM requests WHERE json_extract(data, '$.status') = 'open'",
            [],
        )
    }

    pub fn in_progress_items(&self) -> Result<Vec<Item>> {
        self.query_data(
            "SELECT data FROM items WHERE json_extract(data, '$.status') = 'in_progress'",
            [],
        )
    }

    pub fn next_item_ordinal(&self, thread: &ThreadId) -> Result<u64> {
        let max: Option<i64> = self
            .conn
            .prepare_cached("SELECT MAX(ordinal) FROM items WHERE thread_id = ?1")?
            .query_row([thread.as_str()], |r| r.get(0))?;
        Ok(max.map(|m| m as u64 + 1).unwrap_or(0))
    }

    pub fn next_turn_ordinal(&self, thread: &ThreadId) -> Result<u32> {
        let max: Option<i64> = self
            .conn
            .prepare_cached("SELECT MAX(ordinal) FROM turns WHERE thread_id = ?1")?
            .query_row([thread.as_str()], |r| r.get(0))?;
        Ok(max.map(|m| m as u32 + 1).unwrap_or(1))
    }

    /// Every row that can be read. One that can't must not hide the others.
    fn query_data<T: DeserializeOwned, P: rusqlite::Params>(
        &self,
        sql: &str,
        p: P,
    ) -> Result<Vec<T>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut rows = stmt.query(p)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.extend(read(row.get_ref(0)?));
        }
        Ok(out)
    }

    fn query_one<T: DeserializeOwned, P: rusqlite::Params>(
        &self,
        sql: &str,
        p: P,
    ) -> Result<Option<T>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        stmt.query_row(p, |r| {
            let bytes = r.get_ref(0)?.as_bytes().unwrap_or_default();
            Ok(serde_json::from_slice(bytes))
        })
        .optional()?
        .transpose()
        .map_err(Into::into)
    }
}

/// Make sure the file at `path` is there and only its owner's. Where there are
/// no such rights, the folder's count.
fn private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    drop(file);
    Ok(())
}

fn remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn numbered(conn: &Connection, event: Event) -> Result<EventEnvelope> {
    let seq: i64 = conn
        .prepare_cached("UPDATE last_event SET seq = seq + 1 RETURNING seq")?
        .query_row([], |r| r.get(0))?;
    Ok(EventEnvelope {
        seq: seq as u64,
        at_ms: now_ms(),
        event,
    })
}

/// Write down when the event's thread was used, before the event is applied.
/// Answers the thread if this ends a turn of its that nobody stopped.
fn note_use(conn: &Connection, event: &Event) -> Result<Option<ThreadId>> {
    let (thread, at) = match event {
        Event::TurnStarted { turn } | Event::TurnUpdated { turn } => (
            &turn.thread_id,
            turn.ended_at_ms.unwrap_or(turn.started_at_ms),
        ),
        Event::ItemUpserted { item } => match &item.body {
            ItemBody::UserMessage { from: None, .. } => (&item.thread_id, item.updated_at_ms),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    conn.prepare_cached(
        "INSERT INTO marks(thread_id, used_at_ms) VALUES (?1, ?2)
         ON CONFLICT(thread_id) DO UPDATE SET used_at_ms =
            CASE WHEN used_at_ms > ?3 THEN excluded.used_at_ms
                 ELSE MAX(used_at_ms, excluded.used_at_ms) END",
    )?
    // (The clock was ahead for a while: that doesn't last.)
    .execute(params![thread.as_str(), at, now_ms()])?;
    match event {
        Event::TurnStarted { .. } => {
            conn.prepare_cached(
                "UPDATE marks SET is_unread = 0, has_ended = 0 WHERE thread_id = ?1",
            )?
            .execute([thread.as_str()])?;
            Ok(None)
        }
        Event::TurnUpdated { turn }
            if matches!(turn.status, TurnStatus::Completed | TurnStatus::Failed) =>
        {
            // One that ended long ago may still be written again.
            let sql = "SELECT 1 FROM turns
                       WHERE id = ?1 AND json_extract(data, '$.status') = 'running'";
            let was_running = conn.prepare_cached(sql)?.exists([turn.id.as_str()])?;
            Ok(was_running.then(|| thread.clone()))
        }
        _ => Ok(None),
    }
}

/// Put right what the threads of these events say that isn't theirs to know:
/// whether they wait for the person ([`Thread::waits_for_person`]), when they
/// were used and whether anybody has looked since a turn `finished`. With an
/// event more for one that has none of its own here.
fn say_how_they_stand(
    conn: &Connection,
    events: &mut Vec<EventEnvelope>,
    finished: &[ThreadId],
) -> Result<()> {
    let mut threads: Vec<ThreadId> = Vec::new();
    for envelope in events.iter() {
        let counts = match &envelope.event {
            Event::ThreadCreated { .. }
            | Event::ThreadUpdated { .. }
            | Event::ThreadBack { .. }
            | Event::TurnStarted { .. }
            | Event::TurnUpdated { .. }
            | Event::RequestOpened { .. }
            | Event::RequestUpdated { .. }
            | Event::QueueUpdated { .. } => true,
            Event::ItemUpserted { item } => {
                matches!(item.body, ItemBody::UserMessage { from: None, .. })
            }
            _ => false,
        };
        if counts
            && let Some(thread) = envelope.event.thread_id()
            && !threads.contains(thread)
        {
            threads.push(thread.clone());
        }
    }
    for id in threads {
        let mut own: Vec<&mut Thread> = (events.iter_mut())
            .filter_map(|envelope| match &mut envelope.event {
                Event::ThreadCreated { thread }
                | Event::ThreadUpdated { thread }
                | Event::ThreadBack { thread }
                    if thread.id == id =>
                {
                    Some(thread)
                }
                _ => None,
            })
            .collect();
        let (stored, check_exists) = match own.last() {
            Some(thread) => (Some((**thread).clone()), true),
            None => (stored_thread(conn, &id)?, false),
        };
        // (Or deleted in the same stroke.)
        let Some(mut thread) =
            stored.filter(|_| !check_exists || thread_exists(conn, &id).unwrap_or(false))
        else {
            continue;
        };
        let waits = waits_for_person(conn, &thread)?;
        let (used, unread) = marks(conn, &thread, finished.contains(&id))?;
        let is_right = |thread: &Thread| {
            (thread.waits_for_person, thread.used_at_ms, thread.is_unread) == (waits, used, unread)
        };
        let put_right = |thread: &mut Thread| {
            thread.waits_for_person = waits;
            thread.used_at_ms = used;
            thread.is_unread = unread;
        };
        let was_right = is_right(&thread);
        for thread in &mut own {
            put_right(thread);
        }
        if was_right {
            continue;
        }
        let is_said = !own.is_empty();
        put_right(&mut thread);
        let event = Event::ThreadUpdated { thread };
        apply(conn, &event)?;
        if !is_said {
            events.push(numbered(conn, event)?);
        }
    }
    Ok(())
}

fn stored_thread(conn: &Connection, id: &ThreadId) -> Result<Option<Thread>> {
    Ok(conn
        .prepare_cached("SELECT data FROM threads WHERE id = ?1")?
        .query_row([id.as_str()], |r| Ok(read(r.get_ref(0)?)))
        .optional()?
        .flatten())
}

/// When the thread was last used, and whether its agent finished something
/// that nobody has looked at: `has_finished` says that a turn ended now. What
/// it left running in the background may end later, without a turn.
fn marks(conn: &Connection, thread: &Thread, has_finished: bool) -> Result<(Option<i64>, bool)> {
    let kept = conn
        .prepare_cached("SELECT used_at_ms, is_unread, has_ended FROM marks WHERE thread_id = ?1")?
        .query_row([thread.id.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let Some((used, was_unread, had_ended)): Option<(i64, bool, bool)> = kept else {
        return Ok((None, false));
    };
    // A project's own chat says by its threads how it goes. What is done or
    // put away tells nobody anything any more.
    let can_be = !thread.is_coordinator()
        && !thread.is_resolved()
        && thread.status != ThreadStatus::Archived;
    // One that a limit stopped, or that waits for what it started in the
    // background, isn't at its end.
    let is_at_end = match thread.status {
        ThreadStatus::Idle => thread.limit.is_none() && !thread.is_waiting(),
        ThreadStatus::Error => true,
        _ => false,
    };
    let has_ended = can_be && (had_ended || has_finished);
    let is_unread = can_be && (was_unread || has_ended && is_at_end);
    let has_ended = has_ended && !is_at_end;
    if (is_unread, has_ended) != (was_unread, had_ended) {
        let sql = "UPDATE marks SET is_unread = ?2, has_ended = ?3 WHERE thread_id = ?1";
        conn.prepare_cached(sql)?
            .execute(params![thread.id.as_str(), is_unread, has_ended])?;
    }
    Ok((Some(used), is_unread))
}

fn waits_for_person(conn: &Connection, thread: &Thread) -> Result<bool> {
    if thread.status == ThreadStatus::Archived || thread.is_resolved() {
        return Ok(false);
    }
    if let ThreadStatus::WaitingApproval | ThreadStatus::Error = thread.status {
        return Ok(true);
    }
    let sql = "SELECT EXISTS(SELECT 1 FROM requests
                   WHERE thread_id = ?1 AND json_extract(data, '$.status') = 'open')
               OR EXISTS(SELECT 1 FROM queues, json_each(queues.data) AS message
                   WHERE thread_id = ?1 AND json_extract(message.value, '$.is_held'))";
    let mut waits = conn.prepare_cached(sql)?;
    Ok(waits.query_row([thread.id.as_str()], |r| r.get(0))?)
}

fn thread_exists(conn: &Connection, thread: &ThreadId) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM threads WHERE id = ?1")?
        .exists([thread.as_str()])?)
}

fn project_of(conn: &Connection, thread: &ThreadId) -> Result<Option<ProjectId>> {
    let mut row = conn.prepare_cached("SELECT project_id FROM threads WHERE id = ?1")?;
    let id = row.query_row([thread.as_str()], |r| r.get(0)).optional()?;
    Ok(id.map(ProjectId))
}

/// Whether the copy at `path` has been there for longer than [`KEEP_COPY`].
fn is_old(path: &Path) -> bool {
    let changed = std::fs::metadata(path).and_then(|m| m.modified());
    changed.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEEP_COPY))
}

/// `None` for what can't be read. Its text stays out of the log.
fn read<T: DeserializeOwned>(data: ValueRef<'_>) -> Option<T> {
    serde_json::from_slice(data.as_bytes().unwrap_or_default())
        .inspect_err(|err| {
            let (what, line, column) = (err.classify(), err.line(), err.column());
            tracing::warn!(?what, line, column, "a row of the database can't be read");
        })
        .ok()
}

fn json<T: Serialize>(v: &T) -> rusqlite::Result<String> {
    serde_json::to_string(v).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn changes_aside(event: &Event) -> bool {
    matches!(
        event,
        Event::ThreadAside { .. }
            | Event::ThreadBack { .. }
            | Event::ThreadDeleted { .. }
            | Event::ProjectAside { .. }
            | Event::ProjectBack { .. }
            | Event::ProjectRemoved { .. }
    )
}

/// Lightweight serde schema validators for raw SQLite JSON snapshots.
///
/// Validates full JSON syntax, bounded nesting depth (staying well below
/// `serde_json`'s 128-level limit after wrapping in `ServerMsg::Snapshot`), and
/// exact protocol field types without allocating owned `Thread`, `Turn`, `Item`,
/// `RuntimeRequest`, `QueuedMessage`, or `serde_json::Value` trees
/// (`serde_json` still uses its internal scratch buffer for escaped strings).
#[allow(dead_code, reason = "fields exist solely for serde schema validation")]
mod raw_validate {
    use loft_protocol::{
        AddedFolder, ContextUse, DecisionKind, HandoffDelivery, HandoffStrategy, ItemStatus,
        LeftAgent, LimitStop, LowUsage, MessageFrom, NoticeLevel, PermissionMode, PullRequest,
        RequestKind, RequestStatus, ResolvedBy, ThreadParent, ThreadRole, ThreadStatus,
        ThreadWorkspace, ToolKind, TurnStatus,
    };
    use serde::Deserialize;
    use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use std::fmt;
    use std::marker::PhantomData;

    /// Maximum JSON container depth allowed in a single row so wrapping it
    /// inside `ServerMsg::Snapshot { snapshot: Snapshot::Thread { ... } }`
    /// stays safely below `serde_json`'s 128-level recursion limit.
    const MAX_ROW_JSON_DEPTH: usize = 100;

    fn exceeds_json_depth(bytes: &[u8], max_depth: usize) -> bool {
        let (mut depth, mut in_str, mut escaped) = (0usize, false, false);
        for &b in bytes {
            if in_str {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > max_depth {
                        return true;
                    }
                }
                b'}' | b']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        false
    }

    /// Validates a JSON string without heap-allocating a `String`.
    #[derive(Default)]
    struct ValidStr;

    impl<'de> Deserialize<'de> for ValidStr {
        fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct StrVisitor;
            impl Visitor<'_> for StrVisitor {
                type Value = ValidStr;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON string")
                }

                fn visit_str<E: de::Error>(self, _v: &str) -> Result<Self::Value, E> {
                    Ok(ValidStr)
                }
            }
            d.deserialize_str(StrVisitor)
        }
    }

    /// Validates a JSON boolean without storing a `bool` field.
    #[derive(Default)]
    struct ValidBool;

    impl<'de> Deserialize<'de> for ValidBool {
        fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct BoolVisitor;
            impl Visitor<'_> for BoolVisitor {
                type Value = ValidBool;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON boolean")
                }

                fn visit_bool<E: de::Error>(self, _v: bool) -> Result<Self::Value, E> {
                    Ok(ValidBool)
                }
            }
            d.deserialize_bool(BoolVisitor)
        }
    }

    /// Validates every element of a JSON array without allocating a `Vec`.
    struct ValidSeq<T>(PhantomData<fn() -> T>);

    impl<T> Default for ValidSeq<T> {
        fn default() -> Self {
            Self(PhantomData)
        }
    }

    impl<'de, T: Deserialize<'de>> Deserialize<'de> for ValidSeq<T> {
        fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct SeqVisitor<T>(PhantomData<fn() -> T>);
            impl<'de, T: Deserialize<'de>> Visitor<'de> for SeqVisitor<T> {
                type Value = ValidSeq<T>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON array")
                }

                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                    while seq.next_element::<T>()?.is_some() {}
                    Ok(ValidSeq(PhantomData))
                }
            }
            d.deserialize_seq(SeqVisitor(PhantomData))
        }
    }

    /// Validates every key/value pair of a JSON object without allocating a map.
    struct ValidMap<V>(PhantomData<fn() -> V>);

    impl<V> Default for ValidMap<V> {
        fn default() -> Self {
            Self(PhantomData)
        }
    }

    impl<'de, V: Deserialize<'de>> Deserialize<'de> for ValidMap<V> {
        fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct MapVisitor<V>(PhantomData<fn() -> V>);
            impl<'de, V: Deserialize<'de>> Visitor<'de> for MapVisitor<V> {
                type Value = ValidMap<V>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON object")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    while map.next_entry::<ValidStr, V>()?.is_some() {}
                    Ok(ValidMap(PhantomData))
                }
            }
            d.deserialize_map(MapVisitor(PhantomData))
        }
    }

    #[derive(Deserialize)]
    struct ValidSlashCommandInfo {
        name: ValidStr,
        #[serde(default)]
        description: ValidStr,
        #[serde(default)]
        argument_hint: ValidStr,
        #[serde(default)]
        builtin: ValidBool,
        #[serde(default)]
        insert: ValidStr,
    }

    #[derive(Deserialize)]
    struct ValidModeInfo {
        #[serde(default)]
        id: Option<ValidStr>,
        name: ValidStr,
        #[serde(default)]
        description: Option<ValidStr>,
        #[serde(default)]
        level: Option<PermissionMode>,
        #[serde(default)]
        at_least: ValidBool,
    }

    #[derive(Deserialize)]
    struct ValidHarnessSessionState {
        #[serde(default)]
        own_model: ValidBool,
        #[serde(default)]
        effort_inherited: ValidBool,
        #[serde(default)]
        native_session_id: Option<ValidStr>,
        #[serde(default)]
        last_seen_ordinal: u32,
        #[serde(default)]
        model: Option<ValidStr>,
        #[serde(default)]
        effort: Option<ValidStr>,
        #[serde(default)]
        left_mode: ValidBool,
        #[serde(default)]
        own_mode: Option<ValidStr>,
        #[serde(default)]
        modes: ValidSeq<ValidModeInfo>,
        #[serde(default)]
        instructions: Option<ValidStr>,
        #[serde(default)]
        machines: Option<ValidStr>,
        #[serde(default)]
        is_lost: ValidBool,
    }

    #[derive(Deserialize)]
    struct ValidDoing {
        text: ValidStr,
        since_ms: i64,
    }

    #[derive(Deserialize)]
    struct ValidOnMachine {
        id: ValidStr,
        name: ValidStr,
    }

    #[derive(Deserialize, Default)]
    struct ValidGlance {
        #[serde(default)]
        reported: Option<ValidStr>,
        #[serde(default)]
        said: Option<ValidStr>,
        #[serde(default)]
        resolved_by: Option<ResolvedBy>,
        #[serde(default)]
        turn_began_ms: Option<i64>,
        #[serde(default)]
        has_work: ValidBool,
    }

    #[derive(Deserialize)]
    struct ValidThread {
        id: ValidStr,
        project_id: ValidStr,
        title: ValidStr,
        harness: ValidStr,
        cwd: ValidStr,
        #[serde(default)]
        folder: Option<ValidStr>,
        #[serde(default)]
        added: ValidSeq<AddedFolder>,
        model: Option<ValidStr>,
        #[serde(default)]
        own_model: ValidBool,
        #[serde(default)]
        effort_inherited: ValidBool,
        permission_mode: Option<PermissionMode>,
        #[serde(default)]
        mode_id: Option<ValidStr>,
        #[serde(default)]
        mode_open: ValidBool,
        #[serde(default)]
        mode_unsure: ValidBool,
        #[serde(default)]
        effort: Option<ValidStr>,
        native_session_id: Option<ValidStr>,
        status: ThreadStatus,
        created_at_ms: i64,
        updated_at_ms: i64,
        #[serde(default)]
        workspace: ThreadWorkspace,
        #[serde(default)]
        parent: Option<ThreadParent>,
        #[serde(default)]
        slash_commands: ValidSeq<ValidStr>,
        #[serde(default)]
        command_info: ValidSeq<ValidSlashCommandInfo>,
        #[serde(default)]
        started_at_ms: Option<i64>,
        #[serde(default)]
        draft: Option<ValidStr>,
        #[serde(default)]
        waiting_on: ValidSeq<ValidStr>,
        #[serde(default)]
        starts_again: ValidBool,
        #[serde(default)]
        waits_for_person: ValidBool,
        #[serde(default)]
        used_at_ms: Option<i64>,
        #[serde(default)]
        is_unread: ValidBool,
        #[serde(default)]
        limit: Option<LimitStop>,
        #[serde(default)]
        low: Option<LowUsage>,
        #[serde(default)]
        ran_low: ValidBool,
        #[serde(default)]
        left: Option<LeftAgent>,
        #[serde(default)]
        automation_id: Option<ValidStr>,
        #[serde(default)]
        pull_request: Option<PullRequest>,
        #[serde(default)]
        landed: ValidBool,
        #[serde(default)]
        suggestion: Option<ValidStr>,
        #[serde(default)]
        handover: Option<ValidStr>,
        #[serde(default)]
        harness_sessions: ValidMap<ValidHarnessSessionState>,
        #[serde(default)]
        role: Option<ThreadRole>,
        #[serde(default)]
        doing: Option<ValidDoing>,
        #[serde(default)]
        stopped_at_ms: Option<i64>,
        #[serde(default)]
        on_machines: ValidSeq<ValidOnMachine>,
        #[serde(default)]
        glance: ValidGlance,
    }

    #[derive(Deserialize)]
    struct ValidModelTokens {
        name: ValidStr,
        total: u64,
    }

    #[derive(Deserialize)]
    struct ValidTokens {
        total: u64,
        #[serde(default)]
        cache_read: Option<u64>,
        #[serde(default)]
        cache_write: Option<u64>,
        #[serde(default)]
        new_input: Option<u64>,
        #[serde(default)]
        input: Option<u64>,
        #[serde(default)]
        answer: Option<u64>,
        #[serde(default)]
        thinking: Option<u64>,
        #[serde(default)]
        models: ValidSeq<ValidModelTokens>,
    }

    #[derive(Deserialize)]
    struct ValidChatCount {
        #[serde(default)]
        tokens: Option<ValidTokens>,
        #[serde(default)]
        cost_usd: Option<f64>,
        #[serde(default)]
        at_rates: ValidBool,
        #[serde(default)]
        conversation: Option<ValidStr>,
    }

    #[derive(Deserialize)]
    struct ValidUsage {
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        cost_usd: Option<f64>,
        duration_ms: Option<u64>,
        #[serde(default)]
        reply: Option<ValidTokens>,
        #[serde(default)]
        whole: Option<ValidChatCount>,
        #[serde(default)]
        at_rates: ValidBool,
    }

    #[derive(Deserialize)]
    struct ValidDiffFileStat {
        path: ValidStr,
        added: u32,
        removed: u32,
        binary: ValidBool,
    }

    #[derive(Deserialize)]
    struct ValidWriter {
        agent: ValidStr,
        #[serde(default)]
        mode: Option<PermissionMode>,
        #[serde(default)]
        mode_id: Option<ValidStr>,
    }

    #[derive(Deserialize)]
    struct ValidTurn {
        id: ValidStr,
        thread_id: ValidStr,
        ordinal: u32,
        status: TurnStatus,
        started_at_ms: i64,
        ended_at_ms: Option<i64>,
        usage: Option<ValidUsage>,
        error: Option<ValidStr>,
        #[serde(default)]
        checkpoint_before: Option<ValidStr>,
        #[serde(default)]
        checkpoint_after: Option<ValidStr>,
        #[serde(default)]
        native_turn: Option<ValidStr>,
        #[serde(default)]
        changes: Option<ValidSeq<ValidDiffFileStat>>,
        #[serde(default)]
        acted: ValidBool,
        #[serde(default)]
        most: Option<ValidWriter>,
        #[serde(default)]
        context: Option<ContextUse>,
        #[serde(default)]
        model: Option<ValidStr>,
        #[serde(default)]
        harness: Option<ValidStr>,
    }

    #[derive(Deserialize)]
    struct ValidAttachmentRef {
        name: ValidStr,
        mime: ValidStr,
        path: ValidStr,
    }

    #[derive(Deserialize)]
    struct ValidTold {
        #[serde(default)]
        asked: ValidStr,
        #[serde(default)]
        last: ValidStr,
        #[serde(default)]
        got_to: ValidStr,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum BodyKind {
        ContextSummary,
        Handoff,
        UserMessage,
        Card,
        AssistantMessage,
        Reasoning,
        ToolCall,
        Notice,
        Error,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum BodyField {
        Kind,
        Text,
        Attachments,
        From,
        Card,
        Words,
        Tool,
        ToolKind,
        Title,
        Input,
        Output,
        IsError,
        Images,
        Level,
        FromHarness,
        FromModel,
        ToHarness,
        ToModel,
        Strategy,
        SelectedItems,
        OmittedItems,
        Delivery,
        Told,
        RanLow,
        CarriesOn,
        AfterLimit,
        #[serde(other)]
        Unknown,
    }

    /// Validates `ItemBody` in a single pass without `serde` content buffering,
    /// rejecting duplicate recognized fields to match derived `ItemBody`.
    /// Canonical rows emitted by `Store` always serialize `"kind"` first; rows
    /// with reordered keys fall back cleanly to the structured snapshot path.
    struct ValidItemBody;

    fn mark_once<E: de::Error>(seen: &mut u16, bit: u8, name: &'static str) -> Result<(), E> {
        let mask = 1u16 << bit;
        if *seen & mask != 0 {
            return Err(de::Error::duplicate_field(name));
        }
        *seen |= mask;
        Ok(())
    }

    impl<'de> Deserialize<'de> for ValidItemBody {
        fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct BodyVisitor;
            impl<'de> Visitor<'de> for BodyVisitor {
                type Value = ValidItemBody;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a canonical ItemBody JSON object with \"kind\" first")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let Some(BodyField::Kind) = map.next_key::<BodyField>()? else {
                        return Err(de::Error::custom("kind must be first"));
                    };
                    let kind = map.next_value::<BodyKind>()?;
                    let mut seen = 0u16;
                    match kind {
                        BodyKind::AssistantMessage
                        | BodyKind::Reasoning
                        | BodyKind::Error
                        | BodyKind::ContextSummary => {
                            while let Some(field) = map.next_key::<BodyField>()? {
                                match field {
                                    BodyField::Kind => {
                                        return Err(de::Error::duplicate_field("kind"));
                                    }
                                    BodyField::Text => {
                                        mark_once(&mut seen, 0, "text")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    _ => {
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                }
                            }
                            if seen != 0b1 {
                                return Err(de::Error::missing_field("text"));
                            }
                        }
                        BodyKind::Notice => {
                            while let Some(field) = map.next_key::<BodyField>()? {
                                match field {
                                    BodyField::Kind => {
                                        return Err(de::Error::duplicate_field("kind"));
                                    }
                                    BodyField::Level => {
                                        mark_once(&mut seen, 0, "level")?;
                                        let _ = map.next_value::<NoticeLevel>()?;
                                    }
                                    BodyField::Text => {
                                        mark_once(&mut seen, 1, "text")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    _ => {
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                }
                            }
                            if seen != 0b11 {
                                return Err(de::Error::custom("missing notice field"));
                            }
                        }
                        BodyKind::UserMessage => {
                            while let Some(field) = map.next_key::<BodyField>()? {
                                match field {
                                    BodyField::Kind => {
                                        return Err(de::Error::duplicate_field("kind"));
                                    }
                                    BodyField::Text => {
                                        mark_once(&mut seen, 0, "text")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    BodyField::Attachments => {
                                        mark_once(&mut seen, 1, "attachments")?;
                                        let _ = map.next_value::<ValidSeq<ValidAttachmentRef>>()?;
                                    }
                                    BodyField::From => {
                                        mark_once(&mut seen, 2, "from")?;
                                        let _ = map.next_value::<Option<MessageFrom>>()?;
                                    }
                                    _ => {
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                }
                            }
                            if seen & 0b1 != 0b1 {
                                return Err(de::Error::missing_field("text"));
                            }
                        }
                        BodyKind::Card => {
                            while let Some(field) = map.next_key::<BodyField>()? {
                                match field {
                                    BodyField::Kind => {
                                        return Err(de::Error::duplicate_field("kind"));
                                    }
                                    BodyField::Card => {
                                        mark_once(&mut seen, 0, "card")?;
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                    BodyField::Words => {
                                        mark_once(&mut seen, 1, "words")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    _ => {
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                }
                            }
                            if seen != 0b11 {
                                return Err(de::Error::custom("missing card field"));
                            }
                        }
                        BodyKind::ToolCall => {
                            while let Some(field) = map.next_key::<BodyField>()? {
                                match field {
                                    BodyField::Kind => {
                                        return Err(de::Error::duplicate_field("kind"));
                                    }
                                    BodyField::Tool => {
                                        mark_once(&mut seen, 0, "tool")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    BodyField::ToolKind => {
                                        mark_once(&mut seen, 1, "tool_kind")?;
                                        let _ = map.next_value::<ToolKind>()?;
                                    }
                                    BodyField::Title => {
                                        mark_once(&mut seen, 2, "title")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    BodyField::Input => {
                                        mark_once(&mut seen, 3, "input")?;
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                    BodyField::IsError => {
                                        mark_once(&mut seen, 4, "is_error")?;
                                        let _ = map.next_value::<ValidBool>()?;
                                    }
                                    BodyField::Output => {
                                        mark_once(&mut seen, 5, "output")?;
                                        let _ = map.next_value::<Option<ValidStr>>()?;
                                    }
                                    BodyField::Images => {
                                        mark_once(&mut seen, 6, "images")?;
                                        let _ = map.next_value::<ValidSeq<ValidAttachmentRef>>()?;
                                    }
                                    _ => {
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                }
                            }
                            if seen & 0b1_1111 != 0b1_1111 {
                                return Err(de::Error::custom("missing tool_call field"));
                            }
                        }
                        BodyKind::Handoff => {
                            while let Some(field) = map.next_key::<BodyField>()? {
                                match field {
                                    BodyField::Kind => {
                                        return Err(de::Error::duplicate_field("kind"));
                                    }
                                    BodyField::FromHarness => {
                                        mark_once(&mut seen, 0, "from_harness")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    BodyField::ToHarness => {
                                        mark_once(&mut seen, 1, "to_harness")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    BodyField::Strategy => {
                                        mark_once(&mut seen, 2, "strategy")?;
                                        let _ = map.next_value::<HandoffStrategy>()?;
                                    }
                                    BodyField::Text => {
                                        mark_once(&mut seen, 3, "text")?;
                                        let _ = map.next_value::<ValidStr>()?;
                                    }
                                    BodyField::FromModel => {
                                        mark_once(&mut seen, 4, "from_model")?;
                                        let _ = map.next_value::<Option<ValidStr>>()?;
                                    }
                                    BodyField::ToModel => {
                                        mark_once(&mut seen, 5, "to_model")?;
                                        let _ = map.next_value::<Option<ValidStr>>()?;
                                    }
                                    BodyField::SelectedItems => {
                                        mark_once(&mut seen, 6, "selected_items")?;
                                        let _ = map.next_value::<u32>()?;
                                    }
                                    BodyField::OmittedItems => {
                                        mark_once(&mut seen, 7, "omitted_items")?;
                                        let _ = map.next_value::<u32>()?;
                                    }
                                    BodyField::Delivery => {
                                        mark_once(&mut seen, 8, "delivery")?;
                                        let _ = map.next_value::<Option<HandoffDelivery>>()?;
                                    }
                                    BodyField::Told => {
                                        mark_once(&mut seen, 9, "told")?;
                                        let _ = map.next_value::<Option<ValidTold>>()?;
                                    }
                                    BodyField::RanLow => {
                                        mark_once(&mut seen, 10, "ran_low")?;
                                        let _ = map.next_value::<ValidBool>()?;
                                    }
                                    BodyField::CarriesOn => {
                                        mark_once(&mut seen, 11, "carries_on")?;
                                        let _ = map.next_value::<ValidBool>()?;
                                    }
                                    BodyField::AfterLimit => {
                                        mark_once(&mut seen, 12, "after_limit")?;
                                        let _ = map.next_value::<ValidBool>()?;
                                    }
                                    _ => {
                                        let _ = map.next_value::<IgnoredAny>()?;
                                    }
                                }
                            }
                            if seen & 0b1111 != 0b1111 {
                                return Err(de::Error::custom("missing handoff field"));
                            }
                        }
                    }
                    Ok(ValidItemBody)
                }
            }
            d.deserialize_map(BodyVisitor)
        }
    }

    #[derive(Deserialize)]
    struct ValidItem {
        id: ValidStr,
        thread_id: ValidStr,
        turn_id: Option<ValidStr>,
        ordinal: u64,
        status: ItemStatus,
        body: ValidItemBody,
        updated_at_ms: i64,
        #[serde(default)]
        parent_id: Option<ValidStr>,
        #[serde(default)]
        started_at_ms: Option<i64>,
    }

    #[derive(Deserialize)]
    struct ValidQuestionAnswer {
        id: ValidStr,
        answers: ValidSeq<ValidStr>,
    }

    #[derive(Deserialize)]
    struct ValidRequestReply {
        #[serde(default)]
        answers: ValidSeq<ValidQuestionAnswer>,
        #[serde(default)]
        message: Option<ValidStr>,
    }

    #[derive(Deserialize)]
    struct ValidRuntimeRequest {
        id: ValidStr,
        thread_id: ValidStr,
        turn_id: Option<ValidStr>,
        item_id: Option<ValidStr>,
        kind: RequestKind,
        title: ValidStr,
        detail: IgnoredAny,
        options: ValidSeq<DecisionKind>,
        status: RequestStatus,
        decision: Option<DecisionKind>,
        opened_at_ms: i64,
        #[serde(default)]
        reply: Option<ValidRequestReply>,
    }

    #[derive(Deserialize)]
    struct ValidQueuedMessage {
        id: u64,
        text: ValidStr,
        #[serde(default)]
        attachments: ValidSeq<ValidAttachmentRef>,
        queued_at_ms: i64,
        #[serde(default)]
        from: Option<MessageFrom>,
        #[serde(default)]
        most: Option<ValidWriter>,
        #[serde(default)]
        is_held: ValidBool,
    }

    struct QueueCount(usize);

    impl<'de> Deserialize<'de> for QueueCount {
        fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct CountVisitor;
            impl<'de> Visitor<'de> for CountVisitor {
                type Value = QueueCount;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a JSON array of QueuedMessage")
                }

                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                    let mut count = 0usize;
                    while seq.next_element::<ValidQueuedMessage>()?.is_some() {
                        count += 1;
                    }
                    Ok(QueueCount(count))
                }
            }
            d.deserialize_seq(CountVisitor)
        }
    }

    pub(super) fn is_valid_thread(bytes: &[u8]) -> bool {
        !exceeds_json_depth(bytes, MAX_ROW_JSON_DEPTH)
            && serde_json::from_slice::<ValidThread>(bytes).is_ok()
    }

    pub(super) fn is_valid_turn(bytes: &[u8]) -> bool {
        !exceeds_json_depth(bytes, MAX_ROW_JSON_DEPTH)
            && serde_json::from_slice::<ValidTurn>(bytes).is_ok()
    }

    pub(super) fn is_valid_item(bytes: &[u8]) -> bool {
        !exceeds_json_depth(bytes, MAX_ROW_JSON_DEPTH)
            && serde_json::from_slice::<ValidItem>(bytes).is_ok()
    }

    pub(super) fn is_valid_request(bytes: &[u8]) -> bool {
        !exceeds_json_depth(bytes, MAX_ROW_JSON_DEPTH)
            && serde_json::from_slice::<ValidRuntimeRequest>(bytes).is_ok()
    }

    /// Returns `Some(true)` for a non-empty valid queue, `Some(false)` for an
    /// empty valid queue, or `None` if malformed / wrong schema / too deep.
    pub(super) fn validate_queue(bytes: &[u8]) -> Option<bool> {
        if exceeds_json_depth(bytes, MAX_ROW_JSON_DEPTH) {
            return None;
        }
        serde_json::from_slice::<QueueCount>(bytes)
            .ok()
            .map(|QueueCount(n)| n > 0)
    }
}

enum RawAppend {
    Ok,
    Fallback,
    TooBig,
}

fn raw_json_bytes(data: ValueRef<'_>) -> Option<&[u8]> {
    match data {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(bytes.trim_ascii()),
        _ => None,
    }
}

/// Extend `buf` with `bytes`, reserving geometrically up to `max_wire_bytes`
/// without ever over-reserving past `max_wire_bytes`.
fn try_extend(buf: &mut Vec<u8>, bytes: &[u8], max_wire_bytes: usize) -> bool {
    let Some(new_len) = buf.len().checked_add(bytes.len()) else {
        return false;
    };
    if new_len > max_wire_bytes {
        return false;
    }
    if new_len > buf.capacity() {
        let target = buf
            .capacity()
            .saturating_mul(2)
            .max(new_len)
            .min(max_wire_bytes);
        buf.reserve_exact(target - buf.len());
    }
    buf.extend_from_slice(bytes);
    true
}

fn append_raw_json_rows(
    conn: &Connection,
    sql: &str,
    thread_id: &str,
    limit: Option<usize>,
    max_wire_bytes: usize,
    validate: fn(&[u8]) -> bool,
    buf: &mut Vec<u8>,
) -> Result<RawAppend> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([thread_id])?;
    let mut count = 0usize;
    while let Some(row) = rows.next()? {
        count += 1;
        if limit.is_some_and(|max| count > max) {
            return Ok(RawAppend::Fallback);
        }
        let Some(bytes) = raw_json_bytes(row.get_ref(0)?) else {
            return Ok(RawAppend::Fallback);
        };
        let extra = bytes.len().saturating_add(usize::from(count > 1));
        if buf.len().saturating_add(extra) > max_wire_bytes {
            return Ok(RawAppend::TooBig);
        }
        if !validate(bytes) {
            return Ok(RawAppend::Fallback);
        }
        if count > 1 && !try_extend(buf, b",", max_wire_bytes) {
            return Ok(RawAppend::TooBig);
        }
        if !try_extend(buf, bytes, max_wire_bytes) {
            return Ok(RawAppend::TooBig);
        }
    }
    Ok(RawAppend::Ok)
}

/// Apply one event to the projection tables.
fn apply(conn: &Connection, event: &Event) -> Result<()> {
    match event {
        Event::ProjectAdded { project } => {
            conn.prepare_cached(
                "INSERT INTO projects(id, root_path, created_at_ms, data) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![
                project.id.as_str(),
                project.root_path,
                project.created_at_ms,
                json(project)?
            ])?;
        }
        Event::ProjectUpdated { project } => {
            conn.prepare_cached("UPDATE projects SET data = ?2, root_path = ?3 WHERE id = ?1")?
                .execute(params![
                    project.id.as_str(),
                    json(project)?,
                    project.root_path
                ])?;
        }
        Event::ProjectRemoved { project_id } => {
            conn.prepare_cached("DELETE FROM projects WHERE id = ?1")?
                .execute(params![project_id.as_str()])?;
            conn.prepare_cached("DELETE FROM project_work WHERE project_id = ?1")?
                .execute(params![project_id.as_str()])?;
        }
        Event::ThreadCreated { thread } | Event::ThreadUpdated { thread } => {
            conn.prepare_cached(
                "INSERT INTO threads(id, project_id, updated_at_ms, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET updated_at_ms = excluded.updated_at_ms, data = excluded.data",
            )?
            .execute(params![
                thread.id.as_str(),
                thread.project_id.as_str(),
                thread.updated_at_ms,
                json(thread)?
            ])?;
        }
        Event::TurnStarted { turn } | Event::TurnUpdated { turn } => {
            conn.prepare_cached(
                "INSERT INTO turns(id, thread_id, ordinal, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            )?
            .execute(params![
                turn.id.as_str(),
                turn.thread_id.as_str(),
                turn.ordinal,
                json(turn)?
            ])?;
        }
        Event::ItemUpserted { item } => upsert_item(conn, item)?,
        Event::ThreadDeleted { thread_id } => {
            let id = thread_id.as_str();
            for sql in [
                "DELETE FROM items WHERE thread_id = ?1",
                "DELETE FROM turns WHERE thread_id = ?1",
                "DELETE FROM requests WHERE thread_id = ?1",
                "DELETE FROM view_state WHERE thread_id = ?1",
                "DELETE FROM queues WHERE thread_id = ?1",
                "DELETE FROM setups WHERE thread_id = ?1",
                "DELETE FROM marks WHERE thread_id = ?1",
                "DELETE FROM shells_left WHERE thread_id = ?1",
                "DELETE FROM threads WHERE id = ?1",
            ] {
                conn.prepare_cached(sql)?.execute(params![id])?;
            }
        }
        Event::RequestOpened { request } | Event::RequestUpdated { request } => {
            conn.prepare_cached(
                "INSERT INTO requests(id, thread_id, data) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            )?
            .execute(params![
                request.id.as_str(),
                request.thread_id.as_str(),
                json(request)?
            ])?;
        }
        Event::QueueUpdated { thread_id, queue } => {
            if queue.is_empty() {
                conn.prepare_cached("DELETE FROM queues WHERE thread_id = ?1")?
                    .execute(params![thread_id.as_str()])?;
            } else {
                conn.prepare_cached(
                    "INSERT INTO queues(thread_id, data) VALUES (?1, ?2)
                     ON CONFLICT(thread_id) DO UPDATE SET data = excluded.data",
                )?
                .execute(params![thread_id.as_str(), json(queue)?])?;
            }
        }
        Event::AutomationUpdated { automation } => {
            conn.prepare_cached(
                "INSERT INTO automations(id, created_at_ms, data) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            )?
            .execute(params![
                automation.id.as_str(),
                automation.created_at_ms,
                json(automation)?
            ])?;
        }
        Event::AutomationDeleted { automation_id } => {
            conn.prepare_cached("DELETE FROM automations WHERE id = ?1")?
                .execute(params![automation_id.as_str()])?;
        }
        // Only in memory ([`Aside`]).
        Event::ThreadAside { .. }
        | Event::ThreadBack { .. }
        | Event::ProjectAside { .. }
        | Event::ProjectBack { .. } => {}
        // They are files (`aere-notes`), or words: windows are told, nothing
        // else.
        Event::NotesChanged { .. }
        | Event::MarketplacesChanged
        | Event::AgentHasChanged { .. }
        | Event::AllowedChanged { .. }
        | Event::ModelsChanged { .. }
        | Event::ProjectContextChanged { .. }
        | Event::ArtifactsChanged { .. }
        | Event::DeleteSettled { .. }
        | Event::NoticeShown { .. }
        | Event::NoticeGone { .. } => {}
    }
    Ok(())
}

fn upsert_item(conn: &Connection, item: &Item) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO items(id, thread_id, ordinal, data) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET data = excluded.data",
    )?
    .execute(params![
        item.id.as_str(),
        item.thread_id.as_str(),
        item.ordinal as i64,
        json(item)?
    ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::*;

    fn project() -> Project {
        Project {
            id: ProjectId::new(),
            name: "p".into(),
            root_path: "/tmp/p".into(),
            created_at_ms: 1,
            folders: Vec::new(),
            stamp: Default::default(),
            is_archived: false,
            defaults: Default::default(),
            icon: None,
            is_muted: false,
        }
    }

    #[test]
    fn steps_are_told_without_what_came_out_of_them() {
        let mut store = Store::open_in_memory().unwrap();
        let project = project();
        let thread = thread(&project);
        let id = ItemId::new();
        let item = |ordinal: u64, id: &ItemId, parent: Option<&ItemId>, body: ItemBody| {
            let item = serde_json::json!({
                "id": id, "thread_id": thread.id, "turn_id": null, "ordinal": ordinal,
                "status": "completed", "updated_at_ms": 1, "parent_id": parent, "body": body,
            });
            let item = serde_json::from_value(item).unwrap();
            Event::ItemUpserted { item }
        };
        let step = |input: serde_json::Value, output: Option<&str>| ItemBody::ToolCall {
            tool: "Bash".into(),
            tool_kind: ToolKind::Command,
            title: "ls".into(),
            input,
            output: output.map(str::to_owned),
            is_error: false,
            images: Vec::new(),
        };
        let said = ItemBody::AssistantMessage { text: "Hi".into() };
        let events = vec![
            Event::ProjectAdded {
                project: project.clone(),
            },
            Event::ThreadCreated {
                thread: thread.clone(),
            },
            item(1, &ItemId::new(), None, said.clone()),
            item(
                2,
                &id,
                None,
                step(serde_json::json!({ "a": 1 }), Some("much")),
            ),
            item(3, &ItemId::new(), Some(&id), said.clone()),
        ];
        store.commit(events).unwrap();
        let told = store.told_items(&thread.id).unwrap();
        let told: Vec<_> = told.into_iter().map(|item| item.body).collect();
        assert_eq!(told, [said, step(serde_json::Value::Null, None)]);
    }

    #[test]
    fn the_persons_words_are_theirs_alone_and_whole() {
        let mut store = Store::open_in_memory().unwrap();
        let (p, mut other) = (project(), project());
        other.root_path = "/tmp/other".into();
        let (one, two, elsewhere) = (thread(&p), thread(&p), thread(&other));
        let mut events: Vec<Event> = [&p, &other]
            .map(|project| Event::ProjectAdded {
                project: project.clone(),
            })
            .into();
        for thread in [&one, &two, &elsewhere] {
            events.push(Event::ThreadCreated {
                thread: thread.clone(),
            });
        }
        let mut say = |thread: &Thread, text: &str, change: &dyn Fn(&mut serde_json::Value)| {
            let ordinal = events.len();
            let mut item = serde_json::json!({
                "id": ItemId::new(), "thread_id": thread.id, "turn_id": null, "ordinal": ordinal,
                "status": "completed", "updated_at_ms": 1,
                "body": { "kind": "user_message", "text": text },
            });
            change(&mut item);
            let item = serde_json::from_value(item).unwrap();
            events.push(Event::ItemUpserted { item });
        };
        say(&one, "one", &|_| {});
        say(&two, "two", &|_| {});
        say(&elsewhere, "another project's", &|_| {});
        say(&one, "a longer one", &|_| {});
        say(&one, "agent's", &|item| {
            item["body"]["from"] = serde_json::to_value(MessageFrom::Coordinator).unwrap();
        });
        say(&one, "passed on", &|item| {
            let from = MessageFrom::Forwarded {
                note: None,
                also_in: Vec::new(),
            };
            item["body"]["from"] = serde_json::to_value(from).unwrap();
        });
        say(&one, "inside", &|item| {
            item["parent_id"] = serde_json::json!(ItemId::new());
        });
        say(&one, "a file", &|item| {
            let file =
                serde_json::json!({ "id": "x", "name": "x", "mime": "image/png", "path": "/x" });
            item["body"]["attachments"] = serde_json::json!([file]);
        });
        say(&one, "answer", &|item| {
            item["body"]["kind"] = "assistant_message".into();
        });
        store.commit(events).unwrap();
        assert_eq!(store.persons_words(&p.id, 9).unwrap(), ["one", "two"]);
        assert_eq!(store.persons_words(&p.id, 12).unwrap().len(), 3);
        assert_eq!(store.persons_words(&p.id, 11).unwrap().len(), 2);
        // Without a look at everything else that was ever said there.
        let plan = store
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {PERSONS_WORDS}"));
        let mut plan = plan.unwrap();
        let steps = plan.query_map((p.id.as_str(), 9), |row| row.get::<_, String>(3));
        let steps: Vec<_> = steps.unwrap().map(Result::unwrap).collect();
        assert!(
            steps
                .iter()
                .any(|step| step.contains("items_user_messages")),
            "{steps:?}"
        );
    }

    /// Those of its latest turn, whatever stands between them, and without a
    /// look at what was said before.
    #[test]
    fn the_last_turns_messages() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        let mut events = vec![
            Event::ProjectAdded { project: p },
            Event::ThreadCreated { thread: t.clone() },
        ];
        let (first, last) = (TurnId::new(), TurnId::new());
        let mut say = |turn: Option<&TurnId>, kind: &str, text: &str, parent: Option<ItemId>| {
            let item = serde_json::json!({
                "id": ItemId::new(), "thread_id": t.id, "turn_id": turn, "ordinal": events.len(),
                "status": "completed", "updated_at_ms": 1, "parent_id": parent,
                "body": { "kind": kind, "text": text },
            });
            let item = serde_json::from_value(item).unwrap();
            events.push(Event::ItemUpserted { item });
        };
        say(Some(&first), "user_message", "one", None);
        say(Some(&last), "user_message", "two", None);
        say(None, "assistant_message", "between", None);
        say(
            Some(&last),
            "user_message",
            "a helper's",
            Some(ItemId::new()),
        );
        say(Some(&last), "user_message", "three", None);
        // A helper of the turn before still says something.
        say(
            Some(&first),
            "assistant_message",
            "late",
            Some(ItemId::new()),
        );
        store.commit(events).unwrap();
        let said = |turn: &TurnId| {
            let items = store.messages_of_last_turn(&t.id, turn).unwrap();
            let texts = items.into_iter().map(|item| match item.body {
                ItemBody::UserMessage { text, .. } => text,
                other => panic!("{other:?}"),
            });
            texts.collect::<Vec<_>>()
        };
        assert_eq!(said(&last), ["two", "three"]);
        assert_eq!(said(&TurnId::new()), [""; 0]);
        let plan = format!("EXPLAIN QUERY PLAN {MESSAGES_FROM_THE_END}");
        let mut plan = store.conn.prepare(&plan).unwrap();
        let steps = plan.query_map([t.id.as_str()], |row| row.get::<_, String>(3));
        let steps: Vec<_> = steps.unwrap().map(Result::unwrap).collect();
        assert!(
            steps
                .iter()
                .all(|step| !step.contains("SORT") && !step.contains("B-TREE")),
            "{steps:?}"
        );
    }

    #[test]
    fn windows_folders_lose_their_prefix() {
        let mut store = Store::open_in_memory().unwrap();
        let mut p = project();
        p.root_path = r"\\?\C:\dev\app".into();
        let mut t = thread(&p);
        t.workspace = ThreadWorkspace::Worktree {
            path: r"\\?\C:\trees\one".into(),
            branch: "b".into(),
            base: "main".into(),
        };
        let mut share = project();
        share.root_path = r"\\?\UNC\server\app".into();
        store
            .commit(vec![
                Event::ProjectAdded { project: p.clone() },
                Event::ProjectAdded {
                    project: share.clone(),
                },
                Event::ThreadCreated { thread: t.clone() },
            ])
            .unwrap();
        // As if the last steps had not been made.
        store
            .conn
            .execute_batch(&format!(
                "DROP TABLE last_event; {EVENTS} PRAGMA user_version = 5;"
            ))
            .unwrap();
        store.migrate().unwrap();

        p.root_path = r"C:\dev\app".into();
        t.cwd = p.root_path.clone();
        t.workspace = ThreadWorkspace::Worktree {
            path: r"C:\trees\one".into(),
            branch: "b".into(),
            base: "main".into(),
        };
        assert_eq!(store.project_by_path(&p.root_path).unwrap(), Some(p));
        assert_eq!(store.project(&share.id).unwrap(), Some(share));
        assert_eq!(store.threads().unwrap(), [t]);
    }

    fn thread(project: &Project) -> Thread {
        Thread {
            id: ThreadId::new(),
            project_id: project.id.clone(),
            title: "t".into(),
            harness: HarnessId::claude(),
            cwd: project.root_path.clone(),
            folder: None,
            model: None,
            permission_mode: None,
            mode_id: None,
            mode_open: false,
            mode_unsure: false,
            effort: None,
            native_session_id: None,
            status: ThreadStatus::Idle,
            created_at_ms: 1,
            updated_at_ms: 1,
            workspace: Default::default(),
            parent: None,
            slash_commands: Vec::new(),
            command_info: Vec::new(),
            started_at_ms: None,
            draft: None,
            waiting_on: Vec::new(),
            stopped_at_ms: None,
            on_machines: Vec::new(),
            limit: None,
            low: None,
            ran_low: false,
            left: None,
            starts_again: false,
            waits_for_person: false,
            used_at_ms: None,
            is_unread: false,
            automation_id: None,
            pull_request: None,
            landed: false,
            glance: Default::default(),
            suggestion: None,
            handover: None,
            harness_sessions: Default::default(),
            role: None,
            added: Vec::new(),
            doing: None,
            own_model: false,
            effort_inherited: false,
        }
    }

    #[test]
    fn a_projects_inbox_is_written_with_the_events_or_not_at_all() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let write = |saved: Option<&[u8]>, done| InboxWrite {
            project: p.id.clone(),
            saved: saved.map(<[u8]>::to_vec),
            done,
        };
        assert_eq!(store.inbox(&p.id).unwrap(), (None, 0));
        assert_eq!(store.new_thread_number(&p.id).unwrap(), 1);
        let added = vec![Event::ProjectAdded { project: p.clone() }];
        store
            .commit_with(added.clone(), &[write(Some(b"one"), None)])
            .unwrap();
        store.commit_with(vec![], &[write(None, Some(4))]).unwrap();
        assert_eq!(store.inbox(&p.id).unwrap(), (Some(b"one".to_vec()), 4));
        // What was done stays done.
        store.commit_with(vec![], &[write(None, Some(3))]).unwrap();
        assert_eq!(store.inbox(&p.id).unwrap(), (Some(b"one".to_vec()), 4));
        // The project is there already: nothing of this is written.
        store
            .commit_with(added, &[write(Some(b"two"), Some(5))])
            .unwrap_err();
        assert_eq!(store.inbox(&p.id).unwrap(), (Some(b"one".to_vec()), 4));
        assert_eq!(store.new_thread_number(&p.id).unwrap(), 2);
        // Put aside, it is kept, and so is what was done.
        store.put_inbox_aside(&p.id).unwrap();
        assert_eq!(store.inbox(&p.id).unwrap(), (None, 4));
        let aside = "SELECT unreadable FROM project_work";
        let aside: Vec<u8> = store.conn.query_row(aside, [], |r| r.get(0)).unwrap();
        assert_eq!(aside, b"one");
        let gone = Event::ProjectRemoved {
            project_id: p.id.clone(),
        };
        store.commit(vec![gone]).unwrap();
        assert_eq!(store.inbox(&p.id).unwrap(), (None, 0));
    }

    #[test]
    fn commit_applies_projections_and_assigns_seq() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let mut t = thread(&p);
        let env = store
            .commit(vec![
                Event::ProjectAdded { project: p.clone() },
                Event::ThreadCreated { thread: t.clone() },
            ])
            .unwrap();
        assert_eq!(env.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
        t.status = ThreadStatus::Running;
        store
            .commit(vec![Event::ThreadUpdated { thread: t.clone() }])
            .unwrap();

        assert_eq!(store.projects().unwrap(), vec![p.clone()]);
        assert_eq!(
            store.thread(&t.id).unwrap().unwrap().status,
            ThreadStatus::Running
        );
        assert_eq!(store.project_by_path("/tmp/p").unwrap().unwrap().id, p.id);
        assert_eq!(store.max_seq().unwrap(), 3);
    }

    #[test]
    fn running_turn_queries() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        let turn = Turn {
            id: TurnId::new(),
            thread_id: t.id.clone(),
            ordinal: store.next_turn_ordinal(&t.id).unwrap(),
            status: TurnStatus::Running,
            started_at_ms: 1,
            ended_at_ms: None,
            usage: None,
            error: None,
            checkpoint_before: None,
            checkpoint_after: None,
            native_turn: None,
            acted: false,
            most: None,
            changes: None,
            context: None,
            model: None,
            harness: None,
        };
        store
            .commit(vec![
                Event::ProjectAdded { project: p },
                Event::ThreadCreated { thread: t.clone() },
                Event::TurnStarted { turn: turn.clone() },
            ])
            .unwrap();
        assert_eq!(turn.ordinal, 1);
        assert_eq!(store.running_turns().unwrap().len(), 1);
        assert_eq!(store.next_turn_ordinal(&t.id).unwrap(), 2);
    }

    #[test]
    fn reopening_keeps_data_and_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let mut store = Store::open(&path).unwrap();
            store
                .commit(vec![Event::ProjectAdded { project: project() }])
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.projects().unwrap().len(), 1);
        assert_eq!(store.max_seq().unwrap(), 1);
    }

    /// The table of events, as it was before step 7.
    const EVENTS: &str =
        "CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, payload TEXT);
        INSERT INTO events(payload) VALUES ('a'), ('b');";

    fn item(thread: &Thread, ordinal: u64, text: &str) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: thread.id.clone(),
            turn_id: None,
            parent_id: None,
            ordinal,
            status: ItemStatus::Completed,
            body: ItemBody::AssistantMessage { text: text.into() },
            started_at_ms: None,
            updated_at_ms: 1,
        }
    }

    /// Whether any file in `folder` holds `text`.
    fn on_disk(folder: &Path, text: &str) -> bool {
        std::fs::read_dir(folder).unwrap().any(|file| {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        })
    }

    #[test]
    fn a_deleted_thread_is_gone_from_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("db.sqlite")).unwrap();
        let p = project();
        let project_id = p.id.clone();
        let mut t = thread(&p);
        t.draft = Some("a draft about zebras".into());
        // A short one, and one that takes pages of its own; each as it was
        // while it was being written, too.
        let mut events = vec![
            Event::ProjectAdded { project: p },
            Event::ThreadCreated { thread: t.clone() },
        ];
        for (ordinal, length) in [(0, 1), (1, 2_000)] {
            let mut said = item(&t, ordinal, &"a zebra ".repeat(length));
            events.push(Event::ItemUpserted { item: said.clone() });
            said.body = ItemBody::AssistantMessage {
                text: "a zebra and more ".repeat(length),
            };
            events.push(Event::ItemUpserted { item: said });
        }
        store.commit(events).unwrap();
        t.draft = None;
        store
            .commit(vec![Event::ThreadUpdated { thread: t.clone() }])
            .unwrap();
        assert!(on_disk(dir.path(), "zebra"));

        // The copy from before an upgrade goes with it.
        store.copy_to(store.copy.as_ref().unwrap()).unwrap();
        store
            .commit(vec![Event::ThreadDeleted { thread_id: t.id }])
            .unwrap();
        assert!(!on_disk(dir.path(), "zebra"));
        assert!(on_disk(dir.path(), "/tmp/p"));
        store
            .commit(vec![Event::ProjectRemoved { project_id }])
            .unwrap();
        assert!(!on_disk(dir.path(), "/tmp/p"));
    }

    /// Whatever a thread is written with, it says what the store knows.
    #[test]
    fn a_thread_says_whether_it_waits_for_the_person() {
        use loft_protocol::{RequestId, RequestKind, RequestStatus, StartedBy, ThreadRole};
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let mut t = thread(&p);
        let created = Event::ThreadCreated { thread: t.clone() };
        store
            .commit(vec![Event::ProjectAdded { project: p }, created])
            .unwrap();
        let says = |store: &Store| store.thread(&t.id).unwrap().unwrap().waits_for_person;
        let request = |status| RuntimeRequest {
            id: RequestId("asked".into()),
            thread_id: t.id.clone(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::Question,
            title: "Oak?".into(),
            detail: serde_json::Value::Null,
            options: vec![],
            status,
            decision: None,
            opened_at_ms: 1,
            reply: None,
        };
        let queue = |is_held| Event::QueueUpdated {
            thread_id: t.id.clone(),
            queue: vec![QueuedMessage {
                id: 1,
                text: r#""is_held":true"#.into(),
                attachments: vec![],
                queued_at_ms: 1,
                from: None,
                most: None,
                is_held,
            }],
        };
        let opened = Event::RequestOpened {
            request: request(RequestStatus::Open),
        };
        let closed = Event::RequestUpdated {
            request: request(RequestStatus::Resolved),
        };
        // Each with an event more for whoever listens, and only for a change.
        for (event, waits, events) in [
            (queue(false), false, 1),
            (opened.clone(), true, 2),
            (queue(true), true, 1),
            (closed.clone(), true, 1),
            (queue(false), false, 2),
            (opened, true, 2),
        ] {
            let made = store.commit(vec![event]).unwrap();
            assert_eq!(made.len(), events);
            if let Some(Event::ThreadUpdated { thread }) = made.get(1).map(|made| &made.event) {
                assert_eq!(thread.waits_for_person, waits);
            }
            assert_eq!(says(&store), waits);
        }
        // Not what whoever writes the thread believes.
        for (status, is_resolved, waits) in [
            (ThreadStatus::Running, false, true),
            (ThreadStatus::Idle, true, false),
            (ThreadStatus::Archived, false, false),
        ] {
            t.status = status;
            t.role = Some(ThreadRole::Thread {
                number: 1,
                started_by: StartedBy::Person,
                resolved: is_resolved,
            });
            let made = store.commit(vec![Event::ThreadUpdated { thread: t.clone() }]);
            let made = made.unwrap();
            assert_eq!(made.len(), 1);
            let Event::ThreadUpdated { thread } = &made[0].event else {
                panic!("another event");
            };
            let stored = store.thread(&t.id).unwrap().unwrap();
            assert_eq!((stored.waits_for_person, &stored), (waits, thread));
        }
        store.commit(vec![closed]).unwrap();
        for (status, waits) in [
            (ThreadStatus::Error, true),
            (ThreadStatus::Idle, false),
            (ThreadStatus::WaitingApproval, true),
            (ThreadStatus::Running, false),
        ] {
            (t.status, t.role) = (status, None);
            store
                .commit(vec![Event::ThreadUpdated { thread: t.clone() }])
                .unwrap();
            assert_eq!(
                store.thread(&t.id).unwrap().unwrap().waits_for_person,
                waits
            );
        }
    }

    fn turn(thread: &Thread, ordinal: u32) -> Turn {
        serde_json::from_value(serde_json::json!({
            "id": format!("turn-{ordinal}"), "thread_id": thread.id, "ordinal": ordinal,
            "status": "running", "started_at_ms": i64::from(ordinal) * 100,
            "ended_at_ms": null, "usage": null, "error": null,
        }))
        .unwrap()
    }

    fn ended(mut turn: Turn, status: TurnStatus) -> Event {
        turn.status = status;
        turn.ended_at_ms = Some(turn.started_at_ms + 50);
        Event::TurnUpdated { turn }
    }

    /// What was finished with nobody looking stays marked until somebody
    /// does, whatever else is written of the thread, and over a restart.
    #[test]
    fn a_thread_says_when_it_was_used_and_what_nobody_saw() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut store = Store::open(&path).unwrap();
        let p = project();
        // (With what the core believes of it, which is never right.)
        let mut t = thread(&p);
        store
            .commit(vec![
                Event::ProjectAdded { project: p },
                Event::ThreadCreated { thread: t.clone() },
            ])
            .unwrap();
        let says = |store: &Store| {
            let thread = store.thread(&t.id).unwrap().unwrap();
            (thread.used_at_ms, thread.is_unread)
        };
        assert_eq!(says(&store), (None, false));
        let first = turn(&t, 1);
        let started = Event::TurnStarted {
            turn: first.clone(),
        };
        // Told with an event more, as it has none of its own.
        let made = store.commit(vec![started]).unwrap();
        assert!(
            matches!(&made[1].event, Event::ThreadUpdated { thread } if thread.used_at_ms == Some(100))
        );
        store
            .commit(vec![ended(first.clone(), TurnStatus::Completed)])
            .unwrap();
        assert_eq!(says(&store), (Some(150), true));
        // Renamed, by somebody who knows nothing of it.
        t.title = "Another".into();
        let made = store
            .commit(vec![Event::ThreadUpdated { thread: t.clone() }])
            .unwrap();
        assert!(
            matches!(&made[..], [EventEnvelope { event: Event::ThreadUpdated { thread }, .. }] if thread.is_unread)
        );
        drop(store);

        let mut store = Store::open(&path).unwrap();
        assert_eq!(says(&store), (Some(150), true));
        let made = store.mark_seen(std::slice::from_ref(&t.id)).unwrap();
        assert!(
            matches!(&made[..], [EventEnvelope { event: Event::ThreadUpdated { thread }, .. }] if !thread.is_unread && thread.title == "Another")
        );
        // Looking at it is no use of it, and is told only once.
        assert_eq!(says(&store), (Some(150), false));
        assert!(
            store
                .mark_seen(&[t.id.clone(), ThreadId::new()])
                .unwrap()
                .is_empty()
        );
        // What is added later to a turn that has ended is no news.
        store
            .commit(vec![ended(first, TurnStatus::Completed)])
            .unwrap();
        assert_eq!(says(&store), (Some(150), false));

        // The next one: begun, it takes the mark away.
        let second = turn(&t, 2);
        store
            .commit(vec![ended(turn(&t, 3), TurnStatus::Failed)])
            .unwrap();
        assert_eq!(says(&store), (Some(350), false), "never seen running");
        store
            .commit(vec![Event::TurnStarted {
                turn: second.clone(),
            }])
            .unwrap();
        // The person writes while it runs.
        let mut said = item(&t, 1, "");
        said.updated_at_ms = 400;
        for (body, used) in [
            (
                r#"{"kind":"user_message","text":"x","from":{"who":"coordinator"}}"#,
                350,
            ),
            (r#"{"kind":"user_message","text":"x"}"#, 400),
        ] {
            said.body = serde_json::from_str(body).unwrap();
            store
                .commit(vec![Event::ItemUpserted { item: said.clone() }])
                .unwrap();
            assert_eq!(says(&store).0, Some(used));
        }
        store
            .commit(vec![ended(second, TurnStatus::Failed)])
            .unwrap();
        assert!(says(&store).1);
        // Put away, it tells nobody anything any more; brought back neither.
        for status in [ThreadStatus::Archived, ThreadStatus::Idle] {
            t.status = status;
            store
                .commit(vec![Event::ThreadUpdated { thread: t.clone() }])
                .unwrap();
            assert!(!says(&store).1);
        }
        store
            .commit(vec![Event::ThreadDeleted {
                thread_id: t.id.clone(),
            }])
            .unwrap();
        let left: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM marks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    /// Which ends are news: not one the person made, one that goes on by
    /// itself, or one in a project's own chat.
    #[test]
    fn only_an_end_is_news() {
        use loft_protocol::{LimitStop, StartedBy, ThreadRole};
        type Set = fn(&mut Thread);
        let resolved: Set = |t| {
            t.role = Some(ThreadRole::Thread {
                number: 1,
                started_by: StartedBy::Person,
                resolved: true,
            })
        };
        let cases: [(&str, TurnStatus, Set, bool); 9] = [
            ("done", TurnStatus::Completed, |_| (), true),
            (
                "failed",
                TurnStatus::Failed,
                |t| t.status = ThreadStatus::Error,
                true,
            ),
            ("stopped", TurnStatus::Interrupted, |_| (), false),
            (
                "next one runs",
                TurnStatus::Completed,
                |t| t.status = ThreadStatus::Running,
                false,
            ),
            (
                "asks",
                TurnStatus::Completed,
                |t| t.status = ThreadStatus::WaitingApproval,
                false,
            ),
            (
                "limit",
                TurnStatus::Failed,
                |t| t.limit = Some(LimitStop::default()),
                false,
            ),
            (
                "background",
                TurnStatus::Completed,
                |t| t.waiting_on = vec!["tests".into()],
                false,
            ),
            (
                "coordinator",
                TurnStatus::Completed,
                |t| t.role = Some(ThreadRole::Coordinator),
                false,
            ),
            ("resolved", TurnStatus::Completed, resolved, false),
        ];
        for (what, status, set, is_news) in cases {
            let mut store = Store::open_in_memory().unwrap();
            let p = project();
            let mut t = thread(&p);
            let first = turn(&t, 1);
            store
                .commit(vec![
                    Event::ProjectAdded { project: p },
                    Event::ThreadCreated { thread: t.clone() },
                    Event::TurnStarted {
                        turn: first.clone(),
                    },
                ])
                .unwrap();
            set(&mut t);
            // As the core writes it: the turn, and the thread with it.
            store
                .commit(vec![
                    ended(first, status),
                    Event::ThreadUpdated { thread: t.clone() },
                ])
                .unwrap();
            let stored = store.thread(&t.id).unwrap().unwrap();
            assert_eq!(stored.is_unread, is_news, "{what}");
        }
    }

    /// So it is when something else came that the person should see, but not in a project's own chat or one that is put away.
    #[test]
    fn something_new_without_a_turn_is_unseen() {
        type Sets = fn(&mut Thread);
        let cases: [(&str, Sets, bool); 3] = [
            ("a chat", |_| {}, true),
            (
                "a coordinator",
                |t| t.role = Some(ThreadRole::Coordinator),
                false,
            ),
            ("put away", |t| t.status = ThreadStatus::Archived, false),
        ];
        for (what, set, is_news) in cases {
            let mut store = Store::open_in_memory().unwrap();
            let p = project();
            let mut t = thread(&p);
            set(&mut t);
            store
                .commit(vec![
                    Event::ProjectAdded { project: p },
                    Event::ThreadCreated { thread: t.clone() },
                    Event::TurnStarted { turn: turn(&t, 1) },
                    ended(turn(&t, 1), TurnStatus::Interrupted),
                    Event::ThreadUpdated { thread: t.clone() },
                ])
                .unwrap();
            let is_told = |told: Option<EventEnvelope>| {
                told.is_some_and(
                    |told| matches!(told.event, Event::ThreadUpdated { thread } if thread.is_unread),
                )
            };
            assert_eq!(
                is_told(store.mark_unseen(&t.id).unwrap()),
                is_news,
                "{what}"
            );
            let is_unread = |store: &Store| store.thread(&t.id).unwrap().unwrap().is_unread;
            assert_eq!(is_unread(&store), is_news, "{what}");
            // Once is enough, and whoever writes the thread next doesn't undo it.
            assert!(store.mark_unseen(&t.id).unwrap().is_none(), "{what}");
            t.title = "Another".into();
            store
                .commit(vec![Event::ThreadUpdated { thread: t.clone() }])
                .unwrap();
            assert_eq!(is_unread(&store), is_news, "{what}");
            store.mark_seen(std::slice::from_ref(&t.id)).unwrap();
            assert!(!is_unread(&store), "{what}");
        }
        let mut store = Store::open_in_memory().unwrap();
        assert!(store.mark_unseen(&thread(&project()).id).unwrap().is_none());
    }

    /// What a turn left running may end long after it, with no turn of its
    /// own: that is when there is something to see.
    #[test]
    fn what_ends_after_its_turn_is_news_then() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let mut t = thread(&p);
        t.waiting_on = vec!["tests".into()];
        let first = turn(&t, 1);
        store
            .commit(vec![
                Event::ProjectAdded { project: p },
                Event::ThreadCreated { thread: t.clone() },
                Event::TurnStarted {
                    turn: first.clone(),
                },
                ended(first, TurnStatus::Completed),
            ])
            .unwrap();
        let becomes = |store: &mut Store, waiting_on: &[&str]| {
            let mut thread = t.clone();
            thread.waiting_on = waiting_on.iter().map(|on| (*on).to_owned()).collect();
            store.commit(vec![Event::ThreadUpdated { thread }]).unwrap();
            store.thread(&t.id).unwrap().unwrap().is_unread
        };
        assert!(!becomes(&mut store, &["tests"]));
        assert!(becomes(&mut store, &[]));
        store.mark_seen(std::slice::from_ref(&t.id)).unwrap();
        // It was news once.
        assert!(!becomes(&mut store, &[]));
        // The next turn takes it all away.
        let second = turn(&t, 2);
        becomes(&mut store, &["more"]);
        for event in [
            Event::TurnStarted {
                turn: second.clone(),
            },
            ended(second, TurnStatus::Completed),
            Event::TurnStarted { turn: turn(&t, 3) },
        ] {
            store.commit(vec![event]).unwrap();
        }
        assert!(!becomes(&mut store, &[]));
    }

    /// From before there were marks: when each was used is read from its
    /// turns, whatever stands there.
    #[test]
    fn an_older_database_says_when_its_threads_were_used() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let mut store = Store::open(&path).unwrap();
        let p = project();
        let [used, odd, never] = [(); 3].map(|()| thread(&p));
        let mut events = vec![Event::ProjectAdded { project: p }];
        for t in [&used, &odd, &never] {
            events.push(Event::ThreadCreated { thread: t.clone() });
        }
        store.commit(events).unwrap();
        for (t, ordinal) in [(&used, 1), (&used, 2), (&odd, 3)] {
            let mut turn = turn(t, ordinal);
            turn.id = format!("turn-{ordinal}").into();
            store
                .commit(vec![
                    Event::TurnStarted { turn: turn.clone() },
                    ended(turn, TurnStatus::Completed),
                ])
                .unwrap();
        }
        store
            .conn
            .execute_batch(
                "DROP TABLE marks;
                 UPDATE threads SET data = json_remove(data, '$.used_at_ms', '$.is_unread');
                 UPDATE turns SET data = json_set(data, '$.ended_at_ms', 'zzz')
                 WHERE json_extract(data, '$.ordinal') = 3;
                 PRAGMA user_version = 8;",
            )
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let says = |t: &Thread| {
            let t = store.thread(&t.id).unwrap().unwrap();
            (t.used_at_ms, t.is_unread)
        };
        // (What had ended before is no news.)
        assert_eq!(says(&used), (Some(250), false));
        assert_eq!(says(&odd), (Some(300), false));
        assert_eq!(says(&never), (None, false));
    }

    #[test]
    fn nothing_brings_a_deleted_thread_back() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        store
            .commit(vec![
                Event::ProjectAdded { project: p },
                Event::ThreadCreated { thread: t.clone() },
                Event::ThreadDeleted {
                    thread_id: t.id.clone(),
                },
            ])
            .unwrap();
        let late = item(&t, 0, "late");
        let made = store
            .commit(vec![
                Event::ThreadUpdated { thread: t.clone() },
                Event::ItemUpserted { item: late.clone() },
                Event::QueueUpdated {
                    thread_id: t.id.clone(),
                    queue: vec![QueuedMessage {
                        id: 1,
                        text: "late".into(),
                        attachments: vec![],
                        queued_at_ms: 1,
                        from: None,
                        most: None,
                        is_held: false,
                    }],
                },
            ])
            .unwrap();
        assert!(made.is_empty());
        store.snapshot_item(&late).unwrap();
        let state = serde_json::json!("late");
        store.set_view_state(&t.id, &late.id, &state).unwrap();
        assert!(store.threads().unwrap().is_empty());
        assert!(store.items(&t.id).unwrap().is_empty());
        assert!(store.queue(&t.id).unwrap().is_empty());
        assert_eq!(store.view_state(&t.id, &late.id).unwrap(), None);
        assert_eq!(store.max_seq().unwrap(), 3);
    }

    #[test]
    fn what_is_set_aside_is_nowhere_until_it_is_back() {
        let mut s = Store::open_in_memory().unwrap();
        let (p, other) = (
            project(),
            Project {
                root_path: "/other".into(),
                created_at_ms: 2,
                ..project()
            },
        );
        let (t, u) = (thread(&p), thread(&p));
        let created = |t: &Thread| Event::ThreadCreated { thread: t.clone() };
        let updated = |t: &Thread| Event::ThreadUpdated { thread: t.clone() };
        s.commit(vec![
            Event::ProjectAdded { project: p.clone() },
            Event::ProjectAdded {
                project: other.clone(),
            },
            created(&t),
            created(&u),
        ])
        .unwrap();
        let seen = |s: &Store| s.threads().unwrap().len();

        let aside = Event::ThreadAside {
            thread_id: t.id.clone(),
        };
        assert_eq!(s.commit(vec![aside]).unwrap().len(), 1);
        assert_eq!(s.thread(&t.id).unwrap(), None);
        assert_eq!((seen(&s), s.threads_of(&p.id).unwrap().len()), (1, 1));
        assert_eq!(s.threads_and_aside().unwrap().len(), 2);
        // What it still says is written down, and nobody hears of it.
        let mut now = t.clone();
        now.title = "Later".into();
        let item = item(&t, 0, "the last words");
        let said = vec![updated(&now), Event::ItemUpserted { item }, updated(&u)];
        let heard = s.commit(said).unwrap();
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].event.thread_id(), Some(&u.id));
        let is = s.thread_even_aside(&t.id).unwrap().unwrap();
        assert_eq!(is.title, "Later");
        assert_eq!(s.items(&t.id).unwrap().len(), 1);

        // Its project goes too: it stays away when the thread is back.
        let project_id = p.id.clone();
        s.commit(vec![Event::ProjectAside { project_id }]).unwrap();
        assert_eq!(s.projects().unwrap(), vec![other.clone()]);
        assert_eq!(s.project(&p.id).unwrap(), None);
        assert_eq!(s.project_by_path(&p.root_path).unwrap(), None);
        // A newer one in that folder is found meanwhile.
        let mut beside = p.clone();
        beside.id = ProjectId::new();
        beside.created_at_ms += 1;
        let (project, project_id) = (beside.clone(), beside.id.clone());
        s.commit(vec![Event::ProjectAdded { project }]).unwrap();
        assert_eq!(s.project_by_path(&p.root_path).unwrap(), Some(beside));
        s.commit(vec![Event::ProjectRemoved { project_id }])
            .unwrap();
        assert_eq!(seen(&s), 0);
        assert!(s.commit(vec![updated(&u)]).unwrap().is_empty());
        let back = |thread: Thread| Event::ThreadBack { thread };
        assert!(s.commit(vec![back(is.clone())]).unwrap().is_empty());
        assert_eq!(s.thread(&t.id).unwrap(), None);
        let project = Event::ProjectBack { project: p.clone() };
        let all = vec![project, back(is), back(u.clone())];
        assert_eq!(s.commit(all).unwrap().len(), 3);
        assert_eq!(seen(&s), 2);
        assert_eq!(s.project(&p.id).unwrap(), Some(p.clone()));

        // Deleted for good, it is heard of.
        let thread_id = t.id.clone();
        s.commit(vec![Event::ThreadAside {
            thread_id: thread_id.clone(),
        }])
        .unwrap();
        let gone = s.commit(vec![Event::ThreadDeleted { thread_id }]).unwrap();
        assert_eq!(gone.len(), 1);
        assert_eq!(s.threads_and_aside().unwrap().len(), 1);
    }

    #[test]
    fn what_was_only_set_aside_is_there_for_the_next_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("db");
        let mut s = Store::open(&file).unwrap();
        let p = project();
        let t = thread(&p);
        s.commit(vec![
            Event::ProjectAdded { project: p.clone() },
            Event::ThreadCreated { thread: t.clone() },
            Event::ProjectAside {
                project_id: p.id.clone(),
            },
        ])
        .unwrap();
        assert!(s.projects().unwrap().is_empty());
        drop(s);
        let s = Store::open(&file).unwrap();
        assert_eq!(s.projects().unwrap(), vec![p]);
        assert!(s.thread(&t.id).unwrap().is_some());
    }

    /// What happened to it meanwhile counts when it is back.
    #[test]
    fn a_thread_that_is_back_says_whether_it_waits() {
        let mut s = Store::open_in_memory().unwrap();
        let p = project();
        let mut t = thread(&p);
        t.status = ThreadStatus::Error;
        let thread_id = t.id.clone();
        s.commit(vec![
            Event::ProjectAdded { project: p },
            Event::ThreadCreated { thread: t },
            Event::ThreadAside { thread_id },
        ])
        .unwrap();
        let mut t = s.threads_and_aside().unwrap().remove(0);
        assert!(t.waits_for_person);
        t.status = ThreadStatus::Idle;
        s.commit(vec![Event::ThreadUpdated { thread: t.clone() }])
            .unwrap();
        let heard = s.commit(vec![Event::ThreadBack { thread: t }]).unwrap();
        let Event::ThreadBack { thread } = &heard[0].event else {
            panic!("{heard:?}");
        };
        assert!(!thread.waits_for_person);
        assert!(!s.thread(&thread.id).unwrap().unwrap().waits_for_person);
    }

    #[test]
    fn a_newer_database_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let store = Store::open(&path).unwrap();
        let newer = MIGRATIONS.len() as i64 + 1;
        store
            .conn
            .pragma_update(None, "user_version", newer)
            .unwrap();
        drop(store);
        let err = Store::open(&path).err().unwrap();
        assert!(err.to_string().contains("newer version"), "{err}");
    }

    /// What says where an agent's shell stands: the steps that run
    /// something, those that can't be read too, and what is kept of it.
    #[test]
    fn steps_that_run_something_are_found_from_the_newest() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        let mut events = vec![
            Event::ProjectAdded { project: p },
            Event::ThreadCreated { thread: t.clone() },
            Event::ItemUpserted {
                item: item(&t, 0, "words"),
            },
        ];
        let kinds = [
            loft_protocol::ToolKind::Command,
            loft_protocol::ToolKind::FileRead,
            loft_protocol::ToolKind::Subagent,
            loft_protocol::ToolKind::Mcp,
            loft_protocol::ToolKind::Other,
            loft_protocol::ToolKind::Command,
        ];
        for (n, tool_kind) in kinds.into_iter().enumerate() {
            let mut item = item(&t, n as u64 + 1, "");
            item.body = ItemBody::ToolCall {
                tool: format!("{n}"),
                tool_kind,
                title: String::new(),
                input: serde_json::json!({ "command": "ls" }),
                output: Some("long".into()),
                is_error: false,
                images: vec![],
            };
            events.push(Event::ItemUpserted { item });
        }
        store.commit(events).unwrap();
        let found = |store: &Store| {
            let mut found = Vec::new();
            let all = store.find_run_newest_first(&t.id, |item| {
                found.push(item.map(|item| match item.body {
                    ItemBody::ToolCall { tool, output, .. } => {
                        assert_eq!(output, None);
                        tool
                    }
                    other => panic!("{other:?}"),
                }));
                None::<()>
            });
            assert!(all.unwrap().is_none());
            found
        };
        let tools = |all: &[&str]| all.iter().map(|t| Some((*t).into())).collect::<Vec<_>>();
        assert_eq!(found(&store), tools(&["5", "4", "2", "0"]));
        let first = store.find_run_newest_first(&t.id, |item| item.map(|item| item.ordinal));
        assert_eq!(first.unwrap(), Some(6));
        for (path, value) in [
            ("$.body.input", None),
            ("$.body.kind", None),
            ("$.body.tool_kind", Some("something new")),
        ] {
            let sql = "UPDATE items SET data = CASE WHEN ?2 IS NULL THEN json_remove(data, ?1)
                           ELSE json_set(data, ?1, ?2) END
                       WHERE json_extract(data, '$.ordinal') = 6";
            store.conn.execute(sql, params![path, value]).unwrap();
            assert_eq!(found(&store)[0], None, "{path}");
        }

        assert!(!store.has_shell_left(&t.id).unwrap());
        store.shell_left(&t.id).unwrap();
        store.shell_left(&t.id).unwrap();
        store.shell_left(&ThreadId::new()).unwrap();
        assert!(store.has_shell_left(&t.id).unwrap());
        let thread_id = t.id.clone();
        store
            .commit(vec![Event::ThreadDeleted { thread_id }])
            .unwrap();
        let rows = "SELECT COUNT(*) FROM shells_left";
        let left: i64 = store.conn.query_row(rows, [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_row_that_cant_be_read_hides_no_other() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let (good, bad) = (thread(&p), thread(&p));
        store
            .commit(vec![
                Event::ProjectAdded { project: p },
                Event::ThreadCreated {
                    thread: good.clone(),
                },
                Event::ThreadCreated {
                    thread: bad.clone(),
                },
            ])
            .unwrap();
        store
            .conn
            .execute(
                r#"UPDATE threads SET data = '{"id": 5}' WHERE id = ?1"#,
                [bad.id.as_str()],
            )
            .unwrap();
        // Nor does one that isn't text.
        let mut worse = good.clone();
        worse.id = ThreadId::new();
        let id = worse.id.to_string();
        let events = vec![
            Event::ThreadCreated { thread: worse },
            Event::ItemUpserted {
                item: item(&good, 0, "said"),
            },
            Event::ItemUpserted {
                item: item(&good, 1, "said too"),
            },
        ];
        store.commit(events).unwrap();
        let broken = r#"UPDATE threads SET data = CAST(replace(data, '"t"', '"' || x'ff' || '"') AS TEXT)
            WHERE id = ?1"#;
        store.conn.execute(broken, [id]).unwrap();
        assert_eq!(store.threads().unwrap(), std::slice::from_ref(&good));
        // Nor is it in the way of a search.
        let broken = "UPDATE items SET data = json_remove(data, '$.thread_id') WHERE ordinal = 0";
        store.conn.execute(broken, []).unwrap();
        let mut found = Vec::new();
        store
            .messages_mentioning("said", |item| found.push(item.ordinal))
            .unwrap();
        assert_eq!(found, [1]);
        let last = store.find_item_newest_first(&good.id, |item| (item.ordinal == 0).then_some(()));
        assert_eq!(last.unwrap(), None);
    }

    /// Two may have the same folder, and one's folder can change: also in a
    /// store from before that.
    #[test]
    fn projects_may_share_a_folder() {
        let mut store = Store::open_in_memory().unwrap();
        let (mut first, second) = (project(), project());
        let of_first = thread(&first);
        store
            .commit(vec![
                Event::ProjectAdded {
                    project: first.clone(),
                },
                Event::ThreadCreated {
                    thread: of_first.clone(),
                },
            ])
            .unwrap();
        // As it was made until then.
        store
            .conn
            .execute_batch(
                "PRAGMA foreign_keys=OFF;
                 CREATE TABLE before (id TEXT PRIMARY KEY, root_path TEXT NOT NULL UNIQUE,
                     created_at_ms INTEGER NOT NULL, data TEXT NOT NULL);
                 INSERT INTO before SELECT * FROM projects;
                 DROP TABLE projects;
                 ALTER TABLE before RENAME TO projects;
                 PRAGMA foreign_keys=ON;
                 PRAGMA user_version = 8;",
            )
            .unwrap();
        let add = || {
            vec![Event::ProjectAdded {
                project: second.clone(),
            }]
        };
        assert!(store.commit(add()).is_err(), "it isn't as it was");
        store.migrate().unwrap();
        assert_eq!(store.projects().unwrap(), [first.clone()]);
        assert_eq!(store.threads().unwrap(), [of_first]);

        store.commit(add()).unwrap();
        let found = |store: &Store, path| store.project_by_path(path).unwrap().map(|p| p.id);
        assert_eq!(found(&store, "/tmp/p"), Some(first.id.clone()));
        first.root_path = "/tmp/elsewhere".into();
        store
            .commit(vec![Event::ProjectUpdated {
                project: first.clone(),
            }])
            .unwrap();
        assert_eq!(found(&store, "/tmp/p"), Some(second.id.clone()));
        assert_eq!(found(&store, "/tmp/elsewhere"), Some(first.id.clone()));
        // Threads still need their project.
        let mut astray = thread(&second);
        astray.project_id = ProjectId::new();
        let astray = vec![Event::ThreadCreated { thread: astray }];
        assert!(store.commit(astray).is_err());
        // It goes with its last thread only.
        let gone = vec![Event::ProjectRemoved {
            project_id: first.id.clone(),
        }];
        assert!(store.commit(gone).is_err());
    }

    #[test]
    fn an_upgrade_keeps_a_copy_for_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let copy = dir.path().join("db.sqlite.before-upgrade");
        let mut store = Store::open(&path).unwrap();
        store
            .commit(vec![Event::ProjectAdded { project: project() }])
            .unwrap();
        assert!(!copy.exists(), "nothing to copy at first");
        store
            .conn
            .execute_batch(&format!(
                "DROP TABLE last_event; {EVENTS} PRAGMA user_version = 6;"
            ))
            .unwrap();
        // Said and deleted while nothing was wiped.
        store
            .conn
            .execute_batch(
                "PRAGMA secure_delete=OFF;
                 CREATE TABLE said (text TEXT);
                 INSERT INTO said VALUES ('a zebra'), (printf('%.9000c', 'z') || 'a zebra');
                 DELETE FROM said;
                 INSERT INTO events(payload) VALUES ('a gnu');",
            )
            .unwrap();
        drop(store);
        assert!(on_disk(dir.path(), "a zebra"));

        let store = Store::open(&path).unwrap();
        assert_eq!(store.max_seq().unwrap(), 3);
        // The copy has what was in the log, the store no more.
        let main = std::fs::read(&path).unwrap();
        assert!(!main.windows(5).any(|part| part == b"a gnu"));
        let log = std::fs::metadata(dir.path().join("db.sqlite-wal"));
        assert!(log.is_ok_and(|log| log.len() == 0));
        assert!(!on_disk(dir.path(), "a zebra"));
        let before = Connection::open(&copy).unwrap();
        let version: i64 = before
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6);
        drop((store, before));

        // Once that couldn't be done, it is done at the next start.
        let store = Store::open(&path).unwrap();
        let left = "PRAGMA secure_delete=OFF; CREATE TABLE to_rewrite (only INTEGER);
            INSERT INTO said VALUES ('a zebra'); DELETE FROM said;";
        store.conn.execute_batch(left).unwrap();
        drop(store);
        assert!(on_disk(dir.path(), "a zebra"));
        let store = Store::open(&path).unwrap();
        assert!(!store.conn.table_exists(None, "to_rewrite").unwrap());
        drop(store);
        assert!(!on_disk(dir.path(), "a zebra"));
        assert!(copy.exists());
        let file = std::fs::File::options().write(true).open(&copy).unwrap();
        file.set_modified(SystemTime::now() - KEEP_COPY - Duration::from_secs(60))
            .unwrap();
        drop(file);
        Store::open(&path).unwrap();
        assert!(!copy.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_files_are_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut store = Store::open(&path).unwrap();
        store
            .commit(vec![Event::ProjectAdded { project: project() }])
            .unwrap();
        store.copy_to(store.copy.as_ref().unwrap()).unwrap();
        let mut files = 0;
        for file in std::fs::read_dir(dir.path()).unwrap() {
            let file = file.unwrap();
            let mode = file.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{:?}", file.file_name());
            files += 1;
        }
        assert!(files >= 3);
    }

    #[test]
    fn a_search_gives_messages_in_order() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        let mut newer = thread(&p);
        newer.updated_at_ms = 2;
        let events = vec![
            Event::ProjectAdded { project: p },
            Event::ThreadCreated { thread: t.clone() },
            Event::ThreadCreated {
                thread: newer.clone(),
            },
            Event::ItemUpserted {
                item: item(&newer, 7, "the newest 100%"),
            },
        ];
        store.commit(events).unwrap();
        let mut events = Vec::new();
        for (ordinal, text) in ["100% done", "nothing", "\"100%\" again"]
            .iter()
            .enumerate()
            .rev()
        {
            let item = item(&t, ordinal as u64, text);
            events.push(Event::ItemUpserted { item });
        }
        store.commit(events).unwrap();
        let found = |text: &str| {
            let mut found = Vec::new();
            store
                .messages_mentioning(text, |item| found.push(item.ordinal))
                .unwrap();
            found
        };
        assert_eq!(found("100%"), [7, 0, 2]);
        assert_eq!(found("DONE"), [0]);
        assert_eq!(found("1_0"), [0u64; 0]);
        assert_eq!(found(&"x".repeat(100_000)), [0u64; 0]);
    }

    #[test]
    fn views_remember_until_their_thread_goes() {
        let mut store = Store::open_in_memory().unwrap();
        let (project, item) = (project(), ItemId::new());
        let thread = thread(&project);
        store
            .commit(vec![
                Event::ProjectAdded {
                    project: project.clone(),
                },
                Event::ThreadCreated {
                    thread: thread.clone(),
                },
            ])
            .unwrap();
        assert_eq!(store.view_state(&thread.id, &item).unwrap(), None);
        let first = serde_json::json!({ "seats": 12 });
        store.set_view_state(&thread.id, &item, &first).unwrap();
        assert_eq!(store.view_state(&thread.id, &item).unwrap(), Some(first));
        // Only the latest is kept.
        let second = serde_json::json!({ "seats": 57, "tier": "scale" });
        store.set_view_state(&thread.id, &item, &second).unwrap();
        assert_eq!(store.view_state(&thread.id, &item).unwrap(), Some(second));
        assert_eq!(store.view_state(&thread.id, &ItemId::new()).unwrap(), None);
        store
            .commit(vec![Event::ThreadDeleted {
                thread_id: thread.id.clone(),
            }])
            .unwrap();
        assert_eq!(store.view_state(&thread.id, &item).unwrap(), None);
    }

    #[test]
    fn a_queue_is_kept_as_it_last_was() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        store
            .commit(vec![
                Event::ProjectAdded { project: p },
                Event::ThreadCreated { thread: t.clone() },
            ])
            .unwrap();
        assert!(store.queue(&t.id).unwrap().is_empty());
        let message = |id: u64, text: &str| loft_protocol::QueuedMessage {
            id,
            text: text.into(),
            attachments: vec![],
            queued_at_ms: 1,
            from: None,
            most: None,
            is_held: false,
        };
        let update = |queue: Vec<loft_protocol::QueuedMessage>| Event::QueueUpdated {
            thread_id: t.id.clone(),
            queue,
        };
        store.commit(vec![update(vec![message(1, "a")])]).unwrap();
        let two = vec![message(1, "a"), message(2, "b")];
        store.commit(vec![update(two.clone())]).unwrap();
        assert_eq!(store.queue(&t.id).unwrap(), two);
        store.commit(vec![update(vec![])]).unwrap();
        assert!(store.queue(&t.id).unwrap().is_empty());
        // Gone with its thread.
        store.commit(vec![update(vec![message(3, "c")])]).unwrap();
        store
            .commit(vec![Event::ThreadDeleted {
                thread_id: t.id.clone(),
            }])
            .unwrap();
        assert!(store.queue(&t.id).unwrap().is_empty());
    }

    #[test]
    fn raw_thread_snapshot_matches_structured_500_rows() {
        let mut store = Store::open_in_memory().unwrap();
        let p = project();
        let t = thread(&p);
        let mut events = vec![
            Event::ProjectAdded { project: p.clone() },
            Event::ThreadCreated { thread: t.clone() },
        ];
        for turn_ord in 1..=250u32 {
            let mut trn = turn(&t, turn_ord);
            trn.status = TurnStatus::Completed;
            trn.ended_at_ms = Some(trn.started_at_ms + 50);
            let turn_id = trn.id.clone();
            events.push(Event::TurnStarted { turn: trn });
            let base_ord = u64::from(turn_ord - 1) * 2;
            let mut user = item(&t, base_ord, "");
            user.turn_id = Some(turn_id.clone());
            user.body = ItemBody::UserMessage {
                text: format!("Prompt {turn_ord}: \"quoted\" & `code`\n- line 2"),
                attachments: vec![],
                from: None,
            };
            let mut reply = item(
                &t,
                base_ord + 1,
                &format!("## Turn {turn_ord}\n```rust\nfn f_{turn_ord}() {{}}\n```\n"),
            );
            reply.turn_id = Some(turn_id);
            events.push(Event::ItemUpserted { item: user });
            events.push(Event::ItemUpserted { item: reply });
        }
        let req = RuntimeRequest {
            id: RequestId("req-1".into()),
            thread_id: t.id.clone(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::Question,
            title: "Continue?".into(),
            detail: serde_json::json!({"ok": true}),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: 99,
            reply: None,
        };
        events.push(Event::RequestOpened { request: req });
        events.push(Event::QueueUpdated {
            thread_id: t.id.clone(),
            queue: vec![QueuedMessage {
                id: 7,
                text: "next up".into(),
                attachments: vec![],
                queued_at_ms: 100,
                from: None,
                most: None,
                is_held: false,
            }],
        });
        store.commit(events).unwrap();

        let sub_id = 42u64;
        let RawThreadSnapshot::Ready { seq, frame } = store
            .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
            .unwrap()
        else {
            panic!("expected RawThreadSnapshot::Ready");
        };
        let expected_len = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
        assert_eq!(expected_len, frame.len() - 4);
        let decoded: ServerMsg = serde_json::from_slice(&frame[4..]).unwrap();
        let expected = ServerMsg::Snapshot {
            sub_id,
            snapshot: Snapshot::Thread {
                seq: store.max_seq().unwrap(),
                thread: store.thread(&t.id).unwrap().unwrap(),
                turns: store.turns(&t.id).unwrap(),
                items: store.items(&t.id).unwrap(),
                requests: store.requests(&t.id).unwrap(),
                queue: store.queue(&t.id).unwrap(),
                older: false,
                outline: Vec::new(),
            },
        };
        assert_eq!(seq, store.max_seq().unwrap());
        assert_eq!(decoded, expected);

        // Incremental frame-size cap stops assembly before oversized allocation.
        assert_eq!(
            store
                .thread_snapshot_raw_frame(sub_id, &t.id, 1500, 1024)
                .unwrap(),
            RawThreadSnapshot::TooBig
        );
        // Over max_whole falls back cleanly for paging.
        assert_eq!(
            store
                .thread_snapshot_raw_frame(sub_id, &t.id, 499, MAX_FRAME_LEN)
                .unwrap(),
            RawThreadSnapshot::Fallback
        );
        // Unknown and aside threads return Missing.
        assert_eq!(
            store
                .thread_snapshot_raw_frame(sub_id, &ThreadId::new(), 1500, MAX_FRAME_LEN)
                .unwrap(),
            RawThreadSnapshot::Missing
        );
        store
            .commit(vec![Event::ThreadAside {
                thread_id: t.id.clone(),
            }])
            .unwrap();
        assert_eq!(
            store
                .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                .unwrap(),
            RawThreadSnapshot::Missing
        );
        store
            .commit(vec![Event::ThreadBack {
                thread: store.thread_even_aside(&t.id).unwrap().unwrap(),
            }])
            .unwrap();
        // Valid-JSON wrong-schema and duplicate-key rows trigger Fallback cleanly.
        let orig_item: String = store
            .conn
            .query_row(
                "SELECT data FROM items WHERE thread_id = ?1 AND ordinal = 0",
                [t.id.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        for bad_item in [
            r#"{"foo": 1}"#,
            r#"{"id":"x","thread_id":"t","turn_id":null,"ordinal":0,"status":"completed","updated_at_ms":1,"body":{"kind":"user_message","text":123}}"#,
            r#"{"id":"x","thread_id":"t","turn_id":null,"ordinal":0,"status":"completed","updated_at_ms":1,"body":{"kind":"assistant_message","text":"a","text":"b"}}"#,
            r#"{"id":"x","thread_id":"t","turn_id":null,"ordinal":0,"status":"completed","updated_at_ms":1,"body":{"kind":"notice","level":"info","level":"warning","text":"a"}}"#,
            r#"{"id":"x","thread_id":"t","turn_id":null,"ordinal":0,"status":"completed","updated_at_ms":1,"body":{"kind":"tool_call","tool":"Bash","tool_kind":"command","title":"t","input":{},"output":null,"output":"dup","is_error":false}}"#,
        ] {
            assert!(
                serde_json::from_str::<Item>(bad_item).is_err(),
                "fixture should also fail typed Item deserialization: {bad_item}"
            );
            store
                .conn
                .execute(
                    "UPDATE items SET data = ?2 WHERE thread_id = ?1 AND ordinal = 0",
                    params![t.id.as_str(), bad_item],
                )
                .unwrap();
            assert_eq!(
                store
                    .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                    .unwrap(),
                RawThreadSnapshot::Fallback,
                "bad item row must trigger fallback: {bad_item}"
            );
        }
        // Duplicate "kind" also falls back safely to typed deserialization.
        store
            .conn
            .execute(
                "UPDATE items SET data = ?2 WHERE thread_id = ?1 AND ordinal = 0",
                params![
                    t.id.as_str(),
                    r#"{"id":"x","thread_id":"t","turn_id":null,"ordinal":0,"status":"completed","updated_at_ms":1,"body":{"kind":"user_message","kind":"user_message","text":"a"}}"#
                ],
            )
            .unwrap();
        assert_eq!(
            store
                .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                .unwrap(),
            RawThreadSnapshot::Fallback
        );
        store
            .conn
            .execute(
                "UPDATE items SET data = ?2 WHERE thread_id = ?1 AND ordinal = 0",
                params![t.id.as_str(), orig_item],
            )
            .unwrap();
        assert!(matches!(
            store
                .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                .unwrap(),
            RawThreadSnapshot::Ready { .. }
        ));
        // Exact capacity bound: never over-reserves past `max_frame + 4`.
        let tight_cap = frame.len() - 4;
        let RawThreadSnapshot::Ready { frame: tight, .. } = store
            .thread_snapshot_raw_frame(sub_id, &t.id, 1500, tight_cap)
            .unwrap()
        else {
            panic!("expected Ready at exact tight cap");
        };
        assert!(tight.capacity() <= tight_cap + 4);

        // Deeply nested valid JSON payload (valid standalone at depth ~118,
        // near serde_json's 128-level recursion limit once wrapped) falls back.
        let mut nested = String::new();
        for _ in 0..115 {
            nested.push_str(r#"{"a":"#);
        }
        nested.push('1');
        for _ in 0..115 {
            nested.push('}');
        }
        let deep_item = format!(
            r#"{{"id":"deep","thread_id":"{}","turn_id":null,"ordinal":0,"status":"completed","updated_at_ms":1,"body":{{"kind":"tool_call","tool":"Bash","tool_kind":"command","title":"t","input":{nested},"output":null,"is_error":false}}}}"#,
            t.id.as_str()
        );
        // Confirm the standalone row parses as a valid Item, yet raw snapshot falls back.
        assert!(serde_json::from_str::<Item>(&deep_item).is_ok());
        store
            .conn
            .execute(
                "UPDATE items SET data = ?2 WHERE thread_id = ?1 AND ordinal = 0",
                params![t.id.as_str(), deep_item],
            )
            .unwrap();
        assert_eq!(
            store
                .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                .unwrap(),
            RawThreadSnapshot::Fallback
        );
        store
            .conn
            .execute(
                "UPDATE items SET data = ?2 WHERE thread_id = ?1 AND ordinal = 0",
                params![t.id.as_str(), orig_item],
            )
            .unwrap();
        for bad_queue in [r#"[{"bad": 1}]"#, r#"[{"id": "wrong"}]"#, r#"[not-json]"#] {
            store
                .conn
                .execute(
                    "UPDATE queues SET data = ?2 WHERE thread_id = ?1",
                    params![t.id.as_str(), bad_queue],
                )
                .unwrap();
            assert_eq!(
                store
                    .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                    .unwrap(),
                RawThreadSnapshot::Fallback,
                "bad queue row must trigger fallback: {bad_queue}"
            );
        }
        // Drop json_extract partial indexes to simulate externally corrupted
        // non-JSON / malformed-brace rows in `items` and verify Fallback.
        store
            .conn
            .execute_batch(
                "DELETE FROM queues;
                 DROP INDEX items_in_progress;
                 DROP INDEX items_parent;
                 DROP INDEX items_user_messages;",
            )
            .unwrap();
        for bad_json in ["not-json", r#"{"bad": }"#] {
            store
                .conn
                .execute(
                    "UPDATE items SET data = ?2 WHERE thread_id = ?1 AND ordinal = 0",
                    params![t.id.as_str(), bad_json],
                )
                .unwrap();
            assert_eq!(
                store
                    .thread_snapshot_raw_frame(sub_id, &t.id, 1500, MAX_FRAME_LEN)
                    .unwrap(),
                RawThreadSnapshot::Fallback,
                "malformed JSON row must trigger fallback: {bad_json}"
            );
        }
    }

    #[test]
    fn snapshot_items_batches_streaming_updates_without_data_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streaming.sqlite");
        let p = project();
        let t = thread(&p);
        let ghost = ThreadId::new();
        let mut first = item(&t, 0, "hello");
        first.status = ItemStatus::InProgress;
        let mut second = item(&t, 1, "world");
        second.status = ItemStatus::InProgress;
        let mut stray = item(&t, 2, "stray");
        stray.thread_id = ghost;

        {
            let mut store = Store::open(&path).unwrap();
            store
                .commit(vec![
                    Event::ProjectAdded { project: p },
                    Event::ThreadCreated { thread: t.clone() },
                    Event::ItemUpserted {
                        item: first.clone(),
                    },
                    Event::ItemUpserted {
                        item: second.clone(),
                    },
                ])
                .unwrap();
            // Empty batch is a no-op.
            store.snapshot_items(&[]).unwrap();
            // Single-item update.
            first.body = ItemBody::AssistantMessage {
                text: "hello streaming".into(),
            };
            store.snapshot_items(std::slice::from_ref(&first)).unwrap();
            // Multi-item batch persists valid thread items and ignores deleted/unknown threads.
            first.body = ItemBody::AssistantMessage {
                text: "hello streaming final".into(),
            };
            second.body = ItemBody::AssistantMessage {
                text: "world streaming final".into(),
            };
            store
                .snapshot_items(&[first.clone(), stray, second.clone()])
                .unwrap();
            store.shrink_memory();
        }

        let reopened = Store::open(&path).unwrap();
        let items = reopened.items(&t.id).unwrap();
        assert_eq!(items, vec![first, second]);
    }
}
