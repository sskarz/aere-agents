// Changed for Aere Agents: new here.
// simplicity:allow file_too_long — thread-safety row alerts live on the existing list model
//! What the Threads tab lists: under which heading a thread stands, what its row says, and what a search or a filter leaves of them. No window
//! code: `threads.rs` shows it, `thread_row.rs` draws a row.

use super::cards::{Asks, Wants};
use super::search::{Filter, Query, fold};
use crate::store::ThreadState;
use aere_wire::CardKind;
use loft_protocol::{
    ItemBody, PullRequest, PullRequestState, ResolvedBy, Thread, ThreadId, ThreadStatus,
    ThreadWorkspace,
};
use serde::Deserialize as _;
use std::collections::{HashMap, HashSet};

/// A title, a status and a branch, at the longest.
const TITLE_CHARACTERS: usize = 200;
const STATUS_CHARACTERS: usize = 300;
const BRANCH_CHARACTERS: usize = 200;
/// So much of a report is looked through, for a search and for the pull requests it names.
const REPORT_CHARACTERS: usize = 4_000;
/// So many pull requests hang under a thread.
const MOST_PULLS: usize = 3;
/// So many threads of a long, quiet group are listed before "Show more".
pub(super) const SHORT: usize = 6;

/// In the order they stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Group {
    NeedsYou,
    Review,
    Working,
    Idle,
    Resolved,
}

impl Group {
    pub(super) const ALL: [Self; 5] = [
        Self::NeedsYou,
        Self::Review,
        Self::Working,
        Self::Idle,
        Self::Resolved,
    ];

    pub(super) fn of(thread: &Thread, unread: bool, word: Option<&Word>) -> Self {
        let has_open_pull_request = (thread.pull_request.as_ref()).is_some_and(|pr| pr.is_open());
        match thread.status {
            ThreadStatus::Archived => Self::Resolved,
            _ if thread.needs_person() => Self::NeedsYou,
            // A tool of its agent asks, which goes on meanwhile.
            _ if word.is_some_and(|word| word.wants.is_some()) => Self::NeedsYou,
            ThreadStatus::Running => Self::Working,
            _ if thread.is_waiting() => Self::Working,
            // It goes on by itself.
            _ if thread.limit.is_some_and(|limit| limit.resume) => Self::Working,
            _ if thread.is_resolved() => Self::Resolved,
            ThreadStatus::Error => Self::NeedsYou,
            _ if unread || has_open_pull_request => Self::Review,
            _ => Self::Idle,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Review => "Ready for review",
            Self::Working => "Working",
            Self::Idle => "Idle",
            Self::Resolved => "Resolved",
        }
    }

    /// What needs the person, or works now, is always listed whole.
    fn is_quiet(self) -> bool {
        !matches!(self, Self::NeedsYou | Self::Working)
    }
}

/// One of a project's threads, as its page has them.
pub(super) fn is_listed(thread: &Thread) -> bool {
    // One that nobody ever wrote to or in is no thread yet.
    !thread.is_coordinator()
        && (thread.is_started() || thread.parent.is_some() || thread.draft_text().is_some())
}

/// What the cards in the coordinator's chat say of a thread.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Word {
    /// What it waits for.
    pub wants: Option<String>,
    /// Its latest report, or how it ended.
    pub said: Option<String>,
}

/// A pull request under a row.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pull {
    pub number: u64,
    /// Where it is. One that was only named may not say.
    pub url: Option<String>,
    pub state: Option<PullRequestState>,
}

/// A thread's row.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    pub id: ThreadId,
    /// "t3".
    pub number: Option<String>,
    pub title: String,
    pub harness: String,
    pub group: Group,
    pub status: String,
    pub unread: bool,
    pub changed_at_ms: i64,
    /// What the time in its row counts from: while it works, its turn's start.
    pub since_ms: i64,
    pub pulls: Vec<Pull>,
    pub branch: Option<String>,
    /// How many artifacts it made.
    pub artifacts: usize,
    pub alerts: Vec<crate::workspace::thread_safety::Alert>,
}

