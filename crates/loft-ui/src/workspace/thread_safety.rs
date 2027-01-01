// Changed for Aere Agents: new here.
//! Keeping a project's threads from stepping on each other, as the Mac app does (`thread-safety.md`):
//! edit overlap warnings, edits in the real folder instead of a copy, and the conflict check before Bring In…
//! Only what the agents reported is read; nothing an agent does is stopped, and nothing is merged without the person.

use crate::store::{AppStore, StoreEvent};
use gpui_kit::{Context, Entity, EntityId};
use loft_client::model::ThreadModel;
use loft_protocol::{
    ItemBody, ItemStatus, MergeLook, Project, Thread, ThreadId, ThreadStatus, ThreadWorkspace,
    ToolKind,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

/// Warnings fade two hours after that file was last seen.
pub(crate) const WINDOW_MS: i64 = 2 * 60 * 60 * 1_000;
/// Files named in one warning line, and in the fix request.
const NAMED: usize = 3;
const REQUEST_FILES: usize = 5;
/// Warning lines on one row.
const MOST_ALERTS: usize = 3;

/// What a thread's completed edit steps changed, as paths relative to the folder it works in, and when (ms).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Edits {
    pub files: BTreeMap<String, i64>,
    pub real: BTreeMap<String, i64>,
}

/// A line under a thread's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Alert {
    Overlap {
        by: String,
        file: String,
    },
    RealFolder {
        file: String,
    },
    Merges {
        base: String,
    },
    Conflicts {
        label: String,
        branch: String,
        base: String,
        files: Vec<String>,
    },
}

impl Alert {
    pub(crate) fn words(&self) -> String {
        match self {
            Self::Overlap { by, file } => format!("Also changed by {by}: {file}"),
            Self::RealFolder { file } => {
                format!("Changed the real folder, not its copy: {file}")
            }
            Self::Merges { base } => format!("Merges cleanly into {base}"),
            Self::Conflicts { base, files, .. } => {
                format!("Conflicts with {base} in {}", names(files))
            }
        }
    }

    pub(crate) fn is_conflict(&self) -> bool {
        matches!(self, Self::Conflicts { .. })
    }

    pub(crate) fn is_clean_merge(&self) -> bool {
        matches!(self, Self::Merges { .. })
    }
}

/// What the last merge check of a thread said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    Clean { base: String },
    Conflicts { base: String, files: Vec<String> },
}

impl Check {
    pub(crate) fn of(look: &MergeLook) -> Self {
        match look.conflicts.is_empty() {
            true => Self::Clean {
                base: look.base.clone(),
            },
            false => Self::Conflicts {
                base: look.base.clone(),
                files: look.conflicts.clone(),
            },
        }
    }
}

/// "a.rs, b.rs, c.rs, …"
pub(crate) fn names(files: &[String]) -> String {
    let head: Vec<&str> = files.iter().take(NAMED).map(String::as_str).collect();
    let tail = (files.len() > NAMED).then_some(", …").unwrap_or_default();
    format!("{}{tail}", head.join(", "))
}

/// "t3" for a numbered thread, else its title.
pub(crate) fn label(thread: &Thread) -> String {
    match thread.number() {
        Some(number) => format!("t{number}"),
        None => crate::command_text::words_on_a_line(&thread.title, 40),
    }
}

/// What the person's message asks a thread whose branch conflicts.
pub(crate) fn fix_request(branch: &str, base: &str, files: &[String]) -> String {
    let files: Vec<&str> = files
        .iter()
        .take(REQUEST_FILES)
        .map(String::as_str)
        .collect();
    format!(
        "Your branch {branch} conflicts with {base} in {}. Merge {base} into your branch, fix the conflicts, commit, and report when it merges cleanly.",
        files.join(", ")
    )
}

/// A project's real folders.
pub(crate) fn project_roots(project: &Project) -> Vec<String> {
    if project.folders.is_empty() {
        return vec![normalize(&project.root_path)];
    }
    project
        .folders
        .iter()
        .map(|folder| normalize(&folder.path))
        .collect()
}

