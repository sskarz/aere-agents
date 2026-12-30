// Changed for Aere Agents: new here.
//! What the person is told of a deletion: the question before it, the sheet of a whole project, and the line with Undo. The words are those of
//! the Mac app.

use crate::command_text::words_on_a_line;
use crate::store::deleting::Going;
use loft_protocol::{HarnessId, Loses, Takes, UnsavedCopy};
use std::collections::HashSet;

/// So much of a title there is room for in a question, on the line with Undo, and there if more is said.
const IN_QUESTION: usize = 60;
const ON_LINE: usize = 48;
const ON_FULL_LINE: usize = 32;

/// What is deleted, as the person knows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Called {
    /// A chat outside projects.
    Chat {
        title: String,
        agent: String,
    },
    /// A project's thread.
    Thread {
        number: Option<u32>,
        agent: String,
    },
    Coordinator {
        agent: String,
    },
    Project {
        name: String,
    },
}

impl Called {
    fn agent(&self) -> &str {
        match self {
            Self::Chat { agent, .. } | Self::Thread { agent, .. } | Self::Coordinator { agent } => {
                agent
            }
            Self::Project { .. } => "",
        }
    }
}

/// "A", "A and B", "A, B and C".
pub fn all_of(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

fn names(agents: &[HarnessId]) -> Vec<String> {
    let mut names: Vec<_> = (agents.iter())
        .map(|agent| super::super::harness_name(agent).to_owned())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn some(count: u32, one: &str, more: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        n => format!("{n} {more}"),
    }
}

/// "Codex keeps its own copy."
fn own_copies(keepers: &[HarnessId]) -> Option<String> {
    let names = names(keepers);
    match names.len() {
        0 => None,
        1 => Some(format!("{} keeps its own copy.", names[0])),
        _ => Some(format!("{} keep their own copies.", all_of(&names))),
    }
}

/// "Codex deletes its own copy too."
fn deletes_too(agents: &[String], is_one: bool, copies_kept: u32) -> Option<String> {
    // (Beside "1 copy kept", which is one of the project, it isn't called that.)
    let (one, more) = match copies_kept {
        0 => ("copy", "copies"),
        _ => ("chat", "chats"),
    };
    match agents {
        [] => None,
        [agent] => {
            let what = if is_one { one } else { more };
            Some(format!("{agent} deletes its own {what} too."))
        }
        _ => Some(format!("{} delete their own {more} too.", all_of(agents))),
    }
}

/// What Undo couldn't bring back of one chat.
fn loss(called: &Called, loses: &Loses) -> Option<String> {
    let agent = called.agent();
    if loses.working > 0 || loses.coordinator_works {
        return Some(format!(
            "{agent} is working on it. Undo brings the chat back, but not this work."
        ));
    }
    if loses.background > 0 {
        return Some(format!(
            "{agent} still runs something in the background for it. That stops when the chat is deleted."
        ));
    }
    (loses.unsaved > 0).then(|| {
        format!(
            "{agent} has no saved session of it. Undo brings the chat back, but {agent} starts over from a summary."
        )
    })
}

/// A thread's files stay, whatever becomes of it.
fn files_kept(takes: &Takes) -> Option<String> {
    let copies = &takes.loses.copies;
    copies.first()?;
    let place = &takes.kept_in;
    let files = copies.iter().map(|copy| copy.files).sum::<u32>();
    Some(match (files, copies.iter().any(|copy| copy.has_more)) {
        (0, _) => format!("Its copy of the project is kept in {place}."),
        (1, false) => format!("Its uncommitted file is kept in {place}."),
        (n, false) => format!("Its {n} uncommitted files are kept in {place}."),
        (n, true) => format!("Its uncommitted files, more than {n}, are kept in {place}."),
    })
}

/// The files in chats' own folders that go with them.
pub fn files_of<'a>(all: impl IntoIterator<Item = &'a Loses>) -> u32 {
    let go = all.into_iter().filter(|loses| !loses.has_more_files);
    go.map(|loses| loses.files).sum()
}