impl Line {
    /// The name alone, and its number too while that is looked for.
    pub fn shown_title(&self, query: &Query) -> String {
        match &self.number {
            Some(number) if query.has_word(number) => format!("{number} · {}", self.title),
            _ => self.title.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    /// The project's artifacts.
    Shelf,
    Heading {
        group: Group,
        count: usize,
        is_folded: bool,
    },
    /// So many threads were found.
    Matches(usize),
    Thread(Box<Line>),
    /// "Show more": so many are left out.
    More {
        group: Group,
        hidden: usize,
    },
    /// A thread stood here that is gone, and the pointer is still over the list.
    Gone,
    /// There is no thread yet.
    Empty,
    /// Nothing was found, or the filter leaves nothing.
    NoMatch(String),
    NoFiltered,
}

/// One line of what an agent wrote, as plain words: "Created [README.md](file:///…)" reads "Created README.md", and the marks of Markdown go.
pub(super) fn plain_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    // What is cut off isn't read either.
    let cut = line.char_indices().nth(STATUS_CHARACTERS * 4);
    let line = cut.map_or(line, |(at, _)| &line[..at]);
    let line = without_mark(line);
    let line = without_links(line)
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let line = line.trim();
    (!line.is_empty()).then(|| crate::command_text::words_on_a_line(line, STATUS_CHARACTERS))
}

/// Without the mark of a heading, a list or a quote before it.
fn without_mark(line: &str) -> &str {
    let after_hashes = line.trim_start_matches('#');
    let hashes = line.len() - after_hashes.len();
    if (1..=6).contains(&hashes) && after_hashes.starts_with(char::is_whitespace) {
        return after_hashes.trim_start();
    }
    if let Some(quoted) = line.strip_prefix('>') {
        return quoted.trim_start();
    }
    match line.strip_prefix(['-', '*', '+']) {
        Some(entry) if entry.starts_with(char::is_whitespace) => entry.trim_start(),
        _ => line,
    }
}

/// "[words](where)" and "![words](where)" are their words.
fn without_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let (before, from) = rest.split_at(open);
        // Another "[" begins again: the words of a link have none.
        let link = from[1..].find(['[', ']']).and_then(|close| {
            let close = close + 1;
            let after = from[close..].strip_prefix("](")?;
            let end = after.find(')')?;
            Some((&from[1..close], &after[end + 1..]))
        });
        match link {
            Some((words, after)) => {
                out.push_str(before.strip_suffix('!').unwrap_or(before));
                out.push_str(words);
                rest = after;
            }
            None => {
                out.push_str(before);
                out.push('[');
                rest = &from[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

const GITHUB: &str = "https://github.com/";

/// "https://github.com/owner/name/pull/" of a pull request's address, if it is one, and its number.
fn pull_address(text: &str) -> Option<(&str, u64)> {
    let rest = text.strip_prefix(GITHUB)?;
    let is_name = |part: &str| {
        let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        (1..=100).contains(&part.len()) && part.chars().all(ok) && !matches!(part, "." | "..")
    };
    let (owner, after) = rest.split_once('/')?;
    let (name, after) = after.split_once('/')?;
    let after = after.strip_prefix("pull/")?;
    if !is_name(owner) || !is_name(name) {
        return None;
    }
    let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let number = after[..digits].parse().ok().filter(|n| *n > 0)?;
    let base = text.len() - after.len();
    Some((&text[..base], number))
}

/// The pull requests an agent's words name: addresses first, then "PR #110", "#110" and "PR 110".
fn named_pulls(text: &str) -> Vec<Pull> {
    let mut found: Vec<Pull> = Vec::new();
    for (at, _) in text.match_indices(GITHUB) {
        if found.len() == MOST_PULLS {
            return found;
        }
        if let Some((base, number)) = pull_address(&text[at..])
            && !found.iter().any(|pull| pull.number == number)
        {
            found.push(Pull {
                number,
                url: Some(format!("{base}{number}")),
                state: None,
            });
        }
    }
    let words = text.split(|c: char| c.is_whitespace() || matches!(c, '(' | '['));
    let mut was_pr = false;
    for word in words.filter(|word| !word.is_empty()) {
        let bare = word.strip_prefix("PRs").or(word.strip_prefix("PR"));
        let is_pr = bare == Some("");
        let digits = match bare.unwrap_or(word).strip_prefix('#') {
            Some(digits) => Some(digits),
            None => was_pr.then_some(word),
        };
        was_pr = is_pr;
        if found.len() == MOST_PULLS {
            break;
        }
        let number = digits.and_then(|digits| {
            let end = digits.len()
                - digits
                    .trim_start_matches(|c: char| c.is_ascii_digit())
                    .len();
            let ends = !digits[end..].starts_with(|c: char| c.is_alphanumeric() || c == '_');
            let number = digits[..end].parse::<u64>().ok();
            number.filter(|n| ends && end <= 6 && *n > 0)
        });
        if let Some(number) = number
            && !found.iter().any(|pull| pull.number == number)
        {
            found.push(Pull {
                number,
                url: None,
                state: None,
            });
        }
    }
    found
}

/// A thread's own pull request, then those that what it said names.
fn pulls<'a>(own: Option<&PullRequest>, said: impl Iterator<Item = &'a str>) -> Vec<Pull> {
    let mut pulls: Vec<Pull> = own
        .map(|pr| Pull {
            number: pr.number,
            url: Some(pr.url.clone()),
            state: Some(pr.state),
        })
        .into_iter()
        .collect();
    let base = own.and_then(|pr| Some(pull_address(&pr.url)?.0));
    for mut pull in said.flat_map(named_pulls) {
        if pulls.iter().all(|there| there.number != pull.number) {
            // In the same repository, so far as anybody can tell.
            pull.url = (pull.url).or_else(|| base.map(|base| format!("{base}{}", pull.number)));
            pulls.push(pull);
        }
    }
    pulls.truncate(MOST_PULLS);
    pulls
}

/// The second line of a row: the first of these there is.
fn status(thread: &Thread, group: Group, word: Option<&Word>) -> String {
    // (The coordinator's chat may be another one by now, without its reports, or was never told.)
    let glance = &thread.glance;
    let said = || {
        let reported = word.and_then(|word| word.said.as_deref());
        let all = [reported, glance.reported.as_deref(), glance.said.as_deref()];
        all.into_iter().flatten().find_map(plain_line)
    };
    let on_a_line = |text: &str| crate::command_text::words_on_a_line(text, STATUS_CHARACTERS);
    match (group, thread.status) {
        (Group::NeedsYou, ThreadStatus::Error) if thread.limit.is_some() => {
            "Stopped at its usage limit".into()
        }
        (Group::NeedsYou, ThreadStatus::Error) => "Stopped with an error".into(),
        (Group::NeedsYou, _) => match (&thread.handover, word.and_then(|w| w.wants.as_deref())) {
            (Some(what), _) => format!("Needs you in the browser · {}", on_a_line(what)),
            (None, Some(wants)) => format!("Needs you · {wants}"),
            (None, None) => "Needs you".into(),
        },
        (Group::Resolved, _) => match (&thread.pull_request, thread.glance.resolved_by) {
            (Some(pr), _) if pr.state == PullRequestState::Merged => {
                format!("Resolved · PR #{} merged", pr.number)
            }
            (_, Some(ResolvedBy::Itself)) => "Resolved · Marked done".into(),
            (_, Some(ResolvedBy::Coordinator)) => "Resolved · By the coordinator".into(),
            (_, None) => "Resolved".into(),
        },
        (Group::Working, state) => {
            let doing = thread.doing.as_ref();
            if let Some(doing) = doing.and_then(|doing| plain_line(&doing.text)) {
                return doing;
            }
            if state != ThreadStatus::Running {
                if thread.limit.is_some() {
                    return "Goes on when its limit resets".into();
                }
                if let Some(what) = thread.waiting_on.first() {
                    return format!("Waiting for {}", on_a_line(what));
                }
            }
            "Working…".into()
        }
        _ if !thread.is_started() => "Draft".into(),
        _ => said().unwrap_or_else(|| "Asleep · a message wakes it".into()),
    }
}

/// How the person has the list.
#[derive(Clone, Debug)]
pub(super) struct Look {
    pub query: Query,
    pub filter: Filter,
    pub folded: HashSet<Group>,
    /// They folded or unfolded Resolved themselves.
    pub chose_resolved: bool,
    /// Those they asked to see all of.
    pub whole: HashSet<Group>,
    /// Threads in which the engine found the words among what they were told.
    pub told: HashSet<ThreadId>,
    /// There are artifacts for the shelf.
    pub has_shelf: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            query: Query::default(),
            filter: Filter::Everything,
            folded: HashSet::from([Group::Resolved]),
            chose_resolved: false,
            whole: HashSet::new(),
            told: HashSet::new(),
            has_shelf: false,
        }
    }
}

/// What a search looks through, for each thread: as it was read last, and folded.
pub(super) type Index = HashMap<ThreadId, (String, String)>;

/// What the list is made from.
pub(super) struct Read<'a> {
    threads: Vec<(Group, &'a Thread)>,
    unread: &'a HashSet<ThreadId>,
    words: &'a HashMap<ThreadId, Word>,
    /// How many artifacts each thread made.
    made: &'a HashMap<ThreadId, usize>,
    alerts: &'a HashMap<ThreadId, Vec<crate::workspace::thread_safety::Alert>>,
    look: &'a Look,
}

impl<'a> Read<'a> {
    /// Those that wait for the person, however the list is looked at.
    pub fn waiting(&self) -> Vec<ThreadId> {
        let waiting = self.threads.iter().filter(|(g, _)| *g == Group::NeedsYou);
        waiting.map(|(_, thread)| thread.id.clone()).collect()
    }

