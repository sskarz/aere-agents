// Changed for Aere Agents: new here.
//! The project's threads and the pull requests on GitHub that an agent's answer names: links, each with a mark that says how it stands.
//! "t3" is one only where the project has that thread; "PR 157" where the chat's folders lead to one repository; and "#157" once GitHub
//! said that it is a pull request.
//!
//! What names something becomes a link in the answer's Markdown before it is shown ([`linked`]), with a mark of our own in front of it. The
//! mark looks up how things stand whenever it is drawn.

use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, Row, StoreEvent, ThreadState, request_in};
use crate::theme::Palette;
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast::Node,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px, rgb, svg,
};
use loft_protocol::{
    ArtifactId, ArtifactInfo, ItemBody, ItemStatus, MAX_NAMED_PULLS, NamedPull, ProjectId,
    PullRequestState, Request, Response, SeenPull, Thread, ThreadId, ThreadStatus,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use web_time::{Duration, Instant};

const NODE: &str = "named";
/// The address of a mark; what it is for follows, as [`Name::address`] writes it.
const MARK: &str = "aere-mark:";
/// In place of a mark where text is copied: nothing one can see, and no place for a line to end.
const NOTHING: &str = "\u{2060}";
/// So many are drawn in one paragraph, list or table.
const MOST: usize = 40;
/// How long one that is open is taken to be that. The engine has the same idea of it (`named_pulls.rs` there).
const OPEN_FOR: Duration = Duration::from_secs(2 * 60);
/// When to ask again about one that nothing was said of.
const ASK_AGAIN: Duration = Duration::from_secs(5 * 60);
/// So many lines of a paragraph may not be found in the answer as they are read.
const MOST_MISSED: usize = 50;

// MARK: - What is named

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Pull {
    /// `owner/name`
    repo: String,
    number: u32,
}

impl Pull {
    fn address(&self) -> String {
        format!("https://github.com/{}/pull/{}", self.repo, self.number)
    }

    fn key(&self) -> (String, u32) {
        (self.repo.to_lowercase(), self.number)
    }

    /// "PR 157", or "owner/name#157" of another repository than the chat's.
    fn label(&self, here: Option<&str>) -> String {
        if here.is_some_and(|here| here.eq_ignore_ascii_case(&self.repo)) {
            format!("PR {}", self.number)
        } else {
            format!("{}#{}", self.repo, self.number)
        }
    }

    /// The one that an address on github.com is of, also a page further in.
    fn at(address: &str) -> Option<Self> {
        let rest = ["https://", "http://"]
            .iter()
            .find_map(|scheme| address.strip_prefix(scheme))?;
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        let mut parts = rest.strip_prefix("github.com/")?.splitn(4, '/');
        let (owner, name) = (parts.next()?, parts.next()?);
        if parts.next()? != "pull" {
            return None;
        }
        let rest = parts.next()?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let number = digits(&rest[..end], 7)
            .filter(|(_, length)| *length == end)?
            .0;
        let is_git = name.len() > 4 && name.to_ascii_lowercase().ends_with(".git");
        let name = if is_git {
            name.get(..name.len() - 4)?
        } else {
            name
        };
        let is_in = |text: &str, more: &str| {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
        };
        let is_name = is_in(owner, "-") && owner.len() <= 39 && !owner.starts_with('-');
        (is_name && is_in(name, "-_.") && name.len() <= 100 && !name.ends_with('.')).then(|| Self {
            repo: format!("{owner}/{name}"),
            number,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Name {
    Thread(u32),
    Pull(Pull),
    Artifact { id: ArtifactId, handle: String },
}

impl Name {
    fn address(&self) -> String {
        match self {
            Self::Thread(number) => format!("thread:t{number}"),
            Self::Pull(pull) => pull.address(),
            Self::Artifact { id, handle } => format!("artifact:{handle}:{}", id.0),
        }
    }

    /// What a link an agent wrote leads to (it names no artifact id of its own).
    fn at(address: &str) -> Option<Self> {
        match thread_at(address) {
            Some(number) => Some(Self::Thread(number)),
            None => Pull::at(address).map(Self::Pull),
        }
    }

    /// What one of our generated marks names, with the artifact id it was written for.
    fn at_mark(address: &str) -> Option<Self> {
        if let Some(name) = Self::at(address) {
            return Some(name);
        }
        let (handle, id) = artifact_mark_at(address)?;
        Some(Self::Artifact { id, handle })
    }
}

/// `artifact:a23:<uuid>` as written in an answer's mark.
fn artifact_mark_at(address: &str) -> Option<(String, ArtifactId)> {
    let rest = address
        .strip_prefix("artifact:")
        .or_else(|| address.strip_prefix("aere-artifact:"))?;
    let (handle, id) = rest.rsplit_once(':')?;
    if handle.is_empty() || id.is_empty() || id.contains(':') {
        return None;
    }
    let handle = handle.to_ascii_lowercase();
    let (_, length) = artifact_digits(&handle)?;
    (length == handle.len()).then_some((handle, ArtifactId(id.to_owned())))
}

/// `artifact:a23` or `aere-artifact:a23` in an explicit Markdown link.
fn artifact_link_handle(address: &str) -> Option<String> {
    let rest = address
        .trim()
        .strip_prefix("artifact:")
        .or_else(|| address.trim().strip_prefix("aere-artifact:"))?;
    let handle = rest.trim_matches('/').to_ascii_lowercase();
    let (_, length) = artifact_digits(&handle)?;
    (length == handle.len()).then_some(handle)
}

/// `a23` → digits and total length.
fn artifact_digits(text: &str) -> Option<(u32, usize)> {
    let first = text.chars().next()?;
    if !matches!(first, 'a' | 'A') {
        return None;
    }
    let (number, length) = digits(&text[1..], 4)?;
    Some((number, 1 + length))
}

/// "thread:t3", "aere-thread:t3" or "#t3".
fn thread_at(address: &str) -> Option<u32> {
    let id = match address.split_once(':') {
        Some((scheme, id)) => ["thread", "aere-thread"]
            .iter()
            .any(|known| scheme.eq_ignore_ascii_case(known))
            .then(|| id.trim_matches('/'))?,
        None => address.strip_prefix('#')?,
    };
    let number = id.strip_prefix(['t', 'T'])?;
    digits(number, 3)
        .filter(|(_, length)| *length == number.len())
        .map(|(number, _)| number)
}

/// The number at the start of `text`, and how long it is. None with more than `most` digits.
fn digits(text: &str, most: usize) -> Option<(u32, usize)> {
    let length = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=most).contains(&length) {
        return None;
    }
    Some((text[..length].parse().ok()?, length))
}

/// What plain words name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    /// "t3"
    Thread(u32),
    /// "PR 157", "PR #157", "pull request 157"
    Pull(u32),
    /// "#157", which may be anything.
    Hash(u32),
    /// "a23" or "#a23"
    Artifact(u32),
}

/// Everything that `text` names in plain words, in its order.
fn said_in(text: &str) -> Vec<(Range<usize>, Said)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let mut before: Option<char> = None;
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let is_after = |not: &str| before.is_none_or(|c| !is_word(c) && !not.contains(c));
        // Not a part of something longer, such as "t3.micro".
        let ends = |length: usize, not: &str| {
            let mut after = rest[length..].chars();
            match after.next() {
                Some(c) if is_word(c) => false,
                Some(c) if not.contains(c) => !after.next().is_some_and(is_word),
                _ => true,
            }
        };
        let said = match c {
            't' if is_after("#/.@-") => digits(&rest[1..], 3)
                .map(|(number, length)| (Said::Thread(number), 1 + length))
                .filter(|(_, length)| ends(*length, ".-/@")),
            '#' if is_after("#/&") => {
                let after = &rest[1..];
                if let Some((number, length)) = artifact_digits(after)
                    .map(|(number, length)| (number, 1 + length))
                    .filter(|(_, length)| ends(*length, ".-/:@"))
                {
                    Some((Said::Artifact(number), length))
                } else {
                    digits(after, 7)
                        .map(|(number, length)| (Said::Hash(number), 1 + length))
                        .filter(|(_, length)| ends(*length, "-/"))
                }
            }
            'a' | 'A' if is_after("#/.-_:@") => artifact_digits(rest)
                .map(|(number, length)| (Said::Artifact(number), length))
                .filter(|(_, length)| ends(*length, ".-/:@")),
            'P' | 'p' if is_after("#/") => {
                let words = [
                    "PRs",
                    "PR",
                    "pull request",
                    "Pull request",
                    "pull Request",
                    "Pull Request",
                ];
                words.iter().find_map(|word| {
                    let mut after = rest.strip_prefix(word)?;
                    after = after.strip_prefix([' ', '\u{a0}', '\t']).unwrap_or(after);
                    after = after.strip_prefix('#').unwrap_or(after);
                    let (number, length) = digits(after, 7)?;
                    let length = rest.len() - after.len() + length;
                    ends(length, "").then_some((Said::Pull(number), length))
                })
            }
            _ => None,
        };
        let length = match said {
            Some((said, length)) => {
                found.push((at..at + length, said));
                length
            }
            None => c.len_utf8(),
        };
        before = text[..at + length].chars().next_back();
        at += length;
    }
    found
}

/// Whether it may name anything: most answers don't, and are left alone.
fn may_name(text: &str) -> bool {
    is_soon_read(text) && !crate::media::is_too_much(text) && names_something(text)
}

/// An answer this long, or with quotes in quotes this deep, would keep the window waiting while its Markdown is read once more.
pub(crate) fn is_soon_read(text: &str) -> bool {
    const LONGEST: usize = 32 * 1024;
    const DEEPEST: usize = 40;
    let is_deep = |line: &str| {
        let marks = line.chars().take_while(|c| c.is_whitespace() || *c == '>');
        marks.filter(|c| *c == '>').count() > DEEPEST
    };
    text.len() <= LONGEST && !text.lines().any(is_deep)
}

fn names_something(text: &str) -> bool {
    text.contains("github.com/")
        || text.contains("thread:")
        || text.contains("artifact:")
        || text.contains("](#")
        || !said_in(text).is_empty()
}

// MARK: - In the answer's Markdown

/// What is known where an answer stands.
struct Here<'a> {
    has_thread: &'a dyn Fn(u32) -> bool,
    repo: Option<&'a str>,
    /// `None`: not known. `Some(false)`: there is no such pull request.
    is_pull: &'a dyn Fn(&Pull) -> Option<bool>,
    /// The scoped artifact for a handle (`a23`), if this chat's project has it.
    artifact: &'a dyn Fn(&str) -> Option<ArtifactId>,
}