/// What becomes of the files in a chat's own folder.
fn its_files(takes: &Takes) -> Option<String> {
    let (loses, place) = (&takes.loses, &takes.kept_in);
    match loses.files {
        0 if loses.has_more_files => Some(format!("Its files are kept in {place}.")),
        n if loses.has_more_files => {
            Some(format!("Its files, more than {n}, are kept in {place}."))
        }
        0 => None,
        1 => Some("Its file is deleted with it.".into()),
        n => Some(format!("Its {n} files are deleted with it.")),
    }
}

/// "Delete t3? … Its artifacts stay.", for what isn't a project.
pub fn question(going: &[Going]) -> String {
    let [one] = going else {
        return question_of_several(going);
    };
    let (called, takes) = (&one.called, &one.takes);
    let mut said = Vec::new();
    said.push(match called {
        Called::Chat { title, .. } => match words_on_a_line(title.trim(), IN_QUESTION) {
            title if title.is_empty() => "Delete this chat?".to_owned(),
            title => format!("Delete “{title}”?"),
        },
        Called::Thread {
            number: Some(n), ..
        } => format!("Delete t{n}?"),
        Called::Thread { .. } => "Delete this thread?".to_owned(),
        Called::Coordinator { .. } => {
            "Start a new coordinator chat? The old one is deleted.".to_owned()
        }
        Called::Project { name } => return title_of_sheet(name),
    });
    said.extend(loss(called, &takes.loses));
    match called {
        Called::Chat { .. } => {
            said.extend(its_files(takes));
            said.extend(own_copies(&takes.keepers));
        }
        Called::Thread { .. } => {
            said.push("Its artifacts stay.".into());
            said.extend(files_kept(takes));
        }
        Called::Coordinator { .. } => said.push("The threads stay.".into()),
        Called::Project { .. } => {}
    }
    said.join(" ")
}

fn question_of_several(going: &[Going]) -> String {
    let mut said = vec![format!("Delete {} chats?", going.len())];
    let sum = |of: fn(&Loses) -> u32| going.iter().map(|one| of(&one.takes.loses)).sum::<u32>();
    match sum(|l| l.working + u32::from(l.coordinator_works)) {
        0 => {}
        1 => {
            said.push("1 is working. Undo brings the chat back, but not this work.".into());
        }
        n => said.push(format!(
            "{n} are working. Undo brings the chats back, but not this work."
        )),
    }
    match sum(|l| l.background) {
        0 => {}
        1 => said.push(
            "1 still runs something in the background. That stops when the chat is deleted.".into(),
        ),
        n => said.push(format!(
            "{n} still run something in the background. That stops when the chats are deleted."
        )),
    }
    said.extend(starts_over(sum(|l| l.unsaved)));
    match files_of(going.iter().map(|one| &one.takes.loses)) {
        0 => {}
        1 => said.push("Their file is deleted with them.".into()),
        n => said.push(format!("Their {n} files are deleted with them.")),
    }
    let kept = || (going.iter().map(|one| &one.takes)).filter(|takes| takes.loses.has_more_files);
    if let Some(first) = kept().next() {
        let (n, place) = (
            kept().map(|takes| takes.loses.files).sum::<u32>(),
            &first.kept_in,
        );
        said.push(match n {
            0 => format!("Other files are kept in {place}."),
            n => format!("More than {n} files are kept in {place}."),
        });
    }
    said.join(" ")
}

/// What is asked, and what is said after it: it is written lighter.
pub fn split(question: &str) -> (&str, &str) {
    // The last one: a title may hold a question mark itself.
    match question.rfind("? ") {
        Some(end) if !question.ends_with('?') => question.split_at(end + 2),
        _ => (question, ""),
    }
}

/// The button that says yes.
pub fn yes(going: &[Going]) -> &'static str {
    match going {
        [
            Going {
                called: Called::Coordinator { .. },
                ..
            },
        ] => "Start New Chat",
        _ => "Delete",
    }
}