    pub fn new(
        threads: impl Iterator<Item = &'a Thread>,
        unread: &'a HashSet<ThreadId>,
        words: &'a HashMap<ThreadId, Word>,
        made: &'a HashMap<ThreadId, usize>,
        alerts: &'a HashMap<ThreadId, Vec<crate::workspace::thread_safety::Alert>>,
        look: &'a Look,
    ) -> Self {
        let mut threads: Vec<(Group, &Thread)> = threads
            .filter(|t| is_listed(t))
            .map(|t| {
                let group = Group::of(t, unread.contains(&t.id), words.get(&t.id));
                (group, t)
            })
            .collect();
        // What changed last comes first.
        threads.sort_by(|(a, x), (b, y)| {
            let newest = y.updated_at_ms.cmp(&x.updated_at_ms);
            a.cmp(b)
                .then(newest)
                .then_with(|| x.title.cmp(&y.title))
                .then_with(|| x.id.0.cmp(&y.id.0))
        });
        Self {
            threads,
            unread,
            words,
            made,
            alerts,
            look,
        }
    }

    /// Its latest report, or the last it said.
    fn report_of(&self, thread: &'a Thread) -> Option<&'a str> {
        let word = self.words.get(&thread.id);
        let glance = &thread.glance;
        (word.and_then(|word| word.said.as_deref()))
            .or(glance.reported.as_deref())
            .or(glance.said.as_deref())
    }

    fn pulls_of(&self, thread: &'a Thread) -> Vec<Pull> {
        // (What it reported may be older than what it said last.)
        let texts = [self.report_of(thread), thread.glance.said.as_deref()];
        pulls(thread.pull_request.as_ref(), texts.into_iter().flatten())
    }

    fn keeps(&self, thread: &'a Thread) -> bool {
        match &self.look.filter {
            Filter::Everything => true,
            Filter::Unread => self.unread.contains(&thread.id),
            Filter::PullRequest => !self.pulls_of(thread).is_empty(),
            Filter::Artifact => self.made.contains_key(&thread.id),
            Filter::Agent(harness) => thread.harness.as_str() == harness,
        }
    }

    fn line(&self, group: Group, thread: &'a Thread) -> Line {
        // An unsent draft names a new thread until it has a real title.
        let title = match thread.draft_text() {
            Some(draft) if !thread.is_started() && thread.title == "New thread" => {
                draft.trim().lines().next().unwrap_or(draft)
            }
            _ => thread.title.as_str(),
        };
        Line {
            id: thread.id.clone(),
            number: thread.number().map(|n| format!("t{n}")),
            title: crate::command_text::words_on_a_line(title.trim(), TITLE_CHARACTERS),
            harness: thread.harness.as_str().to_owned(),
            group,
            status: status(thread, group, self.words.get(&thread.id)),
            unread: self.unread.contains(&thread.id),
            changed_at_ms: thread.updated_at_ms,
            since_ms: match (thread.status, thread.glance.turn_began_ms) {
                (ThreadStatus::Running | ThreadStatus::WaitingApproval, Some(began)) => began,
                _ => thread.updated_at_ms,
            },
            pulls: self.pulls_of(thread),
            branch: match &thread.workspace {
                ThreadWorkspace::Worktree { branch, .. } => Some(
                    crate::command_text::words_on_a_line(branch, BRANCH_CHARACTERS),
                ),
                _ => None,
            },
            artifacts: self.made.get(&thread.id).copied().unwrap_or(0),
            alerts: self.alerts.get(&thread.id).cloned().unwrap_or_default(),
        }
    }

    /// Everything a search looks through.
    fn searched(&self, line: &Line, thread: &'a Thread) -> String {
        let report: String = (self.report_of(thread).unwrap_or_default().chars())
            .take(REPORT_CHARACTERS)
            .collect();
        let agent = crate::workspace::harness_name(&thread.harness);
        let mut text = format!(
            "{} · {}\n{agent}\n{}\n{report}\n{}\n",
            line.number.as_deref().unwrap_or_default(),
            line.title,
            line.status,
            line.branch.as_deref().unwrap_or_default(),
        );
        for pull in &line.pulls {
            text.push_str(&format!("#{} ", pull.number));
        }
        for alert in &line.alerts {
            text.push_str(&format!("{}\n", alert.words()));
        }
        text
    }

    pub fn rows(&self, index: &mut Index) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.threads.len() + 8);
        if self.look.has_shelf {
            rows.push(Row::Shelf);
        }
        if !self.look.query.is_empty() {
            let found = self.found(index);
            if !found.is_empty() {
                rows.push(Row::Matches(found.len()));
                rows.extend(found.into_iter().map(|line| Row::Thread(Box::new(line))));
            } else if rows.is_empty() {
                // (Only artifacts match: the shelf says so.)
                rows.push(Row::NoMatch(self.look.query.typed.clone()));
            }
            return rows;
        }
        if self.threads.is_empty() {
            rows.push(Row::Empty);
            return rows;
        }
        let before = rows.len();
        self.under_headings(|_| true, &mut rows);
        if rows.len() == before {
            rows.push(Row::NoFiltered);
        }
        rows
    }