/// The folders a thread works directly in (no copy): a project's folder, or a workbench's linked ones.
fn direct_folders(thread: &Thread, project: &Project) -> Vec<String> {
    match &thread.workspace {
        ThreadWorkspace::Local | ThreadWorkspace::NewWorktree { .. } => {
            let roots = project_roots(project);
            match &thread.folder {
                Some(folder) => {
                    let folder = normalize(folder);
                    if roots.iter().any(|root| inside(&folder, root)) {
                        vec![folder]
                    } else {
                        roots
                    }
                }
                None => roots,
            }
        }
        ThreadWorkspace::Workbench { parts, .. } => parts
            .iter()
            .filter(|part| part.copy.is_none())
            .map(|part| normalize(&part.folder))
            .collect(),
        ThreadWorkspace::Worktree { .. }
        | ThreadWorkspace::NewWorkbench { .. }
        | ThreadWorkspace::Released { .. } => Vec::new(),
    }
}

/// Folders in which a thread keeps its own copies (its worktree, or its added copies).
fn copy_roots(thread: &Thread) -> Vec<String> {
    let mut roots = Vec::new();
    match &thread.workspace {
        ThreadWorkspace::Worktree { path, .. } | ThreadWorkspace::Released { path, .. } => {
            roots.push(normalize(path));
        }
        ThreadWorkspace::Workbench { path, parts } => {
            let base = normalize(path);
            for part in parts.iter().filter(|part| part.copy.is_some()) {
                roots.push(join(&base, &part.name));
            }
        }
        ThreadWorkspace::NewWorktree { .. } | ThreadWorkspace::NewWorkbench { .. } => {}
        ThreadWorkspace::Local => {}
    }
    for folder in thread.added.iter().filter(|folder| !folder.leaves) {
        if let Some(copy) = &folder.copy {
            roots.push(normalize(&copy.path));
        }
    }
    roots
}

/// A thread still at work in this project (its warnings aren't shown once resolved).
pub(crate) fn is_active(thread: &Thread) -> bool {
    !thread.is_coordinator()
        && thread.number().is_some()
        && !thread.is_resolved()
        && thread.status != ThreadStatus::Archived
}

/// The files a thread's completed edit steps changed.
pub(crate) fn edits_of(model: &ThreadModel, project: &Project) -> Edits {
    let thread = &model.thread;
    let roots = project_roots(project);
    let copies = copy_roots(thread);
    let has_copy = !copies.is_empty();
    let cwd = normalize(&thread.cwd);
    let mut edits = Edits::default();
    for item in &model.items {
        if item.status != ItemStatus::Completed {
            continue;
        }
        let ItemBody::ToolCall {
            tool_kind, input, ..
        } = &item.body
        else {
            continue;
        };
        if *tool_kind != ToolKind::FileChange || item.updated_at_ms <= 0 {
            continue;
        }
        let at = item.updated_at_ms;
        for raw in edit_paths(input) {
            let path = resolve(&cwd, &raw);
            if let Some(copy) = copies.iter().find(|copy| inside(&path, copy)) {
                let key = relative(&path, copy).unwrap_or_else(|| basename(&path));
                if !key.is_empty() {
                    edits.files.insert(key, at);
                }
                continue;
            }
            if let Some(root) = roots.iter().find(|root| inside(&path, root)) {
                let key = relative(&path, root).unwrap_or_else(|| basename(&path));
                if key.is_empty() {
                    continue;
                }
                if has_copy {
                    edits.real.insert(key, at);
                } else if direct_folders(thread, project)
                    .iter()
                    .any(|folder| inside(&path, folder))
                {
                    edits.files.insert(key, at);
                }
            }
        }
    }
    edits
}

/// The paths an edit tool call names.
fn edit_paths(input: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    let mut push = |raw: &str| {
        let raw = raw.trim();
        if !raw.is_empty() && !paths.iter().any(|path| path == raw) {
            paths.push(raw.to_owned());
        }
    };
    for key in [
        "file_path",
        "filePath",
        "path",
        "notebook_path",
        "absolute_path",
        "TargetFile",
    ] {
        if let Some(raw) = input.get(key).and_then(Value::as_str) {
            push(raw);
        }
    }
    if let Some(all) = input.get("paths").and_then(Value::as_array) {
        for raw in all.iter().filter_map(Value::as_str) {
            push(raw);
        }
    }
    if let Some(all) = input.get("locations").and_then(Value::as_array) {
        for at in all {
            let raw = at
                .as_str()
                .or_else(|| at.get("path").and_then(Value::as_str))
                .or_else(|| at.get("file").and_then(Value::as_str));
            if let Some(raw) = raw {
                push(raw);
            }
        }
    }
    paths
}