/// The line with Undo: what is written, and the title in it, which is struck through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub before: String,
    pub struck: String,
    pub after: String,
}

impl Line {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            before: text.into(),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn whole(&self) -> String {
        format!("{}{}{}", self.before, self.struck, self.after)
    }
}

/// "Deleted “Fix export”. Codex keeps its own copy.", or that it goes too.
/// `files`: those that go too.
pub fn line(
    called: &[Called],
    files: u32,
    copies_kept: u32,
    keepers: &[HarnessId],
    deleters: &[HarnessId],
) -> Line {
    let is_one = !matches!(called, [Called::Project { .. }] | [_, _, ..]);
    let kept = own_copies(keepers).or_else(|| deletes_too(&names(deleters), is_one, copies_kept));
    let mut line = match called {
        [Called::Chat { title, .. }] => {
            let title = title.trim();
            let most = if kept.is_some() || files > 0 {
                ON_FULL_LINE
            } else {
                ON_LINE
            };
            match words_on_a_line(title, most) {
                title if title.is_empty() => Line::plain("Deleted the chat"),
                title => Line {
                    before: "Deleted “".into(),
                    struck: title,
                    after: "”".into(),
                },
            }
        }
        [
            Called::Thread {
                number: Some(n), ..
            },
        ] => Line::plain(format!("Deleted t{n}")),
        [Called::Thread { .. }] => Line::plain("Deleted the thread"),
        [Called::Coordinator { .. }] => Line::plain("Deleted the old coordinator chat"),
        [Called::Project { name }] => {
            Line::plain(format!("Deleted {}", words_on_a_line(name, ON_LINE)))
        }
        several => Line::plain(format!("Deleted {} chats", several.len())),
    };
    let its = if called.len() == 1 { "its " } else { "" };
    match files {
        0 => {}
        1 if called.len() > 1 => line.after.push_str(" and 1 file"),
        1 => line.after.push_str(" and its file"),
        n => line.after.push_str(&format!(" and {its}{n} files")),
    }
    if copies_kept > 0 {
        let copies = some(copies_kept, "copy", "copies");
        line.after.push_str(&format!(" · {copies} kept"));
    }
    if let Some(kept) = kept {
        line.after.push_str(&format!(". {kept}"));
    }
    line
}

/// "5.4 MB", counted as the Mac's Finder does.
pub(crate) fn size(bytes: u64) -> String {
    let scaled = |by: f64, places: usize, unit: &str| {
        let number = format!("{:.places$}", bytes as f64 / by);
        let number = match number.contains('.') {
            true => number.trim_end_matches('0').trim_end_matches('.'),
            false => &number,
        };
        format!("{number} {unit}")
    };
    match bytes {
        0 => "Zero KB".into(),
        1 => "1 byte".into(),
        2..=999 => format!("{bytes} bytes"),
        1_000..=999_499 => scaled(1e3, 0, "KB"),
        999_500..=999_949_999 => scaled(1e6, 1, "MB"),
        _ => scaled(1e9, 2, "GB"),
    }
}

/// Before a whole project goes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sheet {
    pub title: String,
    pub deletes: Vec<String>,
    pub keeps: Vec<String>,
    pub warning: Option<String>,
    /// Over the copies with changes, and one line for each.
    pub copies: Option<(String, Vec<String>)>,
    pub keep: String,
}

fn title_of_sheet(name: &str) -> String {
    format!("Delete “{}”?", words_on_a_line(name, IN_QUESTION))
}