    /// Every group in one list, Resolved too.
    fn found(&self, index: &mut Index) -> Vec<Line> {
        let mut found = Vec::new();
        for (group, thread) in &self.threads {
            if !self.keeps(thread) {
                continue;
            }
            let line = self.line(*group, thread);
            let text = self.searched(&line, thread);
            // Most stay as they were from one key to the next.
            let read = index.entry(thread.id.clone()).or_default();
            if read.0 != text {
                *read = (text.clone(), fold(&text));
            }
            if self.look.query.finds(&read.1) || self.look.told.contains(&thread.id) {
                found.push(line);
            }
        }
        let there: HashSet<&ThreadId> = self.threads.iter().map(|(_, t)| &t.id).collect();
        index.retain(|id, _| there.contains(id));
        found.sort_by(|a, b| {
            let newest = b.changed_at_ms.cmp(&a.changed_at_ms);
            newest.then_with(|| a.title.cmp(&b.title))
        });
        found
    }

    /// How many a heading speaks for.
    fn count(&self, group: Group) -> usize {
        let of = self.threads.iter().filter(|(g, _)| *g == group);
        of.filter(|(_, t)| self.keeps(t)).count()
    }

    /// Resolved is folded from the start, but not where it is all there is, or a filter looks through it.
    pub fn is_folded(&self, group: Group) -> bool {
        if !self.look.folded.contains(&group) {
            return false;
        }
        if group != Group::Resolved || self.look.chose_resolved {
            return true;
        }
        let is_alone = self.threads.iter().all(|(g, _)| *g == Group::Resolved);
        self.look.filter == Filter::Everything && !is_alone
    }