/// The warnings each thread's row shows.
pub(crate) fn alerts(
    project: &Project,
    threads: &[Thread],
    edits: &HashMap<ThreadId, Edits>,
    checks: &HashMap<ThreadId, Check>,
    now_ms: i64,
) -> HashMap<ThreadId, Vec<Alert>> {
    let mut of: HashMap<ThreadId, Vec<(i64, Alert)>> = HashMap::new();
    let active: Vec<&Thread> = threads
        .iter()
        .filter(|thread| thread.project_id == project.id && is_active(thread))
        .collect();
    let fresh = |at: i64| at != 0 && now_ms.saturating_sub(at) <= WINDOW_MS;
    for (at, thread) in active.iter().enumerate() {
        let mine = edits.get(&thread.id);
        if let Some(mine) = mine {
            for (file, &when) in &mine.real {
                if fresh(when) {
                    of.entry(thread.id.clone()).or_default().push((
                        when,
                        Alert::RealFolder {
                            file: basename(file),
                        },
                    ));
                }
            }
        }
        for other in active.iter().skip(at + 1) {
            let Some(theirs) = edits.get(&other.id) else {
                continue;
            };
            let Some(mine) = mine else { continue };
            let my_label = label(thread);
            let their_label = label(other);
            for (file, &when) in &mine.files {
                if !fresh(when) {
                    continue;
                }
                if let Some(&other_at) = theirs.files.get(file)
                    && fresh(other_at)
                {
                    let at = when.max(other_at);
                    let name = basename(file);
                    of.entry(thread.id.clone()).or_default().push((
                        at,
                        Alert::Overlap {
                            by: their_label.clone(),
                            file: name.clone(),
                        },
                    ));
                    of.entry(other.id.clone()).or_default().push((
                        at,
                        Alert::Overlap {
                            by: my_label.clone(),
                            file: name,
                        },
                    ));
                }
            }
        }
        if let Some(check) = checks.get(&thread.id) {
            let alert = match check {
                Check::Clean { base } => Some(Alert::Merges { base: base.clone() }),
                Check::Conflicts { base, files } => branch_of(thread)
                    .filter(|branch| !branch.is_empty())
                    .map(|branch| Alert::Conflicts {
                        label: label(thread),
                        branch,
                        base: base.clone(),
                        files: files.clone(),
                    }),
            };
            if let Some(alert) = alert {
                of.entry(thread.id.clone())
                    .or_default()
                    .push((i64::MAX, alert));
            }
        }
    }
    let mut out = HashMap::new();
    for (id, mut list) in of {
        // A conflict or a clean merge stands first; the rest newest first.
        list.sort_by(|(a, one), (b, two)| {
            two.is_conflict()
                .cmp(&one.is_conflict())
                .then_with(|| b.cmp(a))
                .then_with(|| one.words().cmp(&two.words()))
        });
        let mut status: Option<Alert> = None;
        let mut warnings: Vec<Alert> = Vec::new();
        for (_, alert) in list {
            if alert.is_conflict() || alert.is_clean_merge() {
                status.get_or_insert(alert);
            } else if warnings.len() < MOST_ALERTS
                && !warnings.iter().any(|had| had.words() == alert.words())
            {
                warnings.push(alert);
            }
        }
        let mut words: Vec<Alert> = status.into_iter().collect();
        words.extend(warnings);
        if !words.is_empty() {
            out.insert(id, words);
        }
    }
    out
}

fn branch_of(thread: &Thread) -> Option<String> {
    match &thread.workspace {
        ThreadWorkspace::Worktree { branch, .. } | ThreadWorkspace::Released { branch, .. } => {
            Some(branch.clone())
        }
        _ => None,
    }
}

/// The text `Ask tN to Fix Conflicts` puts in the thread's box.
pub(crate) fn fix_request_for(thread: &Thread, base: &str, files: &[String]) -> Option<String> {
    let branch = branch_of(thread).filter(|branch| !branch.is_empty())?;
    Some(fix_request(&branch, base, files))
}

// -- What the last merge check said, this window -------------------------------------------------

thread_local! {
    static CHECKS: RefCell<HashMap<(EntityId, ThreadId), Check>> = RefCell::new(HashMap::new());
}