pub fn sheet(name: &str, takes: &Takes) -> Sheet {
    let mut deletes = vec!["The coordinator chat".to_owned()];
    deletes.push(match takes.threads {
        1 => "1 thread and its chat".into(),
        n => format!("{n} threads and their chats"),
    });
    if takes.artifacts > 0 {
        let artifacts = some(takes.artifacts, "artifact", "artifacts");
        deletes.push(format!("{artifacts} ({})", size(takes.artifact_bytes)));
    }
    if takes.notes > 0 {
        deletes.push(format!(
            "Its memory ({})",
            some(takes.notes, "note", "notes")
        ));
    }
    // (No agent has them any more, and their keys go too.)
    // (An older engine counts only those that moved.)
    let tools = takes.tools.max(takes.moved_tools);
    if tools > 0 {
        let all = match tools {
            1 => "Its 1 tool and that tool's keys".to_owned(),
            n => format!("Its {n} tools and their keys"),
        };
        deletes.push(match takes.moved_tools {
            0 => all,
            moved if moved == tools => format!("{all}, moved here from your agents"),
            moved => format!("{all}, {moved} of them moved here from your agents"),
        });
    }
    if takes.skills > 0 {
        deletes.push(format!("Its {}", some(takes.skills, "skill", "skills")));
    }
    if takes.tools_unread {
        deletes.push("Its tools, which can’t be read".into());
    }
    if takes.automations > 0 {
        let automations = some(takes.automations, "automation", "automations");
        deletes.push(format!("Its {automations}"));
    }
    deletes.push(match takes.allowed {
        0 => "Its reports".into(),
        1 => "Its reports and the 1 thing threads may do without asking".into(),
        n => format!("Its reports and the {n} things threads may do without asking"),
    });
    let mut keeps = vec![
        "Your folders and everything in them".to_owned(),
        // (With its copy one goes whose work is in the project already.)
        "Branches the threads made (aere/…) in your repos that aren't merged yet".into(),
    ];
    let own = names(&takes.keepers).into_iter();
    keeps.extend(own.map(|agent| format!("{agent}’s own copies of its chats")));
    let copies = (!takes.loses.copies.is_empty()).then(|| {
        let copies = &takes.loses.copies;
        // (One that works in several folders can have several.)
        let threads: HashSet<_> = copies.iter().map(|copy| &copy.thread_id).collect();
        let heading = match (threads.len(), copies.len()) {
            (1, 1) => "1 thread's copy has changes that aren't committed:".to_owned(),
            (1, _) => "1 thread's copies have changes that aren't committed:".to_owned(),
            (n, _) => format!("{n} threads' copies have changes that aren't committed:"),
        };
        (heading, takes.loses.copies.iter().map(copy).collect())
    });
    Sheet {
        title: title_of_sheet(name),
        deletes,
        keeps,
        warning: warning(&takes.loses),
        copies,
        keep: format!("Keep these copies (moved to {})", takes.kept_in),
    }
}

/// "t3 · Fix export · 4 files"
fn copy(copy: &UnsavedCopy) -> String {
    let number = copy.number.map(|n| format!("t{n}"));
    let title = Some(words_on_a_line(&copy.title, ON_LINE)).filter(|t| !t.is_empty());
    let part = copy
        .part
        .as_ref()
        .map(|part| words_on_a_line(part, ON_LINE));
    let more = if copy.has_more { "more than " } else { "" };
    let files = (copy.files > 0).then(|| format!("{more}{}", some(copy.files, "file", "files")));
    let always = copy.always_kept.then(|| "always kept".to_owned());
    let parts: Vec<_> = [number, title, part, files, always]
        .into_iter()
        .flatten()
        .collect();
    parts.join(" · ")
}

fn starts_over(chats: u32) -> Option<String> {
    match chats {
        0 => None,
        1 => Some(
            "1 chat's agent has no saved session: after Undo it starts over from a summary.".into(),
        ),
        n => Some(format!(
            "{n} chats' agents have no saved session: after Undo they start over from a summary."
        )),
    }
}