    fn under_headings(&self, wanted: impl Fn(&Thread) -> bool, rows: &mut Vec<Row>) {
        for group in Group::ALL {
            let of = self.threads.iter().filter(|(g, _)| *g == group);
            let all: Vec<&Thread> = of.map(|(_, t)| *t).filter(|t| self.keeps(t)).collect();
            let shown: Vec<&Thread> = all.iter().filter(|t| wanted(t)).copied().collect();
            if shown.is_empty() {
                continue;
            }
            let is_folded = self.is_folded(group);
            rows.push(Row::Heading {
                group,
                count: all.len(),
                is_folded,
            });
            if is_folded {
                continue;
            }
            // "Show more" never stands for a single thread.
            let is_short = self.look.filter == Filter::Everything
                && group.is_quiet()
                && !self.look.whole.contains(&group)
                && shown.len() > SHORT + 1;
            let first = if is_short { SHORT } else { shown.len() };
            let lines = shown[..first].iter().map(|t| self.line(group, t));
            rows.extend(lines.map(|line| Row::Thread(Box::new(line))));
            if is_short {
                rows.push(Row::More {
                    group,
                    hidden: shown.len() - first,
                });
            }
        }
    }

    /// While the pointer is over the list, all of `before` stays where it stands, or a press would get the wrong thread: only words and marks
    /// change, and what hangs under a row stays. What is new comes below.
    pub fn held(&self, before: &[Row]) -> Vec<Row> {
        let mut left: HashMap<&ThreadId, (Group, &Thread)> = self
            .threads
            .iter()
            .map(|(g, t)| (&t.id, (*g, *t)))
            .collect();
        // Those that aren't listed because of a fold or "Show more" are no news.
        let mut out_of_sight: HashMap<Group, bool> = HashMap::new();
        for row in before {
            match row {
                Row::Heading {
                    group, is_folded, ..
                } => _ = out_of_sight.insert(*group, *is_folded),
                Row::More { group, .. } => _ = out_of_sight.insert(*group, true),
                _ => {}
            }
        }
        let is_search = !self.look.query.is_empty();
        let mut rows = Vec::with_capacity(before.len());
        for row in before {
            rows.push(match row {
                Row::Thread(line) => match left.remove(&line.id) {
                    Some((group, thread)) => {
                        let new = self.line(group, thread);
                        // (Its state may change, never where a press on it leads.)
                        let leads = |line: &Line| -> Vec<(u64, Option<String>)> {
                            let pulls = line.pulls.iter();
                            pulls.map(|pull| (pull.number, pull.url.clone())).collect()
                        };
                        let same = leads(&new) == leads(line);
                        Row::Thread(Box::new(Line {
                            pulls: if same { new.pulls } else { line.pulls.clone() },
                            branch: line.branch.clone(),
                            artifacts: line.artifacts,
                            ..new
                        }))
                    }
                    None => Row::Gone,
                },
                Row::Heading {
                    group, is_folded, ..
                } => Row::Heading {
                    group: *group,
                    count: self.count(*group),
                    is_folded: *is_folded,
                },
                other => other.clone(),
            });
        }
        // (Which are looked for again when the pointer goes.)
        if is_search {
            return rows;
        }
        // Below, nothing has to keep its place.
        let is_over = |row: Option<&Row>| match row {
            Some(Row::Gone | Row::Empty | Row::NoFiltered) => true,
            Some(Row::Heading { count, .. }) => *count == 0,
            _ => false,
        };
        while is_over(rows.last()) {
            rows.pop();
        }
        let group_of: HashMap<&ThreadId, Group> =
            self.threads.iter().map(|(g, t)| (&t.id, *g)).collect();
        let is_new = |t: &Thread| {
            left.contains_key(&t.id) && out_of_sight.get(&group_of[&t.id]) != Some(&true)
        };
        let mut new = Vec::new();
        self.under_headings(is_new, &mut new);
        // It goes on under the heading it already has.
        let last = rows.iter().rev().find_map(|row| match row {
            Row::Heading { group, .. } => Some(*group),
            _ => None,
        });
        if let (Some(last), Some(Row::Heading { group, .. })) = (last, new.first())
            && last == *group
        {
            new.remove(0);
        }
        rows.extend(new);
        let is_listed = |row: &Row| matches!(row, Row::Thread(_) | Row::Heading { .. } | Row::Gone);
        if !rows.iter().any(is_listed) {
            rows.push(match self.threads.is_empty() {
                true => Row::Empty,
                false => Row::NoFiltered,
            });
        }
        rows
    }
}