/// An answer with its names as links, and the pull requests it may name.
struct Linked {
    text: String,
    pulls: Vec<Pull>,
    /// It has numbers that need the chat's repository.
    wants_repo: bool,
}

/// `None`: it is left alone, and not read even once.
fn in_answer(text: &str, here: &Here) -> Option<Linked> {
    may_name(text).then(|| linked(&crate::media::set_apart(text), here))
}

fn linked(text: &str, here: &Here) -> Linked {
    let mut made = Linked {
        text: String::new(),
        pulls: Vec::new(),
        wants_repo: false,
    };
    // As the text view reads it.
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let Ok(Node::Root(root)) = markdown::to_mdast(text, &options) else {
        made.text = text.to_owned();
        return made;
    };
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for block in &root.children {
        let mut left = MOST;
        // The node, and the emphasis right around it.
        let mut nodes = vec![(block, None)];
        while let Some((node, around)) = nodes.pop() {
            if left == 0 {
                break;
            }
            match node {
                Node::Link(link) => {
                    let span = span_of(node);
                    if let (Some(span), Some(handle)) =
                        (span.clone(), artifact_link_handle(&link.url))
                        && let Some(id) = (here.artifact)(&handle)
                    {
                        left -= 1;
                        let name = Name::Artifact { id, handle };
                        edits.extend(made.link(text, node, &name, span, here));
                        continue;
                    }
                    let (Some(name), Some(span)) = (Name::at(&link.url), span) else {
                        continue;
                    };
                    left -= 1;
                    edits.extend(made.link(text, node, &name, span, here));
                }
                Node::Text(words) => {
                    let Some(span) = span_of(node) else { continue };
                    edits.extend(made.words(text, &words.value, span, around, here, &mut left));
                }
                Node::Emphasis(_) | Node::Strong(_) | Node::Delete(_) => {
                    let children = node.children().into_iter().flatten().rev();
                    nodes.extend(children.map(|child| (child, span_of(node))));
                }
                _ => {
                    let children = node.children().into_iter().flatten().rev();
                    nodes.extend(children.map(|child| (child, None)));
                }
            }
        }
    }
    edits.sort_by_key(|(span, _)| span.start);
    let mut end = 0;
    for (span, new) in edits {
        // (They don't overlap; a parser's mistake loses a link and no words.)
        if span.start < end {
            continue;
        }
        made.text.push_str(&text[end..span.start]);
        made.text.push_str(&new);
        end = span.end;
    }
    made.text.push_str(&text[end..]);
    made
}