/// Remembers what the last merge check of `thread` said.
pub(crate) fn remember(store: &Entity<AppStore>, thread: &ThreadId, check: Check) {
    let key = (store.entity_id(), thread.clone());
    CHECKS.with(|all| {
        let mut all = all.borrow_mut();
        if all.len() > 512 && !all.contains_key(&key) {
            all.clear();
        }
        all.insert(key, check);
    });
}

/// What the last check of `thread` said. `None`: not checked yet.
pub(crate) fn check_of(store: &Entity<AppStore>, thread: &ThreadId) -> Option<Check> {
    let key = (store.entity_id(), thread.clone());
    CHECKS.with(|all| all.borrow().get(&key).cloned())
}

/// Its work was brought in, or there's none: no check until it reports again.
pub(crate) fn forget(store: &Entity<AppStore>, thread: &ThreadId) {
    let key = (store.entity_id(), thread.clone());
    CHECKS.with(|all| _ = all.borrow_mut().remove(&key));
}

/// A new window on `store` starts with no old checks of its own.
pub(crate) fn forget_store(store: &Entity<AppStore>) {
    let id = store.entity_id();
    CHECKS.with(|all| all.borrow_mut().retain(|(store, _), _| *store != id));
}

/// All checks this window remembers, for the row's warnings.
pub(crate) fn checks_of(store: &Entity<AppStore>, threads: &[Thread]) -> HashMap<ThreadId, Check> {
    let id = store.entity_id();
    CHECKS.with(|all| {
        let all = all.borrow();
        threads
            .iter()
            .filter_map(|thread| {
                let check = all.get(&(id, thread.id.clone()))?;
                Some((thread.id.clone(), check.clone()))
            })
            .collect()
    })
}

/// `Ask tN to Fix Conflicts`: the request goes in the thread's box for the person to send; a resolved
/// thread is reopened and the thread opens beside its coordinator.
pub(crate) fn ask_to_fix(
    store: &mut AppStore,
    thread_id: &ThreadId,
    text: String,
    cx: &mut Context<AppStore>,
) {
    let Some(thread) = store.workspace.thread(thread_id).cloned() else {
        return;
    };
    let was = store.draft_kept(thread_id).to_owned();
    let is_new = text.trim() != was.trim();
    if thread.is_resolved() || thread.status == ThreadStatus::Archived {
        store.set_done(thread_id.clone(), false, cx);
    }
    if is_new {
        store.set_draft(thread_id.clone(), text, cx);
    }
    store.open_beside(thread_id.clone(), cx);
    if is_new {
        cx.emit(StoreEvent::DraftChanged {
            thread_id: thread_id.clone(),
            was,
        });
    }
}

// -- Paths ---------------------------------------------------------------------------------------

fn normalize(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let prefix = match path.starts_with('/') {
        true => "/".to_owned(),
        false => drive_prefix(&path),
    };
    let rest = path.strip_prefix(&prefix).unwrap_or(&path);
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|part| *part != "..") {
                    parts.pop();
                } else if prefix.is_empty() {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    format!("{prefix}{}", parts.join("/"))
}

fn drive_prefix(path: &str) -> String {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        .then(|| format!("{}/", &path[..2]))
        .unwrap_or_default()
}

fn join(base: &str, tail: &str) -> String {
    normalize(&format!("{}/{}", base.trim_end_matches('/'), tail))
}

fn resolve(cwd: &str, raw: &str) -> String {
    let raw = raw.trim().replace('\\', "/");
    if raw.starts_with('/') || !drive_prefix(&raw).is_empty() {
        normalize(&raw)
    } else {
        normalize(&format!("{}/{}", cwd.trim_end_matches('/'), raw))
    }
}

fn inside(path: &str, root: &str) -> bool {
    if root.is_empty() {
        return false;
    }
    if root == "/" {
        return path.starts_with('/') && path != "/";
    }
    relative(path, root).is_some()
}

fn relative(path: &str, root: &str) -> Option<String> {
    if path == root {
        return Some(String::new());
    }
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return None;
    }
    let rest = path.strip_prefix(root)?.strip_prefix('/')?;
    Some(rest.to_owned())
}