/// The cards in the coordinator's chat, the latest of each thread counting.
pub(super) fn words(state: &ThreadState) -> HashMap<ThreadId, Word> {
    let mut words: HashMap<ThreadId, Word> = HashMap::new();
    let Some(model) = state.model.as_ref() else {
        return words;
    };
    for item in &model.items {
        let ItemBody::Card { card, .. } = &item.body else {
            continue;
        };
        if let Some(asks) = Asks::of(item) {
            let word = words.entry(asks.thread).or_default();
            if asks.answer.is_none() {
                word.wants = Some(wanted(&asks.wants));
            }
            continue;
        }
        let (thread, said) = match CardKind::deserialize(&card["kind"]) {
            Ok(CardKind::Report {
                thread: Some(thread),
                text,
                ..
            }) => (thread, text),
            Ok(CardKind::Ended {
                thread: Some(thread),
                text,
                how,
                ..
            }) => {
                let is_empty = text.trim().is_empty();
                (thread, if is_empty { how } else { text })
            }
            _ => continue,
        };
        let thread = ThreadId(uuid::Uuid::from(thread).to_string());
        let said: String = said.chars().take(REPORT_CHARACTERS).collect();
        words.entry(thread).or_default().said = (!said.trim().is_empty()).then_some(said);
    }
    words
}