fn span_of(node: &Node) -> Option<Range<usize>> {
    let span = node.position()?;
    Some(span.start.offset..span.end.offset)
}

fn with_mark(name: &Name, words: &str) -> String {
    let address = name.address();
    format!("[{NOTHING}]({MARK}{address})[{words}]({address})")
}

impl Linked {
    /// A link that the agent wrote.
    fn link(
        &mut self,
        text: &str,
        node: &Node,
        name: &Name,
        span: Range<usize>,
        here: &Here,
    ) -> Option<(Range<usize>, String)> {
        let children = node.children()?;
        let first = span_of(children.first()?)?;
        let words = text.get(first.start..span_of(children.last()?)?.end)?;
        let (is_there, words) = match name {
            Name::Thread(number) => ((here.has_thread)(*number), Cow::from(words)),
            Name::Pull(pull) => {
                self.pulls.push(pull.clone());
                let is_address = words.contains("github.com/");
                let words = match is_address {
                    true => pull.label(here.repo).replace('_', "\\_").into(),
                    false => Cow::from(words),
                };
                ((here.is_pull)(pull) != Some(false), words)
            }
            Name::Artifact { .. } => (true, Cow::from(words)),
        };
        let new = if is_there {
            with_mark(name, &words)
        } else {
            words.into_owned()
        };
        Some((span, new))
    }