fn warning(loses: &Loses) -> Option<String> {
    let who = match (loses.coordinator_works, loses.working + loses.background) {
        (false, 0) => None,
        (true, 0) => Some("The coordinator is working. It'll be stopped.".to_owned()),
        (false, 1) => Some("1 thread is working. It'll be stopped.".to_owned()),
        (false, n) => Some(format!("{n} threads are working. They'll be stopped.")),
        (true, n) => Some(format!(
            "The coordinator and {} are working. They'll be stopped.",
            some(n, "thread", "threads")
        )),
    };
    let said: Vec<_> = [who, starts_over(loses.unsaved)]
        .into_iter()
        .flatten()
        .collect();
    (!said.is_empty()).then(|| said.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::{Doomed, ThreadId};

    fn going(called: Called, takes: Takes) -> Going {
        let thread_id = ThreadId::new();
        Going::of(Doomed::Thread { thread_id }, called, takes)
    }

    fn chat(title: &str) -> Called {
        Called::Chat {
            title: title.into(),
            agent: "Codex".into(),
        }
    }

    fn thread() -> Called {
        Called::Thread {
            number: Some(3),
            agent: "Codex".into(),
        }
    }

    fn loses(loses: Loses) -> Takes {
        Takes {
            loses,
            kept_in: "~/.aere/kept".into(),
            ..Takes::default()
        }
    }

    fn copy_of(number: u32, title: &str, files: u32) -> UnsavedCopy {
        UnsavedCopy {
            thread_id: ThreadId::new(),
            number: Some(number),
            title: title.into(),
            path: "/x".into(),
            files,
            ..UnsavedCopy::default()
        }
    }

    #[test]
    fn a_question_says_what_undo_cant_bring_back() {
        let working = Loses {
            working: 1,
            ..Loses::default()
        };
        let mut takes = loses(working.clone());
        takes.keepers = vec![HarnessId("codex".into())];
        assert_eq!(
            question(&[going(chat("Is it so? Yes"), takes)]),
            "Delete “Is it so? Yes”? Codex is working on it. Undo brings the chat back, but not this work. Codex keeps its own copy."
        );
        let mut takes = loses(Loses {
            unsaved: 1,
            ..Loses::default()
        });
        takes.loses.copies = vec![copy_of(3, "Fix it", 2)];
        let asked = question(&[going(thread(), takes)]);
        assert_eq!(
            asked,
            "Delete t3? Codex has no saved session of it. Undo brings the chat back, but Codex starts over from a summary. Its \
             artifacts stay. Its 2 uncommitted files are kept in ~/.aere/kept."
        );
        assert_eq!(split(&asked).0, "Delete t3? ");
        let coordinator = Called::Coordinator {
            agent: "Codex".into(),
        };
        let one = [going(coordinator, loses(working.clone()))];
        assert_eq!(
            question(&one),
            "Start a new coordinator chat? The old one is deleted. Codex is working on it. Undo brings the chat back, but not \
             this work. The threads stay."
        );
        assert_eq!(yes(&one), "Start New Chat");
        let two = [
            going(chat("a"), loses(working)),
            going(chat("b"), Takes::default()),
        ];
        assert_eq!(
            question(&two),
            "Delete 2 chats? 1 is working. Undo brings the chat back, but not this work."
        );
        assert_eq!(yes(&two), "Delete");
        // A title that asks something itself.
        let asked = "Delete “Is it so? Yes”? Codex is working on it.";
        assert_eq!(split(asked).0, "Delete “Is it so? Yes”? ");
        assert_eq!(split("Delete “a”?"), ("Delete “a”?", ""));
    }

    #[test]
    fn the_line_says_what_went_and_what_stays() {
        let codex = [HarnessId("codex".into())];
        let whole = |called: &[Called], copies, keepers: &[_]| {
            line(called, 0, copies, keepers, &[]).whole()
        };
        assert_eq!(whole(&[chat("Fix export")], 0, &[]), "Deleted “Fix export”");
        assert_eq!(
            line(&[chat("Fix export")], 0, 0, &[], &[]).struck,
            "Fix export"
        );
        assert_eq!(
            whole(&[chat("Fix export")], 0, &codex),
            "Deleted “Fix export”. Codex keeps its own copy."
        );
        assert_eq!(whole(&[chat(" \n")], 0, &[]), "Deleted the chat");
        assert_eq!(whole(&[thread()], 1, &[]), "Deleted t3 · 1 copy kept");
        let garden = Called::Project {
            name: "Garden".into(),
        };
        assert_eq!(whole(&[garden], 2, &[]), "Deleted Garden · 2 copies kept");
        assert_eq!(whole(&[chat("a"), chat("b")], 0, &[]), "Deleted 2 chats");
        let long = whole(&[chat(&"word ".repeat(40))], 0, &[]);
        assert!(long.chars().count() < 65, "{long}");
    }

    #[test]
    fn the_line_says_that_the_agents_own_goes_too() {
        let [codex, opencode] = ["codex", "opencode"].map(|id| HarnessId(id.into()));
        let one = [codex.clone()];
        let whole = |called: &[Called], copies, deleters: &[_]| {
            line(called, 0, copies, &[], deleters).whole()
        };
        assert_eq!(
            whole(&[chat("Fix export")], 0, &one),
            "Deleted “Fix export”. Codex deletes its own copy too."
        );
        assert_eq!(
            whole(&[chat("Fix export")], 0, &[opencode, codex.clone()]),
            "Deleted “Fix export”. Codex and OpenCode delete their own copies too."
        );
        assert_eq!(
            whole(&[chat("a"), chat("b")], 0, &one),
            "Deleted 2 chats. Codex deletes its own copies too."
        );
        let garden = Called::Project {
            name: "Garden".into(),
        };
        assert_eq!(
            whole(&[garden], 0, &one),
            "Deleted Garden. Codex deletes its own copies too."
        );
        // The project's copy is another one.
        assert_eq!(
            whole(&[thread()], 1, &one),
            "Deleted t3 · 1 copy kept. Codex deletes its own chat too."
        );
        // What stays is what counts.
        let both = line(&[chat("a")], 0, 0, &one, &one).whole();
        assert_eq!(both, "Deleted “a”. Codex keeps its own copy.");
    }

    #[test]
    fn files_that_go_with_a_chat_are_counted() {
        let files = |files, has_more_files| {
            loses(Loses {
                files,
                has_more_files,
                ..Loses::default()
            })
        };
        let codex = [HarnessId("codex".into())];
        let mut takes = files(3, false);
        takes.keepers = codex.to_vec();
        let one = going(chat("Fix export"), takes);
        assert_eq!(
            question(std::slice::from_ref(&one)),
            "Delete “Fix export”? Its 3 files are deleted with it. Codex keeps its own copy."
        );
        let asked = |of| question(&[going(chat("a"), of)]);
        assert_eq!(
            asked(files(1, false)),
            "Delete “a”? Its file is deleted with it."
        );
        let mut many = files(50_000, true);
        many.kept_in = "~/.aere/kept".into();
        assert_eq!(
            asked(many.clone()),
            "Delete “a”? Its files, more than 50000, are kept in ~/.aere/kept."
        );
        many.loses.files = 0;
        assert_eq!(
            asked(many.clone()),
            "Delete “a”? Its files are kept in ~/.aere/kept."
        );
        many.loses.files = 50_000;
        assert_eq!(files_of([&many.loses, &files(2, false).loses]), 2);
        let some = [going(chat("a"), many), going(chat("b"), files(2, false))];
        assert_eq!(
            question(&some),
            "Delete 2 chats? Their 2 files are deleted with them. More than 50000 files are \
             kept in ~/.aere/kept."
        );
        let two = [one, going(chat("b"), files(1, false))];
        assert_eq!(
            question(&two),
            "Delete 2 chats? Their 4 files are deleted with them."
        );
        let whole =
            |called: &[Called], files, keepers: &[_]| line(called, files, 0, keepers, &[]).whole();
        let fix = [chat("Fix export")];
        assert_eq!(whole(&fix, 1, &[]), "Deleted “Fix export” and its file");
        assert_eq!(
            whole(&fix, 3, &codex),
            "Deleted “Fix export” and its 3 files. Codex keeps its own copy."
        );
        assert_eq!(
            line(&fix, 3, 0, &[], &codex).whole(),
            "Deleted “Fix export” and its 3 files. Codex deletes its own copy too."
        );
        let both = [chat("a"), chat("b")];
        assert_eq!(whole(&both, 1, &[]), "Deleted 2 chats and 1 file");
        assert_eq!(whole(&both, 4, &[]), "Deleted 2 chats and 4 files");
    }

    #[test]
    fn the_sheet_counts_what_goes() {
        let takes = Takes {
            has_coordinator: true,
            threads: 6,
            artifacts: 14,
            artifact_bytes: 5_400_000,
            notes: 1,
            tools: 3,
            skills: 1,
            moved_tools: 2,
            tools_unread: false,
            automations: 2,
            allowed: 3,
            keepers: vec![HarnessId("codex".into())],
            kept_in: "~/.aere/kept".into(),
            loses: Loses {
                working: 2,
                coordinator_works: true,
                unsaved: 1,
                copies: vec![copy_of(3, "Fix export", 4), copy_of(5, "", 1)],
                ..Loses::default()
            },
        };
        let sheet = sheet("Garden", &takes);
        assert_eq!(sheet.title, "Delete “Garden”?");
        assert_eq!(
            sheet.deletes,
            [
                "The coordinator chat",
                "6 threads and their chats",
                "14 artifacts (5.4 MB)",
                "Its memory (1 note)",
                "Its 3 tools and their keys, 2 of them moved here from your agents",
                "Its 1 skill",
                "Its 2 automations",
                "Its reports and the 3 things threads may do without asking",
            ]
        );
        assert_eq!(
            sheet.keeps,
            [
                "Your folders and everything in them",
                "Branches the threads made (aere/…) in your repos that aren't merged yet",
                "Codex’s own copies of its chats",
            ]
        );
        assert_eq!(
            sheet.warning.unwrap(),
            "The coordinator and 2 threads are working. They'll be stopped. 1 chat's agent has no saved session: after Undo it \
             starts over from a summary."
        );
        let (heading, copies) = sheet.copies.unwrap();
        assert_eq!(
            heading,
            "2 threads' copies have changes that aren't committed:"
        );
        assert_eq!(copies, ["t3 · Fix export · 4 files", "t5 · 1 file"]);
        assert_eq!(sheet.keep, "Keep these copies (moved to ~/.aere/kept)");
    }

    #[test]
    fn a_thread_in_several_folders_has_several_copies() {
        let app = UnsavedCopy {
            part: Some("app".into()),
            ..copy_of(3, "Fix export", 4)
        };
        let beside = UnsavedCopy {
            part: None,
            files: 1,
            always_kept: true,
            ..app.clone()
        };
        let takes = Takes {
            kept_in: "~/.aere/kept".into(),
            loses: Loses {
                copies: vec![app, beside],
                ..Loses::default()
            },
            ..Takes::default()
        };
        let (heading, copies) = sheet("Garden", &takes).copies.unwrap();
        assert_eq!(
            heading,
            "1 thread's copies have changes that aren't committed:"
        );
        assert_eq!(
            copies,
            [
                "t3 · Fix export · app · 4 files",
                "t3 · Fix export · 1 file · always kept"
            ]
        );
        assert_eq!(
            files_kept(&takes).unwrap(),
            "Its 5 uncommitted files are kept in ~/.aere/kept."
        );
    }

    #[test]
    fn sizes_read_as_in_the_macs_finder() {
        let read = [
            (0, "Zero KB"),
            (999, "999 bytes"),
            (48_200, "48 KB"),
            (999_600, "1 MB"),
            (5_400_000, "5.4 MB"),
            (12_000_000, "12 MB"),
            (1_230_000_000, "1.23 GB"),
        ];
        for (bytes, words) in read {
            assert_eq!(size(bytes), words);
        }
    }
}