/// The question itself, or what it would like to do. A secret is only spoken of in the thread.
fn wanted(wants: &Wants) -> String {
    let own = match wants {
        Wants::Question(question) if question.is_secret => None,
        Wants::Question(question) => plain_line(&question.text),
        Wants::Permission { tool, kind, .. } if !matches!(kind.as_str(), "plan" | "secret") => {
            let line = tool.lines().find(|line| !line.trim().is_empty());
            line.map(|line| crate::command_text::words_on_a_line(line.trim(), STATUS_CHARACTERS))
        }
        Wants::Permission { .. } => None,
    };
    own.unwrap_or_else(|| wants.words().into())
}

/// How long ago, in the fewest letters: "now", "5m", "3h", then the day, the date, the month.
pub(crate) fn ago(at_ms: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::TimeZone as _;
    let seconds = (now.timestamp_millis().saturating_sub(at_ms)) / 1_000;
    let Some(at) = chrono::Local.timestamp_millis_opt(at_ms).single() else {
        return String::new();
    };
    const DAY: i64 = 86_400;
    match seconds {
        ..60 => "now".into(),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..DAY => format!("{}h", seconds / 3_600),
        _ if seconds < 6 * DAY => at.format("%a").to_string(),
        _ if seconds < 365 * DAY => at.format("%-d %b").to_string(),
        _ => at.format("%b %Y").to_string(),
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