    /// Plain words, `value` as they are read and in the answer at `span`.
    fn words(
        &mut self,
        text: &str,
        value: &str,
        span: Range<usize>,
        around: Option<Range<usize>>,
        here: &Here,
        left: &mut usize,
    ) -> Vec<(Range<usize>, String)> {
        let mut edits = Vec::new();
        let mut from = span.start;
        let mut missed = 0;
        // Line by line: a quote's marks stand between them in the answer.
        for line in value.lines() {
            // One with an escape in it is left alone. (With many, each would be looked for in all that comes after it.)
            let Some(at) = text.get(from..span.end).and_then(|rest| rest.find(line)) else {
                missed += 1;
                if missed > MOST_MISSED {
                    return edits;
                }
                continue;
            };
            let start = from + at;
            from = start + line.len();
            for (range, said) in said_in(line) {
                if *left == 0 {
                    return edits;
                }
                let words = &line[range.clone()];
                let span = start + range.start..start + range.end;
                // Right inside emphasis that stands in a word: a link there would undo it.
                if around.as_ref().is_some_and(|around| {
                    let is_first = text[around.start..span.start].chars().all(is_emphasis);
                    let is_last = text[span.end..around.end].chars().all(is_emphasis);
                    let before = text[..around.start].chars().next_back();
                    let after = text[around.end..].chars().next();
                    is_first && before.is_some_and(char::is_alphanumeric)
                        || is_last && after.is_some_and(char::is_alphanumeric)
                }) {
                    continue;
                }
                let name = match (said, here.repo) {
                    (Said::Thread(number), _) => {
                        if !(here.has_thread)(number) {
                            continue;
                        }
                        Name::Thread(number)
                    }
                    (Said::Artifact(number), _) => {
                        let handle = format!("a{number}");
                        let Some(id) = (here.artifact)(&handle) else {
                            continue;
                        };
                        Name::Artifact { id, handle }
                    }
                    (Said::Pull(_) | Said::Hash(_), None) => {
                        self.wants_repo = true;
                        continue;
                    }
                    (Said::Pull(number) | Said::Hash(number), Some(repo)) => {
                        let pull = Pull {
                            repo: repo.to_owned(),
                            number,
                        };
                        self.pulls.push(pull.clone());
                        let is_there = match (here.is_pull)(&pull) {
                            Some(is_there) => is_there,
                            None => matches!(said, Said::Pull(_)),
                        };
                        if !is_there {
                            continue;
                        }
                        Name::Pull(pull)
                    }
                };
                *left -= 1;
                edits.push((span, with_mark(&name, words)));
            }
        }
        edits
    }
}

fn is_emphasis(c: char) -> bool {
    matches!(c, '*' | '_' | '~')
}

// MARK: - What is known

/// What the engine said about pull requests, in the store of each window.
#[derive(Default)]
pub(crate) struct Pulls {
    known: HashMap<(String, u32), Known>,
    /// The repositories that chats work in. `None`: not one on GitHub.
    repos: HashMap<ThreadId, Option<String>>,
    asked_repo: HashMap<ThreadId, Instant>,
    /// Counts what may change an answer's links.
    revision: u64,
}