fn basename(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::{ProjectId, WorkFolder};
    use serde_json::json;

    fn project(root: &str) -> Project {
        Project {
            id: ProjectId("p".into()),
            name: "Garden".into(),
            root_path: root.into(),
            created_at_ms: 0,
            folders: vec![WorkFolder {
                path: root.into(),
                own_copy: true,
                is_git: true,
            }],
            stamp: Default::default(),
            is_archived: false,
            defaults: Default::default(),
            icon: None,
            is_muted: false,
        }
    }

    fn thread(id: &str, number: u32, workspace: ThreadWorkspace) -> Thread {
        let base = json!({
            "id": id, "project_id": "p", "title": format!("Thread {number}"), "harness": "fake",
            "model": null, "interaction_mode": "ask", "cwd": "/code/garden", "status": "idle",
            "created_at_ms": 0, "updated_at_ms": 0,
            "role": {"kind": "thread", "number": number, "started_by": "coordinator"},
        });
        let mut thread: Thread = serde_json::from_value(base).unwrap();
        thread.workspace = workspace;
        thread
    }

    fn model(thread: Thread, calls: &[(&str, i64)]) -> ThreadModel {
        let thread_id = thread.id.0.clone();
        let items = calls.iter().enumerate().map(|(at, (path, when))| {
            json!({
                "id": format!("i{at}"), "thread_id": thread_id.clone(), "turn_id": "t", "ordinal": at,
                "status": "completed", "updated_at_ms": when,
                "body": {"kind": "tool_call", "tool": "Edit", "tool_kind": "file_change", "title": path,
                    "input": {"file_path": path}, "output": null, "is_error": false},
            })
        });
        let snapshot = loft_protocol::Snapshot::Thread {
            seq: 1,
            thread,
            turns: vec![],
            items: items
                .map(|item| serde_json::from_value(item).unwrap())
                .collect(),
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        };
        ThreadModel::from_snapshot(snapshot).unwrap()
    }

    #[test]
    fn two_threads_that_change_one_file_warn_each_other() {
        let now = 1_000_000_000_000;
        let project = project("/code/garden");
        let one = thread("one", 1, ThreadWorkspace::Local);
        let two = thread("two", 2, ThreadWorkspace::Local);
        let edits = HashMap::from([
            (
                one.id.clone(),
                edits_of(
                    &model(one.clone(), &[("src/Header.tsx", now - 1_000)]),
                    &project,
                ),
            ),
            (
                two.id.clone(),
                edits_of(
                    &model(two.clone(), &[("/code/garden/src/Header.tsx", now)]),
                    &project,
                ),
            ),
        ]);
        let found = alerts(
            &project,
            &[one.clone(), two.clone()],
            &edits,
            &HashMap::new(),
            now,
        );
        assert_eq!(
            found[&one.id],
            [Alert::Overlap {
                by: "t2".into(),
                file: "Header.tsx".into()
            }]
        );
        assert_eq!(
            found[&two.id],
            [Alert::Overlap {
                by: "t1".into(),
                file: "Header.tsx".into()
            }]
        );
        // Older than two hours: no warning.
        let later = now + WINDOW_MS + 1;
        assert!(
            alerts(
                &project,
                &[one.clone(), two],
                &edits,
                &HashMap::new(),
                later
            )
            .is_empty()
        );
    }

    #[test]
    fn an_edit_in_the_real_folder_says_so_and_not_the_copy() {
        let now = 1_000_000_000_000;
        let project = project("/code/garden");
        let mut copy = thread(
            "one",
            1,
            ThreadWorkspace::Worktree {
                path: "/worktrees/one".into(),
                branch: "aere/one".into(),
                base: "main".into(),
            },
        );
        copy.cwd = "/worktrees/one".into();
        let edits = edits_of(
            &model(
                copy.clone(),
                &[
                    ("/code/garden/README.md", now),
                    ("/worktrees/one/src/App.tsx", now),
                ],
            ),
            &project,
        );
        assert!(edits.real.contains_key("README.md"));
        assert!(edits.files.contains_key("src/App.tsx"));
        let found = alerts(
            &project,
            std::slice::from_ref(&copy),
            &HashMap::from([(copy.id.clone(), edits)]),
            &HashMap::new(),
            now,
        );
        assert_eq!(
            found[&copy.id][0].words(),
            "Changed the real folder, not its copy: README.md"
        );
    }

    #[test]
    fn conflicts_name_their_files_and_ask_the_thread_to_merge_the_base() {
        let base = "main".to_string();
        let files = vec!["README.md".to_string(), "src/App.tsx".to_string()];
        assert_eq!(
            fix_request("aere/tulips", &base, &files),
            "Your branch aere/tulips conflicts with main in README.md, src/App.tsx. Merge main into \
             your branch, fix the conflicts, commit, and report when it merges cleanly."
        );
        assert_eq!(names(&files), "README.md, src/App.tsx");
        let clean = Check::of(&MergeLook {
            base: base.clone(),
            ..MergeLook::default()
        });
        assert_eq!(clean, Check::Clean { base });
    }

    #[test]
    fn a_thread_check_shows_clean_or_conflicts_and_forgets_when_brought_in() {
        let now = 1_000_000_000_000;
        let project = project("/code/garden");
        let mut copy = thread(
            "one",
            1,
            ThreadWorkspace::Worktree {
                path: "/worktrees/one".into(),
                branch: "aere/one".into(),
                base: "main".into(),
            },
        );
        copy.cwd = "/worktrees/one".into();
        let clean = HashMap::from([(
            copy.id.clone(),
            Check::Clean {
                base: "main".into(),
            },
        )]);
        let found = alerts(
            &project,
            std::slice::from_ref(&copy),
            &HashMap::new(),
            &clean,
            now,
        );
        assert_eq!(found[&copy.id][0].words(), "Merges cleanly into main");
        let conflicts = HashMap::from([(
            copy.id.clone(),
            Check::Conflicts {
                base: "main".into(),
                files: vec!["README.md".into()],
            },
        )]);
        let found = alerts(
            &project,
            std::slice::from_ref(&copy),
            &HashMap::new(),
            &conflicts,
            now,
        );
        assert_eq!(
            found[&copy.id][0].words(),
            "Conflicts with main in README.md"
        );
        assert!(found[&copy.id][0].is_conflict());
    }

    #[test]
    fn a_row_keeps_at_most_three_warnings_and_one_clean_merge_line() {
        let now = 1_000_000_000_000;
        let project = project("/code/garden");
        let one = thread("one", 1, ThreadWorkspace::Local);
        let two = thread("two", 2, ThreadWorkspace::Local);
        let files = [("a.ts", now), ("b.ts", now), ("c.ts", now), ("d.ts", now)];
        let edits = HashMap::from([
            (
                one.id.clone(),
                edits_of(&model(one.clone(), &files), &project),
            ),
            (
                two.id.clone(),
                edits_of(&model(two.clone(), &files), &project),
            ),
        ]);
        let checks = HashMap::from([(
            one.id.clone(),
            Check::Clean {
                base: "main".into(),
            },
        )]);
        let found = alerts(&project, &[one.clone(), two.clone()], &edits, &checks, now);
        assert_eq!(found[&one.id].len(), 4);
        assert!(found[&one.id][0].is_clean_merge());
        assert_eq!(
            found[&one.id]
                .iter()
                .filter(|alert| alert.is_conflict() || alert.is_clean_merge())
                .count(),
            1
        );
        assert_eq!(found[&two.id].len(), 3);
    }

    #[test]
    fn paths_resolve_relative_dots_and_symlinked_form() {
        assert_eq!(
            normalize("/code/garden/./src/../README.md"),
            "/code/garden/README.md"
        );
        assert_eq!(
            resolve("/worktrees/one", "src/../README.md"),
            "/worktrees/one/README.md"
        );
        assert_eq!(normalize(r"C:\code\garden\a.rs"), "C:/code/garden/a.rs");
        assert!(inside("/code/garden/src/a.rs", "/code/garden"));
        assert!(!inside("/code/garden2/a.rs", "/code/garden"));
    }

    #[test]
    fn a_tool_calls_paths_are_read_from_the_shapes_agents_send() {
        assert_eq!(
            edit_paths(&json!({"file_path": "src/a.rs", "paths": ["b.rs", "c.rs"]})),
            ["src/a.rs", "b.rs", "c.rs"]
        );
        assert_eq!(
            edit_paths(&json!({"locations": [{"path": "d.rs"}, "e.rs"]})),
            ["d.rs", "e.rs"]
        );
        assert!(edit_paths(&json!({"command": "ls"})).is_empty());
    }
}