#[derive(Default)]
struct Known {
    asked: Option<Instant>,
    seen: Option<SeenPull>,
}

impl Pulls {
    fn seen(&self, pull: &Pull) -> Option<&SeenPull> {
        self.known.get(&pull.key())?.seen.as_ref()
    }

    /// Which of `pulls` to ask about now; they count as asked.
    fn still_unknown(&mut self, pulls: &[Pull], now: Instant) -> Vec<NamedPull> {
        // (The engine remembers as many.)
        if self.known.len() > 1_000 {
            self.known.clear();
        }
        let mut ask = Vec::new();
        for pull in pulls {
            if ask.len() == MAX_NAMED_PULLS {
                break;
            }
            let known = self.known.entry(pull.key()).or_default();
            let time = match known.seen.as_ref().map(|seen| seen.state) {
                Some(Some(PullRequestState::Merged | PullRequestState::Closed)) => continue,
                Some(Some(_)) => OPEN_FOR,
                Some(None) | None => ASK_AGAIN,
            };
            if known
                .asked
                .is_some_and(|asked| now.duration_since(asked) < time)
            {
                continue;
            }
            known.asked = Some(now);
            ask.push(NamedPull {
                repo: Some(pull.repo.clone()),
                number: pull.number,
            });
        }
        ask
    }

    fn wants_repo(&mut self, chat: &ThreadId, now: Instant) -> bool {
        // (That there is none may only mean that `git` gave no answer in time.)
        if self.repos.get(chat).is_some_and(Option::is_some) {
            return false;
        }
        let asked = self.asked_repo.get(chat);
        if asked.is_some_and(|asked| now.duration_since(*asked) < ASK_AGAIN) {
            return false;
        }
        self.asked_repo.insert(chat.clone(), now);
        true
    }

    /// Whether something is drawn differently now.
    fn learn(&mut self, chat: &ThreadId, repo: Option<String>, seen: Vec<SeenPull>) -> bool {
        let mut is_new = self.repos.get(chat) != Some(&repo);
        self.repos.insert(chat.clone(), repo);
        for pull in seen {
            let key = (pull.repo.to_lowercase(), pull.number);
            let known = self.known.entry(key).or_default();
            if known.seen.as_ref() != Some(&pull) {
                known.seen = Some(pull);
                is_new = true;
            }
        }
        self.revision += u64::from(is_new);
        is_new
    }
}

/// An answer as it was last linked.
pub(crate) struct Made {
    /// Of what: how long it was, and what was known.
    of: (usize, u64, usize, u64),
    /// `None`: it names nothing.
    text: Option<String>,
    pulls: Vec<Pull>,
    wants_repo: bool,
}

/// An answer comes on the screen: what it names becomes links, once it is whole, and GitHub is asked about what isn't known.
pub(crate) fn see(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    row: usize,
    cx: &mut App,
) {
    let state = thread.read(cx);
    let Some((model, Row::Item(ix))) = state.model.as_ref().zip(state.rows.get(row)) else {
        return;
    };
    let item = &model.items[*ix];
    let ItemBody::AssistantMessage { text } = &item.body else {
        return;
    };
    if item.status == ItemStatus::InProgress {
        return;
    }
    let made = state.named.get(&item.id);
    let is_same = |made: &&Made| made.of.0 == text.len();
    if made.filter(is_same).is_some_and(|made| made.text.is_none()) {
        return;
    }
    let (chat, id) = (model.thread.id.clone(), item.id.clone());
    let needs_artifacts = has_artifact_mention(text).then(|| model.thread.project_id.clone());
    let there = store.read(cx);
    let project = &model.thread.project_id;
    let numbers = numbers(there, project);
    let artifacts = there.project_artifacts.get(project).map(Vec::as_slice);
    let of = (
        text.len(),
        there.pulls.revision,
        numbers.len(),
        artifacts_stamp(artifacts),
    );
    if made.is_none_or(|made| made.of != of) {
        let here = Here {
            has_thread: &|number| numbers.contains(&number),
            repo: there.pulls.repos.get(&chat).and_then(Option::as_deref),
            is_pull: &|pull| there.pulls.seen(pull).map(|seen| seen.state.is_some()),
            artifact: &|handle| {
                let list = artifacts?;
                known_artifact(list, project, Some(handle), None).map(|info| info.id.clone())
            },
        };
        let new = match in_answer(text, &here) {
            Some(new) => Made {
                of,
                text: Some(new.text),
                pulls: new.pulls,
                wants_repo: new.wants_repo,
            },
            None => Made {
                of,
                text: None,
                pulls: Vec::new(),
                wants_repo: false,
            },
        };
        thread.update(cx, |state, _| state.named.insert(id.clone(), new));
    }
    let state = thread.read(cx);
    let Some(new) = state.named.get(&id).and_then(|made| made.text.as_ref()) else {
        return;
    };
    if let Some(shown) = state.markdown.get(&id) {
        // (The same words again change nothing.)
        let (shown, new) = (shown.clone(), new.clone());
        shown.update(cx, |shown, cx| shown.set_text(&new, cx));
    }
    let made = &thread.read(cx).named[&id];
    let (pulls, wants_repo) = (made.pulls.clone(), made.wants_repo);
    ask(thread, store, chat, &pulls, wants_repo, cx);
    if let Some(project) = needs_artifacts {
        let store = store.clone();
        cx.defer(move |cx| {
            store.update(cx, |store, cx| store.ensure_project_artifacts(project, cx));
        });
    }
}

fn ask(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    chat: ThreadId,
    pulls: &[Pull],
    wants_repo: bool,
    cx: &mut App,
) {
    if pulls.is_empty() && !wants_repo {
        return;
    }
    let now = cx.background_executor().now();
    let (pulls, wants_repo) = store.update(cx, |store, _| {
        let wants_repo = wants_repo && store.pulls.wants_repo(&chat, now);
        (store.pulls.still_unknown(pulls, now), wants_repo)
    });
    if pulls.is_empty() && !wants_repo {
        return;
    }
    let look = Request::LookUpPulls {
        thread_id: chat.clone(),
        pulls,
    };
    let there = store.clone();
    thread.update(cx, |_, cx| {
        request_in(store, look, cx, move |_, answer, cx| {
            let Ok(Response::Pulls { repo, pulls }) = answer else {
                return;
            };
            there.update(cx, |store, cx| {
                if store.pulls.learn(&chat, repo, pulls) {
                    cx.notify();
                }
            });
        });
    });
}

/// Whether an answer could name an artifact (`a23`, `#a23`, or `artifact:a23`).
fn has_artifact_mention(text: &str) -> bool {
    is_soon_read(text)
        && (text.contains("artifact:")
            || said_in(text)
                .iter()
                .any(|(_, said)| matches!(said, Said::Artifact(_))))
}

/// A short stamp of the project's known artifacts, so a loaded list relinks an answer.
fn artifacts_stamp(artifacts: Option<&[ArtifactInfo]>) -> u64 {
    let Some(artifacts) = artifacts else {
        return 0;
    };
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    for artifact in artifacts {
        for byte in artifact.handle.bytes().chain(artifact.id.0.bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01B3);
        }
    }
    hash.wrapping_add(artifacts.len() as u64)
}

/// The numbers of the project's threads.
fn numbers(store: &AppStore, project: &ProjectId) -> HashSet<u32> {
    threads_of(store, project)
        .filter_map(Thread::number)
        .collect()
}

fn threads_of<'a>(store: &'a AppStore, project: &'a ProjectId) -> impl Iterator<Item = &'a Thread> {
    let threads = store.workspace.threads.iter();
    threads.filter(move |thread| thread.project_id == *project)
}

/// The thread "t`number`" of the project that the chat is in.
fn thread_of<'a>(store: &'a AppStore, chat: &ThreadId, number: u32) -> Option<&'a Thread> {
    let project = &store.workspace.thread(chat)?.project_id;
    store
        .workspace
        .threads
        .iter()
        .find(|thread| thread.project_id == *project && thread.number() == Some(number))
}

/// The chat's project and its known artifacts, when they were loaded.
fn project_artifacts_of<'a>(
    there: &'a AppStore,
    chat: Option<&ThreadId>,
) -> Option<(&'a ProjectId, &'a [ArtifactInfo])> {
    let project = &there.workspace.thread(chat?)?.project_id;
    let list = there.project_artifacts.get(project)?;
    Some((project, list.as_slice()))
}

/// The artifact in `project` matching the handle and, when given, the id.
fn known_artifact<'a>(
    list: &'a [ArtifactInfo],
    project: &ProjectId,
    handle: Option<&str>,
    id: Option<&ArtifactId>,
) -> Option<&'a ArtifactInfo> {
    list.iter().find(|info| {
        info.project_id == *project
            && handle.is_none_or(|handle| info.handle == handle)
            && id.is_none_or(|id| info.id == *id)
    })
}

/// Opens the thread or artifact that a link in the chat leads to, if it is one of these. Everything else is somebody else's to open.
pub(crate) fn opens(address: &str, chat: Option<&ThreadId>, window: &Window, cx: &mut App) -> bool {
    let wanted = artifact_mark_at(address)
        .map(|(handle, id)| (handle, Some(id)))
        .or_else(|| artifact_link_handle(address).map(|handle| (handle, None)));
    if let Some((handle, id)) = wanted {
        if let Some(store) = crate::windows::store_of(window, cx) {
            let found = {
                let there = store.read(cx);
                project_artifacts_of(there, chat).and_then(|(project, list)| {
                    known_artifact(list, project, Some(&handle), id.as_ref())
                        .map(|info| info.id.clone())
                })
            };
            if let Some(artifact_id) = found {
                store.update(cx, |_, cx| {
                    cx.emit(StoreEvent::OpenArtifact { artifact_id })
                });
            }
        }
        return true;
    }
    let Some(number) = thread_at(address) else {
        return false;
    };
    let store = crate::windows::store_of(window, cx);
    if let Some((store, chat)) = store.zip(chat) {
        let thread = thread_of(store.read(cx), chat, number).map(|thread| thread.id.clone());
        if let Some(thread) = thread {
            store.update(cx, |store, cx| store.open_beside(thread, cx));
        }
    }
    true
}

// MARK: - The marks

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Working,
    NeedsYou,
    Idle,
    Resolved,
    Artifact,
    Pull(Option<PullRequestState>),
}

impl Mark {
    fn of(thread: &Thread) -> Self {
        match thread.status {
            _ if thread.is_resolved() => Self::Resolved,
            ThreadStatus::Archived => Self::Resolved,
            _ if thread.needs_person() => Self::NeedsYou,
            ThreadStatus::WaitingApproval | ThreadStatus::Error => Self::NeedsYou,
            ThreadStatus::Running => Self::Working,
            _ if thread.is_waiting() => Self::Working,
            ThreadStatus::Idle => Self::Idle,
        }
    }

    fn words(self) -> Option<&'static str> {
        Some(match self {
            Self::Working => "Working",
            Self::NeedsYou => "Needs you",
            Self::Idle => "Idle",
            Self::Resolved => "Resolved",
            Self::Artifact => "Artifact",
            Self::Pull(state) => match state? {
                PullRequestState::Open => "Open",
                PullRequestState::Draft => "Draft",
                PullRequestState::Merged => "Merged",
                PullRequestState::Closed => "Closed",
            },
        })
    }

    fn drawing(self) -> &'static str {
        match self {
            Self::Working => "named/thread-working.svg",
            Self::NeedsYou => "named/thread-needs-you.svg",
            Self::Idle => "named/thread-idle.svg",
            Self::Resolved => "named/thread-resolved.svg",
            Self::Artifact => "named/artifact.svg",
            Self::Pull(Some(PullRequestState::Open)) => "named/pull-open.svg",
            Self::Pull(Some(PullRequestState::Merged)) => "named/pull-merged.svg",
            Self::Pull(Some(PullRequestState::Closed)) => "named/pull-closed.svg",
            Self::Pull(Some(PullRequestState::Draft) | None) => "named/pull-draft.svg",
        }
    }

    /// GitHub's colours, a little softer on paper.
    fn color(self, p: &Palette) -> Hsla {
        let either = |light: u32, dark: u32| rgb(if p.dark { dark } else { light }).into();
        match self {
            Self::NeedsYou | Self::Pull(Some(PullRequestState::Closed)) => p.red,
            Self::Resolved => p.foreground,
            Self::Artifact => p.accent,
            Self::Pull(Some(PullRequestState::Open)) => either(0x2D7A46, 0x6BC58A),
            Self::Pull(Some(PullRequestState::Merged)) => either(0x7547C2, 0xB392F0),
            _ => p.muted_foreground,
        }
    }
}

/// The drawing of a mark, for the app's own pictures (`assets.rs`).
pub(crate) fn drawing(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "named/thread-working.svg" => include_bytes!("../assets/named/thread-working.svg"),
        "named/thread-needs-you.svg" => include_bytes!("../assets/named/thread-needs-you.svg"),
        "named/thread-idle.svg" => include_bytes!("../assets/named/thread-idle.svg"),
        "named/thread-resolved.svg" => include_bytes!("../assets/named/thread-resolved.svg"),
        "named/artifact.svg" => include_bytes!("../assets/named/artifact.svg"),
        "named/pull-open.svg" => include_bytes!("../assets/named/pull-open.svg"),
        "named/pull-merged.svg" => include_bytes!("../assets/named/pull-merged.svg"),
        "named/pull-closed.svg" => include_bytes!("../assets/named/pull-closed.svg"),
        "named/pull-draft.svg" => include_bytes!("../assets/named/pull-draft.svg"),
        _ => return None,
    })
}

/// Draws the marks in the answers of a chat.
pub(crate) struct Marks {
    pub chat: Option<ThreadId>,
}

impl Marks {
    fn look(&self, name: &Name, window: &Window, cx: &App) -> (Mark, String) {
        let store = crate::windows::store_of(window, cx);
        let store = store.as_ref().map(|store| store.read(cx));
        let line = |parts: [&str; 3]| {
            let parts = parts.into_iter().filter(|part| !part.is_empty());
            let parts: Vec<_> = parts
                .map(|part| crate::command_text::words_on_a_line(part, 200))
                .collect();
            parts.join(" \u{b7} ")
        };
        match name {
            Name::Thread(number) => {
                let thread = store
                    .zip(self.chat.as_ref())
                    .and_then(|(store, chat)| thread_of(store, chat, *number));
                let mark = thread.map_or(Mark::Idle, Mark::of);
                let title = thread.map_or("", |thread| thread.title.as_str());
                let id = format!("t{number}");
                (mark, line([&id, title, mark.words().unwrap_or_default()]))
            }
            Name::Pull(pull) => {
                let seen = store.and_then(|store| store.pulls.seen(pull));
                let mark = Mark::Pull(seen.and_then(|seen| seen.state));
                let title = seen.map_or("", |seen| seen.title.as_str());
                let id = format!("{}#{}", pull.repo, pull.number);
                (mark, line([&id, mark.words().unwrap_or_default(), title]))
            }
            Name::Artifact { id, handle } => {
                let title = store
                    .and_then(|store| artifact_title(store, self.chat.as_ref(), id))
                    .unwrap_or_default();
                let tip = match title.is_empty() {
                    true => format!("Open artifact {handle}"),
                    false => format!("Open artifact {handle} \u{b7} {title}"),
                };
                (Mark::Artifact, tip)
            }
        }
    }
}

fn artifact_title(store: &AppStore, chat: Option<&ThreadId>, id: &ArtifactId) -> Option<String> {
    let project = chat
        .and_then(|chat| store.workspace.thread(chat))
        .map(|thread| &thread.project_id);
    let list = project.and_then(|project| store.project_artifacts.get(project))?;
    let info = list.iter().find(|info| info.id == *id)?;
    let title = crate::command_text::words_on_a_line(&info.title, 120);
    (!title.is_empty()).then_some(title)
}

impl MarkdownPlugin for Marks {
    fn name(&self) -> &str {
        NODE
    }

    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Link(link) = node else {
            return None;
        };
        let name = Name::at_mark(link.url.strip_prefix(MARK)?)?;
        Some(
            MarkdownNode::new(NODE, name)
                .text(NOTHING)
                .markdown(NOTHING),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let name = node.data::<Name>()?.clone();
        let p = Palette::of(cx);
        let (mark, tip) = self.look(&name, window, cx);
        // As tall as a capital letter and a little more.
        let side = (f32::from(context.font_size()) * 0.71 + 4.).ceil();
        let chat = self.chat.clone();
        let start = node.source_range().map(|r| r.start).unwrap_or_default();
        let drawn = div()
            .id(SharedString::from(format!("mark-{start}")))
            .h(context.line_height())
            .pr(px(2.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(
                svg()
                    .path(mark.drawing())
                    .size(px(side))
                    .text_color(mark.color(&p)),
            )
            .says(tip.clone())
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .claims_press()
            .on_click(move |_, window, cx| {
                let address = name.address();
                if !opens(&address, chat.as_ref(), window, cx) {
                    crate::file_links::open_outside(&address, cx);
                }
            });
        #[cfg(all(test, feature = "test-support"))]
        let drawn = drawn.debug_selector(move || format!("mark {}", mark.drawing()));
        Some(InlineElement::new(drawn))
    }
}

#[cfg(test)]
mod tests;
