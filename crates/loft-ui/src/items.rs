// Changed for Aere Agents.
//! Timeline rows: user bubbles, assistant prose, collapsible reasoning,
//! grouped tool activity with first-class approval prompts, turn footers.

use crate::buttons::{self, Fits as _, Tip as _};
use crate::command_text;
use crate::ink;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::spinner::Spinner;
use crate::store::{AppStore, Row, ThreadState, WorkStats};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use loft_client::model::ThreadModel;
use loft_protocol::{
    DecisionKind, Item, ItemBody, ItemStatus, MAX_HELD_CHARS, MessageFrom, NoticeLevel,
    RequestKind, RuntimeRequest, ThreadRole, ThreadStatus, ToolKind, TurnStatus,
};

const OUTPUT_PREVIEW_LINES: usize = 14;
/// So many lines of a long message of the person's show until it is unfolded, and so many characters.
const FOLDED_LINES: usize = 12;
const FOLDED_CHARS: usize = 1200;

/// The file on this Mac a reply image points at: `/abs`, `~/…`,
/// `file://…`, or a path relative to the thread's folder. `None` for web
/// addresses and data URLs.
pub(crate) fn local_image_path(raw: &str, cwd: &str) -> Option<std::path::PathBuf> {
    // What a chat on another machine names isn't here, whatever is called the same here.
    if cwd.starts_with(crate::workspace::machines::CWD_THERE) {
        return None;
    }
    if raw.contains("://") && !raw.starts_with("file://") || raw.starts_with("data:") {
        return None;
    }
    let path = raw.strip_prefix("file://").unwrap_or(raw);
    let path = match path.strip_prefix("~/") {
        Some(rest) => crate::host::user_home().join(rest),
        None => std::path::Path::new(cwd).join(path),
    };
    (!on_another_computer(&path, std::path::Path::new(cwd))).then_some(path)
}

/// Whether opening `path` would connect to another computer (or a device) that
/// the thread's folder isn't on: `\\computer\share\…` on Windows.
fn on_another_computer(path: &std::path::Path, cwd: &std::path::Path) -> bool {
    use std::path::{Component, Prefix};
    let prefix = |path: &std::path::Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            _ => Some(prefix.as_os_str().to_ascii_lowercase()),
        },
        _ => None,
    };
    let there = prefix(path);
    there.is_some() && there != prefix(cwd)
}

/// Width ÷ height of the image file at `path`, read from its header
/// (cached, bounded, keyed by live `(version, path)`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn image_ratio(path: &std::path::Path, version: u64) -> Option<f32> {
    const MAX_RATIOS: usize = 512;
    thread_local! {
        static RATIOS: std::cell::RefCell<
            std::collections::HashMap<(u64, std::path::PathBuf), Option<f32>>,
        > = Default::default();
    }
    RATIOS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (version, path.to_path_buf());
        if let Some(&ratio) = cache.get(&key) {
            return ratio;
        }
        if cache.len() >= MAX_RATIOS {
            cache.clear();
        }
        let ratio = (|| {
            // Opening a pipe would wait for its other end.
            std::fs::metadata(path).ok().filter(|file| file.is_file())?;
            let size = imagesize::size(path).ok()?;
            (size.width > 0 && size.height > 0).then(|| size.width as f32 / size.height as f32)
        })();
        cache.insert(key, ratio);
        ratio
    })
}

/// What a press on a link in a reply does (cached per `(cwd, thread)` to avoid
/// rebuilding the link-opener `Arc` on every visible row repaint).
fn opens_links(cwd: String, thread: Option<loft_protocol::ThreadId>) -> crate::reader::Opens {
    const MAX_OPENERS: usize = 32;
    thread_local! {
        static OPENERS: std::cell::RefCell<
            std::collections::HashMap<(String, Option<loft_protocol::ThreadId>), crate::reader::Opens>,
        > = Default::default();
    }
    OPENERS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (cwd, thread);
        if let Some(cached) = cache.get(&key) {
            return cached.clone();
        }
        if cache.len() >= MAX_OPENERS {
            cache.clear();
        }
        let (cwd, thread) = key.clone();
        let opens: crate::reader::Opens = std::sync::Arc::new(move |url, window, cx| {
            if crate::named::opens(url, thread.as_ref(), window, cx) {
                return;
            }
            let store = crate::windows::store_of(window, cx);
            // On another computer its files can't be looked at from here:
            // a path is taken at its word, and the panel says if it isn't
            // there.
            let elsewhere = store.as_ref().is_some_and(|s| s.read(cx).is_elsewhere());
            // A "localhost:3000" link written on another machine means that
            // machine: it opens there, at a port this computer forwards.
            if let Some((machine, _)) = thread.as_ref().and_then(|id| id.is_there())
                && let Some((port, secure)) = crate::workspace::machines::local_site(url)
                && let Some(store) = store.clone()
            {
                let machine = machine.to_owned();
                store.update(cx, |s, cx| s.open_site_there(&machine, port, secure, cx));
                return;
            }
            let target = if elsewhere {
                crate::file_links::link_path_target(url, &cwd)
            } else {
                crate::file_links::link_file_target(url, &cwd)
            };
            match (target, store, thread.clone()) {
                (Some(open), Some(store), Some(thread)) => {
                    store.update(cx, |s, cx| s.open_file(thread, open, cx));
                }
                // Not a local file of ours: a web or mail link opens in the
                // browser; anything else is never handed to the system.
                _ => crate::file_links::open_outside(url, cx),
            }
        });
        cache.insert(key, opens.clone());
        opens
    })
}

/// A reply's Markdown view: its pictures, videos and sounds are shown by
/// [`crate::media`], and a file's path in backticks is a link that opens the
/// file in `thread`'s side panel.
pub(crate) fn reply_text_view(
    view: TextView,
    cwd: String,
    thread: Option<loft_protocol::ThreadId>,
    p: &Palette,
) -> TextView {
    // A Markdown link to a local file ([name](/abs/path:line)) opens in the
    // side panel, like the inline-code paths the FileLinks plugin makes. The
    // default handler would hand the bare path (no scheme, a `:line` suffix)
    // to the system, which can't open it (Finder error -50).
    let opens = opens_links(cwd.clone(), thread.clone());
    let view = crate::media::in_answers(view, thread.clone());
    code_blocks(view, p)
        .plugin(crate::file_links::FileLinks {
            cwd: cwd.clone(),
            thread: thread.clone(),
        })
        .plugin(crate::named::Marks { chat: thread })
        .on_link_click(move |url, _, window, cx| opens(url, window, cx))
        // One that still stands in the text: nothing an agent says makes the
        // app read a file or fetch an address by itself.
        .image_source(|_: &gpui_kit::SharedUri| crate::host::blank_image())
}

/// The words of `item` for a screen reader, where they are drawn as plain text.
fn told(state: &ThreadState, item: &Item) -> Option<AnyElement> {
    let model = state.model.as_ref()?;
    // (A line says itself what is there.)
    let is = |ix: usize| model.items.get(ix).is_some_and(|there| there.id == item.id);
    if state.passing.lines().any(is) {
        return None;
    }
    let agent = crate::workspace::harness_name(&model.thread.harness).into();
    let (who, text) = match &item.body {
        ItemBody::UserMessage { text, from, .. } => {
            let who = from.as_ref().map_or("You".into(), written_by);
            let clean = crate::thread_ref::split(text).0;
            let body = match crate::reply::ReplyRef::from_message_from(from.as_ref()) {
                Some(reply) => crate::reply::strip_prompt_prefix(&clean, &reply).to_owned(),
                None => clean.to_string(),
            };
            (Some(who), body)
        }
        ItemBody::AssistantMessage { text } => (Some(agent), text.clone()),
        ItemBody::Notice { text, .. } => (None, text.clone()),
        ItemBody::Error { text } => (Some("Error".into()), text.clone()),
        _ => return None,
    };
    let opens = opens_links(model.thread.cwd.clone(), Some(model.thread.id.clone()));
    let id = format!("told-{}", item.id);
    crate::reader::words(id, who.as_deref(), &text, opens)
}

/// Tallest a code block grows before it scrolls inside itself.
const CODE_BLOCK_MAX_HEIGHT: f32 = 420.;

/// Code blocks get their language and a copy button in the top-right
/// corner. Long blocks scroll inside themselves, so the corner (and the
/// button) stays in view however long the code is.
pub(crate) fn code_blocks(view: TextView, p: &Palette) -> TextView {
    use gpui_kit::component::text::TextViewStyle;
    let mut block = gpui_kit::StyleRefinement::default()
        .max_h(px(CODE_BLOCK_MAX_HEIGHT))
        .text_size(p.mono_size)
        .rounded(px(8.));
    block.overflow.y = Some(gpui_kit::Overflow::Scroll);
    view.style(TextViewStyle::default().code_block(block))
        .code_block_actions(|block, _, cx| {
            let p = Palette::of(cx);
            let code = block.code().to_string();
            // Same code, same id: its ✓ shows wherever it was copied from.
            let id = {
                use std::hash::{Hash as _, Hasher as _};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                code.hash(&mut h);
                format!("code-{:x}", h.finish())
            };
            h_flex()
                .gap_1()
                .items_center()
                .pl_2()
                .children(
                    block
                        .lang()
                        .filter(|l| !l.is_empty())
                        .map(|lang| div().text_xs().text_color(p.muted_foreground).child(lang)),
                )
                .child(buttons::copy_glyph(id, "Copy code", move || code.clone()))
        })
}

/// As much of a reply that is still being written as can be read: without the
/// link or picture its last line ends in the middle of. `[name](</a long/pa`
/// would stand there as it is until the rest has come.
pub(crate) fn arrived(text: &str) -> &str {
    /// Longer than any link: more isn't kept back.
    const MOST: usize = 2000;
    let line = &text[text.rfind('\n').map_or(0, |at| at + 1)..];
    // Fast path for the common case of plain streaming prose without any `[`.
    if !line.contains('[') {
        return text;
    }
    let start = match line.rfind("](") {
        Some(at) if link_end(&line[at + 2..]).is_none() => {
            let mut open = 1;
            line[..at].rfind(|c| {
                open += i32::from(c == ']') - i32::from(c == '[');
                open == 0
            })
        }
        _ => {
            let at = line.rfind('[');
            at.filter(|&at| {
                line[at..]
                    .find(']')
                    .is_none_or(|end| at + end + 1 == line.len())
            })
        }
    };
    let Some(start) = start.filter(|at| line.len() - at <= MOST) else {
        return text;
    };
    let before = &line[..start];
    if ends_in_a_fence(text) || before.matches('`').count() % 2 == 1 {
        // Code, which shows whole.
        return text;
    }
    let before = before.strip_suffix('!').unwrap_or(before);
    // The mark of a list alone would make a heading of the line above it.
    let shown = if before.trim() == "-" {
        0
    } else {
        before.len()
    };
    &text[..text.len() - line.len() + shown]
}

/// Whether `text` ends inside a block of code.
fn ends_in_a_fence(text: &str) -> bool {
    if !text.contains("```") && !text.contains("~~~") {
        return false;
    }
    let mut open: Option<(char, usize)> = None;
    for line in text.lines() {
        // In a list or a quote too.
        let line = line.trim_start_matches([' ', '\t', '>', '-', '*', '+']);
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let rest = line.trim_start_matches(mark);
        let long = line.len() - rest.len();
        match open {
            None if long >= 3 && !(mark == '`' && rest.contains('`')) => open = Some((mark, long)),
            Some((m, n)) if mark == m && long >= n && rest.trim().is_empty() => open = None,
            _ => {}
        }
    }
    open.is_some()
}

/// Where a link's address ends (its `)`), `rest` being what follows `](`.
/// Codex writes the address between `<` and `>`, so that it can have spaces.
fn link_end(rest: &str) -> Option<usize> {
    let from = if rest.starts_with('<') {
        rest.find('>')?
    } else {
        0
    };
    rest[from..].find(')').map(|at| from + at)
}

/// A line inside a list item or a quote (indented, or starting with a
/// marker), where a blank line would break the container.
fn nested_line(line: &str) -> bool {
    if line.starts_with([' ', '\t']) {
        return true;
    }
    let t = line.trim_end();
    if t.starts_with('>') || ["- ", "* ", "+ "].iter().any(|m| t.starts_with(m)) {
        return true;
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") "))
}

/// The first part of a long message, and how many of its lines aren't in it at all. `None`: it shows whole.
///
/// "…" ends the line that is cut, or stands on a line of its own where the message goes on with another one.
pub(crate) fn folded(text: &str) -> Option<(String, usize)> {
    let text = text.trim();
    if text.len() <= FOLDED_CHARS + 200
        && text.bytes().filter(|&b| b == b'\n').count() <= FOLDED_LINES + 1
    {
        return None;
    }
    let lines = text.split('\n').count();
    if lines <= FOLDED_LINES + 2 && text.chars().nth(FOLDED_CHARS + 200).is_none() {
        return None;
    }
    let first = text.match_indices('\n').nth(FOLDED_LINES - 1);
    let mut shown = first.map_or(text, |(end, _)| &text[..end]);
    let mut goes_on = "\n…";
    if let Some((end, _)) = shown.char_indices().nth(FOLDED_CHARS) {
        let cut = &shown[..end];
        if !cut.ends_with('\n') {
            goes_on = "…";
        }
        // Not in the middle of a word, unless that is a very long one.
        let words = cut.rfind([' ', '\n']).map(|space| &cut[..space]);
        shown = words
            .filter(|words| words.chars().count() > FOLDED_CHARS / 2)
            .unwrap_or(cut);
    }
    let shown = shown.trim();
    let hidden = lines.saturating_sub(shown.split('\n').count());
    Some((format!("{shown}{goes_on}"), hidden))
}

/// A message that another agent wrote, as Markdown that keeps what typing means: a
/// new line stays a new line, and `<…>` shows as typed instead of being
/// read as HTML. Code (fenced, indented, or in backticks) is left alone.
pub(crate) fn user_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16 + 8);
    let mut in_fence: Option<(u8, usize)> = None;
    // A list is open: indented lines belong to its items, not to code.
    let mut in_list = false;
    // The line before was blank, or code: an indented line after it is code.
    let mut code_may_start = true;
    for line in text.split_inclusive('\n') {
        let (body, ending) = match line.strip_suffix('\n') {
            Some(body) => (body.strip_suffix('\r').unwrap_or(body), "\n"),
            None => (line, ""),
        };
        let trimmed = body.trim_start();
        let indent = body.len() - trimmed.len();
        let fence = crate::media::fence_of(trimmed).filter(|_| indent < 4);
        if fence.is_some() || in_fence.is_some() {
            in_fence = match (in_fence, fence) {
                (None, fence) => fence,
                (Some((mark, length)), Some((other, long)))
                    if mark == other && long >= length && trimmed.trim_end().len() == long =>
                {
                    None
                }
                (open, _) => open,
            };
            out.push_str(body);
            out.push_str(ending);
            code_may_start = false;
            continue;
        }
        if trimmed.is_empty() {
            out.push_str(ending);
            code_may_start = true;
            continue;
        }
        if nested_line(trimmed) && !trimmed.starts_with('>') {
            in_list = true;
        } else if indent < 2 {
            in_list = false;
        }
        if (indent >= 4 || body.starts_with('\t')) && !in_list && code_may_start {
            out.push_str(body);
            out.push_str(ending);
            continue;
        }
        code_may_start = false;
        let mut rest = body;
        let mut in_code = false;
        while let Some(ch) = rest.chars().next() {
            let after = &rest[ch.len_utf8()..];
            if ch == '`' {
                // (One that never closes begins nothing.)
                in_code = !in_code && after.contains('`');
            } else if ch == '!' && !in_code && after.starts_with('[') {
                // Only agents show pictures this way.
                out.push_str("!\\[");
                rest = &after[1..];
                continue;
            } else if ch == '<'
                && !in_code
                && after.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c))
                && !["http://", "https://", "mailto:"]
                    .iter()
                    .any(|scheme| after.starts_with(scheme))
            {
                out.push('\\');
            }
            out.push(ch);
            rest = after;
        }
        // Two spaces at the end of a line: the next line starts a new one.
        if !ending.is_empty() && !body.ends_with("  ") {
            out.push_str("  ");
        }
        out.push_str(ending);
    }
    out
}

/// As wide as code is indented mostly.
const TAB: &str = "\u{a0}\u{a0}\u{a0}\u{a0}";

/// Text that renders as itself in the Markdown view: punctuation escaped,
/// line breaks kept.
pub(crate) fn plain_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut prev_blank = true;
    for (i, line) in text.split('\n').enumerate() {
        // (Windows' line ends are none of the words, nor is what a blank line has in it.)
        let line = line.strip_suffix('\r').unwrap_or(line);
        let blank = line.trim().is_empty();
        if i > 0 {
            // Around a blank line: a paragraph break; else a hard break.
            out.push_str(if blank || prev_blank { "\n" } else { "  \n" });
        }
        prev_blank = blank;
        if blank {
            continue;
        }
        let words = line.trim_start();
        // Leading spaces would turn into a code block; keep them visible.
        for space in line[..line.len() - words.len()].chars() {
            out.push_str(if space == '\t' { TAB } else { "\u{a0}" });
        }
        for c in words.chars() {
            if c == '\t' {
                out.push_str(TAB);
                continue;
            }
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

/// Cached [`plain_markdown`] per `(item_id, folded)`: compares exact source
/// bytes (zero hash-collision risk), bounds both entry count and total byte
/// footprint, and reuses the exact same [`SharedString`] pointer across frames
/// so `gpui-kit`'s `TextViewState` hits its O(1) fast path on every repaint.
const MAX_PLAIN_MD_CACHE: usize = 128;
const MAX_PLAIN_MD_ENTRY_BYTES: usize = 8 * 1024;
const MAX_PLAIN_MD_TOTAL_BYTES: usize = 256 * 1024;

#[derive(Default)]
struct PlainMarkdownCache {
    entries: std::collections::HashMap<(loft_protocol::ItemId, bool), (String, SharedString)>,
    order: std::collections::VecDeque<(loft_protocol::ItemId, bool)>,
    total_bytes: usize,
}

impl PlainMarkdownCache {
    fn entry_bytes(source: &str, escaped: &SharedString) -> usize {
        source.len() + escaped.len()
    }

    fn get_or_build(
        &mut self,
        id: &loft_protocol::ItemId,
        is_folded: bool,
        text: &str,
    ) -> SharedString {
        if text.len() > MAX_PLAIN_MD_ENTRY_BYTES {
            return SharedString::from(plain_markdown(text));
        }
        let key = (id.clone(), is_folded);
        if let Some((cached_source, escaped)) = self.entries.get(&key)
            && cached_source == text
        {
            return escaped.clone();
        }
        let escaped = SharedString::from(plain_markdown(text));
        let added = Self::entry_bytes(text, &escaped);
        if let Some((old_src, old_esc)) = self.entries.remove(&key) {
            self.total_bytes = self
                .total_bytes
                .saturating_sub(Self::entry_bytes(&old_src, &old_esc));
            self.order.retain(|k| k != &key);
        }
        while (self.entries.len() >= MAX_PLAIN_MD_CACHE
            || self.total_bytes.saturating_add(added) > MAX_PLAIN_MD_TOTAL_BYTES)
            && let Some(oldest) = self.order.pop_front()
        {
            if let Some((old_src, old_esc)) = self.entries.remove(&oldest) {
                self.total_bytes = self
                    .total_bytes
                    .saturating_sub(Self::entry_bytes(&old_src, &old_esc));
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(added);
        self.order.push_back(key.clone());
        self.entries.insert(key, (text.to_owned(), escaped.clone()));
        escaped
    }
}

fn cached_plain_markdown(id: &loft_protocol::ItemId, is_folded: bool, text: &str) -> SharedString {
    thread_local! {
        static CACHE: std::cell::RefCell<PlainMarkdownCache> = Default::default();
    }
    CACHE.with(|cache| cache.borrow_mut().get_or_build(id, is_folded, text))
}

/// How many rows, and ticks beside them, were built for each chat, and requests answered in it.
#[cfg(all(test, feature = "test-support"))]
pub(crate) mod built {
    use loft_protocol::ThreadId;
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
    };

    thread_local! {
        static BUILT: RefCell<HashMap<(ThreadId, &'static str), usize>> = Default::default();
        static SENT: RefCell<Vec<loft_protocol::Request>> = Default::default();
        static HOLDS: Cell<bool> = Default::default();
        static HELD: RefCell<Vec<futures::channel::oneshot::Sender<()>>> = Default::default();
    }

    /// What the stand-in for the engine answers from now on stays on its way, until it [`arrives`].
    pub(crate) fn is_on_its_way() {
        HOLDS.set(true);
    }

    /// What is asked from now on is answered at once again. What was on its way still is.
    pub(crate) fn but_no_more() {
        HOLDS.set(false);
    }

    pub(crate) fn arrives() {
        HOLDS.set(false);
        // (Whoever waits hears that nobody will tell them more.)
        HELD.take();
    }

    pub(crate) fn held() -> impl Future<Output = ()> {
        let held = HOLDS.get().then(|| {
            let (tell, wait) = futures::channel::oneshot::channel();
            HELD.with_borrow_mut(|held| held.push(tell));
            wait
        });
        async move {
            if let Some(held) = held {
                _ = held.await;
            }
        }
    }

    /// What earlier tests on this thread left.
    pub(crate) fn clear() {
        BUILT.take();
        SENT.take();
        HOLDS.set(false);
        HELD.take();
    }

    /// The engine was asked for this, or would have been.
    pub(crate) fn send(request: &loft_protocol::Request) {
        SENT.with_borrow_mut(|sent| sent.push(request.clone()));
    }

    /// Since it was asked last.
    pub(crate) fn sent() -> Vec<loft_protocol::Request> {
        SENT.take()
    }

    pub(crate) fn one(thread: &ThreadId, what: &'static str) {
        BUILT.with_borrow_mut(|built| *built.entry((thread.clone(), what)).or_default() += 1);
    }

    /// Since it was asked last.
    pub(crate) fn take(thread: &ThreadId, what: &'static str) -> usize {
        BUILT.with_borrow_mut(|built| built.remove(&(thread.clone(), what)).unwrap_or(0))
    }
}

pub fn render_row(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    p: &Palette,
    ix: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    #[cfg(all(test, feature = "test-support"))]
    built::one(&thread.read(cx).id, "row");
    // A view's page is made the first time its row is drawn.
    crate::view::ensure(thread, store, ix, window, cx);
    crate::project::cards::ensure(thread, store, ix, window, cx);
    // Lazily parse Markdown only when an assistant reply enters the viewport.
    if thread.read(cx).needs_markdown_for_row(ix) {
        thread.update(cx, |s, cx| s.ensure_markdown_for_row(ix, cx));
    }
    crate::named::see(thread, store, ix, cx);
    let state = thread.read(cx);
    let (Some(model), Some(row)) = (state.model.as_ref(), state.rows.get(ix)) else {
        return div().into_any_element();
    };
    if let Row::Item(i) = row
        && crate::view::is_view(&model.items[*i])
    {
        crate::view::settle(state, &model.items[*i], cx);
    }
    // A steer right under another (a folded turn shows them together):
    // close to it, like the next bubble of one message.
    let follows_steer = matches!(row, Row::Item(i) if crate::store::is_steer(&model.items, *i))
        && ix > 0
        && matches!(state.rows.get(ix - 1), Some(Row::Item(j))
            if crate::store::is_steer(&model.items, *j));
    let content = match row {
        Row::Item(i) if crate::store::is_news(&model.items[*i].body) => {
            render_news(thread, store, state, model, *i, p, window, cx)
        }
        Row::Item(i) if state.perm_runs.members(*i).is_some() => {
            let members = state.perm_runs.members(*i).unwrap_or(&[]);
            crate::project::perm_history::render_group(thread, store, state, model, members, p)
        }
        // Your messages say where they're drawn (the turn map lights the
        // ticks of those in view).
        Row::Item(i) if matches!(model.items[*i].body, ItemBody::UserMessage { .. }) => {
            let drawn = state.drawn_messages.clone();
            let steer = crate::store::is_steer(&model.items, *i);
            div()
                .relative()
                .child(render_item_spaced(
                    thread,
                    Some(store),
                    state,
                    &model.items[*i],
                    p,
                    !follows_steer,
                    crate::theme::extras(cx),
                ))
                // Said while the agent was working: marked as a steer, in
                // the space a message keeps above itself. Steers said one
                // after another share the first one's mark.
                .when(steer && !follows_steer, |d| {
                    d.child(
                        h_flex()
                            .absolute()
                            .top_0()
                            .right(px(4.))
                            .gap_1()
                            .items_center()
                            .text_xs()
                            .text_color(p.faint_foreground)
                            .child(Icon::new(IconName::CornerDownRight).xsmall())
                            .child("Steer"),
                    )
                })
                .child(
                    gpui_kit::canvas(
                        move |bounds, _, _| {
                            drawn.borrow_mut().insert(ix, bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .into_any_element()
        }
        Row::Item(i) if matches!(model.items[*i].body, ItemBody::Card { .. }) => {
            crate::project::cards::render(thread, store, state, model, *i, p, window, cx)
        }
        Row::Item(i) if matches!(model.items[*i].body, ItemBody::Error { .. }) => {
            let has_ways = !crate::theme::extras(cx);
            render_error(store, state, model, &model.items[*i], has_ways, p)
        }
        Row::Item(i) if matches!(model.items[*i].body, ItemBody::AssistantMessage { .. }) => {
            let item = &model.items[*i];
            let body = render_item_spaced(
                thread,
                Some(store),
                state,
                item,
                p,
                true,
                crate::theme::extras(cx),
            );
            if crate::reply::has_reply_content(item) {
                let group = SharedString::from(format!("agent-msg-{}", item.id));
                let store = store.clone();
                let thread = thread.clone();
                let tid = item.thread_id.clone();
                let item_id = item.id.clone();
                let reply_btn = buttons::bare(SharedString::from(format!("reply-{}", item.id)))
                    .low()
                    .icon(IconName::Undo2)
                    .label("Reply")
                    .accessibility_label("Reply to message")
                    .on_click(move |_, _, cx| {
                        let reply = {
                            let state = thread.read(cx);
                            state.model.as_ref().and_then(|model| {
                                let item = model.items.iter().find(|it| it.id == item_id)?;
                                let agent = crate::workspace::harness_name(&model.thread.harness);
                                crate::reply::ReplyRef::from_item(item, agent)
                            })
                        };
                        let Some(reply) = reply else {
                            return;
                        };
                        let tid = tid.clone();
                        store.update(cx, |_, cx| {
                            cx.emit(crate::store::StoreEvent::ReplyTo {
                                thread_id: tid,
                                reply,
                            });
                        });
                    });
                v_flex()
                    .group(group.clone())
                    .w_full()
                    .gap_0p5()
                    .child(body)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .child(crate::reader::under_pointer(div(), group).child(reply_btn)),
                    )
                    .into_any_element()
            } else {
                body
            }
        }
        Row::Item(i) => render_item(thread, state, &model.items[*i], p, crate::theme::extras(cx)),
        Row::ToolGroup { members } => {
            let items: Vec<&Item> = members.iter().map(|i| &model.items[*i]).collect();
            render_tool_group(thread, store, state, model, &items, p, cx)
        }
        Row::Work {
            turn_ix,
            open,
            behind,
            ..
        } if (model.turns.get(*turn_ix)).is_some_and(|turn| !turn.status.is_terminal()) => {
            let turn = &model.turns[*turn_ix];
            render_now_line(thread, state, model, turn, *open, behind, p, window, cx)
        }
        Row::Work {
            turn_ix,
            open,
            stats,
            ..
        } => render_work_header(thread, model, *turn_ix, *open, stats, p),
        Row::WorkRollup {
            key,
            steps,
            expanded,
        } => render_work_rollup(thread, model, key, steps, *expanded, p),
        Row::WorkStep {
            reasoning,
            tools,
            active,
            first,
            last,
        } => render_work_step(
            thread, store, state, model, *reasoning, tools, *active, *first, *last, p, cx,
        ),
        Row::Waiting => render_waiting(&model.thread.waiting_on, p),
        Row::Card(ix) => crate::info_cards::render(thread, store, state, *ix, p),
        Row::Limit => render_limit(&state.id, store, model, p),
        Row::PicksUp => crate::picks_up::waiting_line(model, p),
        Row::Worktree => {
            let cfg = store.read(cx).worktrees_config.clone();
            let extras = crate::theme::extras(cx);
            let is_there = matches!(
                model.thread.workspace,
                loft_protocol::ThreadWorkspace::Worktree { .. }
            );
            // (Cleaning up comes with the tools.)
            if is_there && !extras {
                return div().into_any_element();
            }
            render_worktree(&state.id, store, model, &cfg, extras, p)
        }
        Row::Queued(id) => render_queued(thread, state, store, model, *id, p, cx),
        Row::TurnFooter { turn_ix } => {
            if !crate::theme::extras(cx) {
                // Most have nothing to say then, and take no room.
                match render_turn_end(store, model, *turn_ix, p) {
                    Some(end) => end,
                    None => return div().into_any_element(),
                }
            } else {
                let agents = store.read(cx).available_harnesses();
                let changes = render_turn_changes(thread, store, state, model, *turn_ix, p);
                let footer = render_turn_footer(store, model, *turn_ix, agents, p);
                match changes {
                    Some(card) => v_flex()
                        .gap(p.row_gap)
                        .child(card)
                        .child(footer)
                        .into_any_element(),
                    None => footer,
                }
            }
        }
    };
    let told = match row {
        Row::Item(i) if crate::reader::is_on(window) => told(state, &model.items[*i]),
        _ => None,
    };
    let footer = matches!(row, Row::TurnFooter { .. });
    let step = matches!(row, Row::WorkStep { .. });
    // Under a reply, absorb the Markdown view's trailing paragraph gap.
    let after_prose = footer
        && ix > 0
        && matches!(state.rows.get(ix - 1), Some(Row::Item(i))
            if matches!(model.items[*i].body, ItemBody::AssistantMessage { .. }));
    let narrow = crate::theme::is_narrow(window);
    let is_highlighted = matches!(row, Row::Item(i)
        if state.highlight.as_ref().is_some_and(|(id, _)| id == &model.items[*i].id));
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(p.content_width)
                .px(if narrow { px(12.) } else { px(24.) })
                // The footer sits right under the reply it belongs to (the
                // Markdown view already ends with paragraph spacing).
                // Connected timeline steps keep their padding inside so the
                // vertical rail joins seamlessly across rows.
                .when(footer, |d| d.pt_0().pb(p.row_gap))
                .when(after_prose, |d| d.mt(px(-2.)))
                .when(!footer && !step, |d| d.py(p.row_gap / 2.))
                .when(follows_steer, |d| d.pt_0())
                .when(is_highlighted, |d| d.rounded(px(12.)).bg(p.accent_soft))
                .relative()
                .children(told)
                .child(content),
        )
        .into_any_element()
}

pub(crate) fn render_item(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    item: &Item,
    p: &Palette,
    extras: bool,
) -> AnyElement {
    render_item_spaced(thread, None, state, item, p, true, extras)
}

/// `render_item`; `space_above` is the room a message of yours keeps above
/// itself (none for a steer said right after another). `extras`: what
/// today's app doesn't have shows too (`theme::extras`).
fn render_item_spaced(
    thread: &Entity<ThreadState>,
    store: Option<&Entity<AppStore>>,
    state: &ThreadState,
    item: &Item,
    p: &Palette,
    space_above: bool,
    extras: bool,
) -> AnyElement {
    if crate::ask::is_record(item) {
        return crate::ask::render_record(thread, state, item, p);
    }
    if (state.model.as_ref()).is_some_and(|model| crate::ask::is_answered_message(model, item)) {
        return crate::ask::render_answered(thread, state, item, p);
    }
    if crate::view::is_view(item) {
        return crate::view::render(state, item, p);
    }
    match &item.body {
        ItemBody::ContextSummary { text } => {
            let open = state.is_expanded(&item.id, false);
            let key = item.id.clone();
            let thread = thread.clone();
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("context-{}", item.id)))
                        .gap_1p5()
                        .items_center()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .cursor_pointer()
                        .hover(|d| d.text_color(p.foreground))
                        .child(Icon::new(IconName::GitFork).small())
                        .unfolds("Context loaded from the original thread", open)
                        .child("Context loaded from the original thread")
                        .child(chevron(open))
                        .on_click(move |_, _, cx| {
                            thread.update(cx, |t, cx| t.toggle(key.clone(), false, cx));
                        }),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .pl_3()
                            .border_l_1()
                            .border_color(p.border)
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(
                                crate::text::markdown(
                                    SharedString::from(format!("context-md-{}", item.id)),
                                    text.clone(),
                                )
                                .selectable(true),
                            ),
                    )
                })
                .into_any_element()
        }
        ItemBody::Handoff { .. } => {
            let open = state.is_expanded(&item.id, false);
            let folder = state.model.as_ref().map_or("", |m| &m.thread.cwd);
            crate::picks_up::line(thread, item, open, folder, p)
        }
        ItemBody::UserMessage {
            text,
            attachments,
            from,
        } => {
            use gpui_kit::StyledImage as _;
            use gpui_kit::component::menu::ContextMenuExt as _;
            // Threads sent along as context: chips again, not the lines
            // written for the agent (Copy still gives the message as sent).
            // Reply-to headers (`a6` / `a9` Option A) are stripped strictly when
            // `from` carries typed `MessageFrom::Reply` provenance.
            let sent = text;
            let (without_threads, threads) = crate::thread_ref::split(sent);
            let reply_meta = crate::reply::ReplyRef::from_message_from(from.as_ref());
            let text: &str = match &reply_meta {
                Some(reply) => crate::reply::strip_prompt_prefix(&without_threads, reply),
                None => &without_threads,
            };
            let mut images = h_flex().gap_2().justify_end().flex_wrap();
            // The message's pictures open as one gallery.
            let pics: std::rc::Rc<Vec<crate::image_preview::Pic>> = std::rc::Rc::new(
                attachments
                    .iter()
                    .filter(|a| a.is_image())
                    .map(|a| crate::image_preview::Pic::File {
                        path: a.path.clone().into(),
                        name: a.name.clone(),
                        thread: Some(item.thread_id.clone()),
                        version: 0,
                    })
                    .collect(),
            );
            let mut pic_ix = 0;
            for (ix, a) in attachments.iter().enumerate() {
                let path = std::path::PathBuf::from(&a.path);
                if !a.is_image() {
                    // A PDF or other file: opens in the side panel.
                    let (thread, open) = (item.thread_id.clone(), a.path.clone());
                    let tile = div()
                        .id(SharedString::from(format!("att-{}-{ix}", item.id)))
                        .h(px(44.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(p.border)
                        .cursor_pointer()
                        .says(command_text::words_on_a_line(&a.name, 200))
                        .on_click(move |_, window, cx| {
                            if let Some(store) = crate::windows::store_of(window, cx) {
                                store.update(cx, |s, cx| {
                                    s.open_file(thread.clone(), open.clone(), cx)
                                });
                            }
                        });
                    images = images.child(crate::attachments::file_tile(tile, &a.name, p).pr_3());
                    continue;
                }
                images = images.child(
                    div()
                        .id(SharedString::from(format!("att-{}-{ix}", item.id)))
                        .size(px(120.))
                        .rounded(px(12.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(p.border)
                        .cursor_pointer()
                        .says(command_text::words_on_a_line(&a.name, 200))
                        .child(
                            gpui_kit::img(crate::host::image_or_blank(
                                &path,
                                Some(&item.thread_id),
                            ))
                            .size_full()
                            .object_fit(gpui_kit::ObjectFit::Cover),
                        )
                        .on_click({
                            let (pics, at) = (pics.clone(), pic_ix);
                            move |_, window, cx| {
                                crate::image_preview::open_gallery(pics.to_vec(), at, window, cx)
                            }
                        })
                        .context_menu(crate::image_preview::menu(
                            crate::image_preview::Pic::File {
                                path: path.clone(),
                                name: a.name.clone(),
                                thread: Some(item.thread_id.clone()),
                                version: 0,
                            },
                        )),
                );
                pic_ix += 1;
            }
            // The person's own words stand as theirs: who sent them on is said under them.
            let is_forwarded = matches!(from, Some(MessageFrom::Forwarded { .. }));
            let sent_on = is_forwarded.then(|| {
                let words = from.as_ref().map(written_by).unwrap_or_default();
                let line = div().max_w(relative(0.82)).text_xs();
                #[cfg(all(test, feature = "test-support"))]
                let line = line.debug_selector(|| "forwarded by".into());
                line.text_color(p.muted_foreground).child(words)
            });
            v_flex()
                .items_end()
                .gap_1p5()
                .when(space_above, |d| d.pt_5())
                .children(
                    from.as_ref()
                        .filter(|from| !is_forwarded && !matches!(from, MessageFrom::Reply { .. }))
                        .map(|from| {
                            div()
                                .max_w(relative(0.82))
                                .text_xs()
                                .text_color(p.faint_foreground)
                                .child(written_by(from))
                        }),
                )
                .when(!attachments.is_empty(), |d| d.child(images))
                .when(!threads.is_empty(), |d| {
                    d.child(
                        h_flex()
                            .max_w(relative(0.82))
                            .gap_x(px(6.))
                            .gap_y(px(6.))
                            .justify_end()
                            .flex_wrap()
                            .children(threads.iter().map(|t| crate::thread_ref::chip(t, p))),
                    )
                })
                .when(!text.is_empty() || reply_meta.is_some(), |d| {
                    let group = SharedString::from(format!("user-{}", item.id));
                    let copy_id = format!("copy-user-{}", item.id);
                    let pinned = buttons::just_copied(&copy_id);
                    let fold = folded(text);
                    let fold_key = loft_protocol::ItemId(format!("fold:{}", item.id.0));
                    let open = state.is_expanded(&fold_key, false);
                    let cwd = state
                        .model
                        .as_ref()
                        .map(|m| m.thread.cwd.clone())
                        .unwrap_or_default();
                    let tether = reply_meta.as_ref().map(|reply| {
                        let target = state
                            .model
                            .as_ref()
                            .and_then(|m| crate::reply::resolve_target(&m.items, &item.id, reply));
                        let jump_thread = thread.clone();
                        crate::reply::ink_tether(&item.id, reply, target, p, move |to, _, cx| {
                            jump_thread.update(cx, |t, cx| t.jump_to(to, cx));
                        })
                    });
                    let reply_action =
                        store
                            .filter(|_| crate::reply::has_reply_content(item))
                            .map(|store| {
                                let store = store.clone();
                                let thread = thread.clone();
                                let tid = item.thread_id.clone();
                                let item_id = item.id.clone();
                                crate::reader::under_pointer(div(), group.clone()).child(
                                    buttons::glyph(SharedString::from(format!(
                                        "reply-user-{}",
                                        item.id
                                    )))
                                    .icon(IconName::Undo2)
                                    .xsmall()
                                    .tip("Reply")
                                    .accessibility_label("Reply to message")
                                    .on_click(
                                        move |_, _, cx| {
                                            let reply = {
                                                let state = thread.read(cx);
                                                state.model.as_ref().and_then(|model| {
                                                    let item = model
                                                        .items
                                                        .iter()
                                                        .find(|it| it.id == item_id)?;
                                                    crate::reply::ReplyRef::from_item(item, "You")
                                                })
                                            };
                                            let Some(reply) = reply else {
                                                return;
                                            };
                                            let tid = tid.clone();
                                            store.update(cx, |_, cx| {
                                                cx.emit(crate::store::StoreEvent::ReplyTo {
                                                    thread_id: tid,
                                                    reply,
                                                });
                                            });
                                        },
                                    ),
                                )
                            });
                    // Exactly as typed: `#` and `**` stay what they are.
                    let as_typed = |id: &str, is_folded: bool, text: &str| {
                        let id = SharedString::from(format!("{id}-{}", item.id));
                        crate::text::markdown(id, cached_plain_markdown(&item.id, is_folded, text))
                            .selectable(true)
                    };
                    // Its own document once find in the conversation has
                    // looked in it (to highlight what it found).
                    let view = match (&fold, state.markdown.get(&item.id)) {
                        (Some((first, _)), _) if !open => as_typed("user-first", true, first),
                        (_, Some(md)) => crate::text::view(md),
                        _ => as_typed("user-md", false, text),
                    };
                    let body = reply_text_view(
                        view,
                        cwd,
                        state.model.as_ref().map(|m| m.thread.id.clone()),
                        p,
                    );
                    let toggle = fold.map(|(_, hidden)| {
                        let (thread, key) = (thread.clone(), fold_key.clone());
                        let words: SharedString = match hidden {
                            _ if open => "Show less".into(),
                            0 | 1 => "Show all".into(),
                            hidden => format!("Show {hidden} more lines").into(),
                        };
                        div()
                            .id(SharedString::from(format!("fold-{}", item.id)))
                            .px_1p5()
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .text_color(p.accent)
                            .hover(|d| d.bg(p.hover))
                            .says(words.clone())
                            .child(words)
                            .on_click(move |_, _, cx| {
                                let key = key.clone();
                                thread.update(cx, |t, cx| t.toggle(key, false, cx));
                            })
                    });
                    let has_under = toggle.is_some() || extras || reply_action.is_some();
                    d.child(
                        v_flex()
                            .group(group.clone())
                            .w_full()
                            .items_end()
                            .gap_0p5()
                            .children(tether)
                            .when(!text.is_empty(), |d| {
                                d.child(
                                    div()
                                        .relative()
                                        .max_w(relative(0.82))
                                        .px_4()
                                        .py(px(9.))
                                        .rounded(px(18.))
                                        .bg(p.bubble)
                                        .text_color(p.foreground)
                                        .child(body),
                                )
                            })
                            // Under the bubble: the rest of a long one, reply,
                            // and copy on hover (or while it shows ✓).
                            .when(has_under, |d| {
                                let copy = extras.then(|| {
                                    let sent = sent.clone();
                                    div()
                                        .when(!pinned, |d| crate::reader::under_pointer(d, group))
                                        .child(
                                            buttons::copy_glyph(
                                                copy_id,
                                                "Copy message",
                                                move || sent.clone(),
                                            )
                                            .debug_selector(|| "copy the message".into()),
                                        )
                                });
                                let under = h_flex().gap_1().items_center();
                                d.child(
                                    under.children(toggle).children(reply_action).children(copy),
                                )
                            }),
                    )
                })
                .children(sent_on)
                .into_any_element()
        }

        ItemBody::AssistantMessage { text } => {
            let cwd = state
                .model
                .as_ref()
                .map(|m| m.thread.cwd.clone())
                .unwrap_or_default();
            let thread_id = state.model.as_ref().map(|m| m.thread.id.clone());
            match state.markdown.get(&item.id) {
                Some(md) => {
                    // Render streamed chunks immediately without gpui-kit's 30 Hz
                    // per-word fade timer, which otherwise repaints the entire
                    // window continuously during streaming.
                    reply_text_view(crate::text::view(md), cwd, thread_id, p).into_any_element()
                }
                None => reply_text_view(
                    crate::text::markdown(
                        SharedString::from(format!("md-{}", item.id)),
                        crate::media::set_apart(text).into_owned(),
                    ),
                    cwd,
                    thread_id,
                    p,
                )
                .into_any_element(),
            }
        }

        ItemBody::Reasoning { text } => {
            let thinking = item.status == ItemStatus::InProgress;
            let open = state.is_expanded(&item.id, false);
            let key = item.id.clone();
            let thread = thread.clone();
            // Agents end a thought with blank lines (and stream them ahead of
            // the next paragraph); drawn as they are, they leave a hole under
            // the text.
            let text = text.trim();
            let said = if thinking && text.is_empty() {
                "Thinking…".to_string()
            } else {
                reasoning_summary(text).unwrap_or_else(|| "Thought".into())
            };
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .id(SharedString::from(format!("reason-{}", item.id)))
                        .gap_1p5()
                        .items_center()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .cursor_pointer()
                        .hover(|d| d.text_color(p.foreground))
                        .unfolds(said.clone(), open)
                        .child(Icon::new(IconName::Brain).small())
                        .child(div().min_w_0().truncate().child(said))
                        .when(!text.is_empty(), |d| d.child(chevron(open)))
                        .on_click(move |_, _, cx| {
                            let key = key.clone();
                            thread.update(cx, |t, cx| t.toggle(key, false, cx));
                        }),
                )
                .when(open && !text.is_empty(), |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("reasoned-{}", item.id)))
                            .reads(crate::reader::long(text))
                            .ml(px(7.))
                            .pl_3()
                            .border_l_1()
                            .border_color(p.border)
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .child(text.to_string()),
                    )
                })
                .into_any_element()
        }

        // Something under way (a compaction): said the way "Thinking…" is.
        ItemBody::Notice { text, .. } if item.status == ItemStatus::InProgress => {
            render_doing(IconName::FoldVertical, text.clone(), p)
        }

        // Drawn in the coordinator's chat (`project::cards`), and nowhere else.
        ItemBody::Card { .. } => div().into_any_element(),

        ItemBody::Notice { level, text } => h_flex()
            .justify_center()
            .text_xs()
            .text_color(match level {
                NoticeLevel::Info => p.faint_foreground,
                NoticeLevel::Warning => p.warning,
            })
            .child(text.clone())
            .into_any_element(),

        ItemBody::Error { text } => error_line(text, p).into_any_element(),

        // Tool calls are rendered as groups (`Row::ToolGroup`).
        ItemBody::ToolCall { .. } => div().into_any_element(),
    }
}

/// What the project's threads told their coordinator, or the engine told it of them: a quiet line.
#[allow(clippy::too_many_arguments)]
fn render_news(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    ix: usize,
    p: &Palette,
    window: &Window,
    cx: &App,
) -> AnyElement {
    if !state.passing.is_line(ix) {
        return div().into_any_element();
    }
    crate::project::passing::render(thread, store, state, model, ix, p, window, cx)
}

/// The project's thread with this number.
fn sender<'a>(
    threads: &'a [loft_protocol::Thread],
    project: &loft_protocol::ProjectId,
    number: u32,
) -> Option<&'a loft_protocol::Thread> {
    threads.iter().find(|t| {
        t.project_id == *project
            && matches!(t.role, Some(ThreadRole::Thread { number: n, .. }) if n == number)
    })
}

/// What the agent was told with it, when the person lets their projects answer each other.
fn allowed(may_answer: bool) -> &'static str {
    match may_answer {
        true => " \u{b7} may be answered without asking",
        false => "",
    }
}

/// Who wrote a message that the person didn't.
fn written_by(from: &MessageFrom) -> SharedString {
    match from {
        MessageFrom::Forwarded { also_in, .. } => {
            let also = also_in.iter().map(|number| format!("t{number}"));
            let also: Vec<String> = also.collect();
            match also.is_empty() {
                true => "Forwarded by the coordinator".into(),
                false => {
                    let also = also.join(", ");
                    format!("Forwarded by the coordinator \u{b7} also in {also}").into()
                }
            }
        }
        MessageFrom::Updates { .. } => "News from the threads".into(),
        MessageFrom::Answer { .. } | MessageFrom::Allowed => "Your answer".into(),
        MessageFrom::Coordinator => "The coordinator".into(),
        MessageFrom::Thread { number } => format!("Thread t{number}").into(),
        MessageFrom::OtherProject {
            name, may_answer, ..
        } => {
            let name = command_text::words_on_a_line(name, 200);
            format!("The coordinator of {name}{}", allowed(*may_answer)).into()
        }
        MessageFrom::OtherThread {
            number,
            project,
            may_answer,
            ..
        } => {
            let project = command_text::words_on_a_line(project, 200);
            format!("Thread t{number} of {project}{}", allowed(*may_answer)).into()
        }
        MessageFrom::OtherChat { title, .. } => {
            // (Its agent named it.)
            let title =
                command_text::words_on_a_line(title, 200).replace(['"', '“', '”', '„', '‟'], "'");
            match title.trim() {
                "" => "Another of your chats".into(),
                title => format!("Your chat “{title}”").into(),
            }
        }
        MessageFrom::Automation => "An agent's automation".into(),
        MessageFrom::Reply { .. } => "You".into(),
        // (Only while it waits in line: `store::is_noise`.)
        MessageFrom::Change => "About a change to the project".into(),
    }
}

// -- turn work ---------------------------------------------------------------

/// "1m 58s", "12s", "1h 4m".
pub(crate) fn human_duration(ms: i64) -> String {
    let secs = (ms.max(0) / 1000) as u64;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, (secs % 3600) / 60),
    }
}

pub(crate) fn now_ms() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// What a running turn's agent does now, in one line that changes: the
/// steps are behind it, a press opens them above it.
#[allow(clippy::too_many_arguments)]
fn render_now_line(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    model: &ThreadModel,
    turn: &loft_protocol::Turn,
    open: bool,
    behind: &[usize],
    p: &Palette,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let Some(shown) = state.now_line.shown() else {
        return div().into_any_element();
    };
    let (mut verb, mut rest) = state.now_line.fades(cx);
    let fading = !cx.reduce_motion() && verb.min(rest) < 1.;
    if cx.reduce_motion() {
        (verb, rest) = (1., 1.);
    }
    let link = Some(shown.link).filter(|link| {
        let has_room = !crate::theme::is_narrow(window);
        has_room && !link.is_empty()
    });
    let turn_id = turn.id.clone();
    let clicked = thread.clone();
    // (Not how long it has taken: that changes every second.)
    let said = format!("{} {}", shown.verb, shown.rest).trim().to_owned();
    let can_unfold = !shown.is_still && (open || !behind.is_empty());
    let line = h_flex()
        .id(SharedString::from(format!("work-{}", turn.id.0)))
        .debug_selector(|| "now-line".into())
        .relative()
        .min_w_0()
        .max_w_full()
        .gap(px(10.))
        .items_center()
        .text_color(p.muted_foreground)
        // (While it waits the pen rests.)
        .child(ink::wave(!shown.is_still, p))
        // Register the shared 20 Hz fade clock out of flow (`absolute().size_0()`)
        // so it adds zero flex gap and never shifts the row horizontally when the
        // 180 ms fade finishes (instead of waking at 120 Hz via request_animation_frame).
        .when(fading, |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_0()
                    .child(crate::spinner::looping(
                        web_time::Duration::from_millis(180),
                        |_| div().into_any_element(),
                    )),
            )
        })
        .child(
            h_flex()
                .min_w_0()
                .gap(px(5.))
                .when(!shown.verb.is_empty(), |d| {
                    let said = match shown.is_by_hand {
                        true => ink::title(15.),
                        false => div().font_weight(FontWeight::SEMIBOLD),
                    };
                    let said = said.text_color(p.foreground).opacity(verb);
                    d.child(said.flex_none().child(shown.verb.clone()))
                })
                .children(link.map(|link| div().flex_none().opacity(rest).child(link)))
                .when(!shown.rest.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .opacity(rest)
                            .child(shown.rest.clone()),
                    )
                })
                .children((shown.others()).map(|more| div().flex_none().opacity(rest).child(more))),
        )
        .children(
            (shown.clock(state.engine_ms(cx)))
                .map(|took| div().flex_none().child(human_duration(took))),
        )
        .when(!can_unfold, |d| d.reads(said.clone()))
        .when(can_unfold, |d| {
            d.child(chevron(open))
                .cursor_pointer()
                .hover(|d| d.text_color(p.foreground))
                .unfolds(said, open)
                .on_click(move |_, _, cx| {
                    clicked.update(cx, |t, cx| t.toggle_work(&turn_id, cx));
                })
        });
    // Folded steps still show what their tools saw.
    let behind: Vec<&Item> = behind.iter().filter_map(|&i| model.items.get(i)).collect();
    v_flex()
        .w_full()
        .gap_1()
        .children(tool_pictures(&behind, &model.thread.cwd, p))
        .child(h_flex().w_full().min_w_0().child(line))
        .into_any_element()
}

/// The header over a finished turn's work, which folds under it.
fn render_work_header(
    thread: &Entity<ThreadState>,
    model: &ThreadModel,
    turn_ix: usize,
    open: bool,
    stats: &WorkStats,
    p: &Palette,
) -> AnyElement {
    let Some(turn) = model.turns.get(turn_ix) else {
        return div().into_any_element();
    };
    let elapsed = turn.ended_at_ms.unwrap_or_else(now_ms) - turn.started_at_ms;
    let turn_id = turn.id.clone();
    let thread = thread.clone();
    let clickable = stats.steps > 0;
    // A folded turn still shows the pictures its tools saw.
    let pictures = (!open)
        .then(|| {
            let work: Vec<&Item> = model
                .items
                .iter()
                .filter(|i| i.turn_id.as_ref() == Some(&turn.id) && i.parent_id.is_none())
                .collect();
            let first = work.first()?.id.clone();
            let pics: Vec<_> = work
                .iter()
                .flat_map(|i| tool_pics(i, &model.thread.cwd))
                .collect();
            (!pics.is_empty())
                .then(|| crate::image_preview::strip(format!("work-pics-{first}"), pics, p))
        })
        .flatten();
    let took = human_duration(elapsed);
    let said = match stats.label() {
        Some(done) => format!("{done} · {took}"),
        None => format!("Thought for {took}"),
    };
    let header = h_flex().w_full().min_w_0().child(
        h_flex()
            .id(SharedString::from(format!("work-{}", turn.id.0)))
            .min_w_0()
            .gap(px(6.))
            .items_center()
            .text_sm()
            .text_color(p.muted_foreground)
            .when(!clickable, |d| d.reads(said.clone()))
            .child(div().min_w_0().truncate().child(said.clone()))
            .when(clickable, |d| {
                d.child(chevron(open))
                    .cursor_pointer()
                    .hover(|d| d.text_color(p.foreground))
                    .unfolds(said, open)
                    .on_click(move |_, _, cx| {
                        thread.update(cx, |t, cx| t.toggle_work(&turn_id, cx));
                    })
            }),
    );
    match pictures {
        Some(pictures) => v_flex()
            .w_full()
            .gap_1()
            .child(header)
            .child(pictures)
            .into_any_element(),
        None => header.into_any_element(),
    }
}

fn is_failed(item: &Item) -> bool {
    item.status == ItemStatus::Failed
        || matches!(&item.body, ItemBody::ToolCall { is_error: true, .. })
}

/// Stop ended this step. Agents say then that it failed, or that it was
/// refused, and end the turn right after.
pub(crate) fn was_stopped(model: &ThreadModel, item: &Item) -> bool {
    const AFTER: i64 = 2000;
    if item.status != ItemStatus::Declined && !is_failed(item) {
        return false;
    }
    let turn = (model.turns.iter().rev()).find(|turn| Some(&turn.id) == item.turn_id.as_ref());
    let ended = turn.filter(|turn| turn.status == TurnStatus::Interrupted);
    let asked = (model.request_for_item(&item.id)).and_then(|request| request.decision);
    ended
        .and_then(|turn| turn.ended_at_ms)
        .is_some_and(|ended| item.updated_at_ms.saturating_add(AFTER) >= ended)
        && !matches!(asked, Some(DecisionKind::Deny | DecisionKind::DenyAndStop))
}

/// "Read 2 files, ran 1 command · 1 failed · 12s".
fn folded_label(tools: &[&Item]) -> String {
    let of = |status: ItemStatus| tools.iter().filter(move |item| item.status == status);
    let declined = of(ItemStatus::Declined).count();
    let runs = of(ItemStatus::InProgress).count();
    let failed = (tools.iter())
        .filter(|item| item.status != ItemStatus::Declined && is_failed(item))
        .count();
    let done: Vec<&Item> = (tools.iter().copied())
        .filter(|item| !matches!(item.status, ItemStatus::Declined | ItemStatus::InProgress))
        .collect();
    let mut said = vec![summarize(&done)];
    for (n, what) in [
        (failed, "failed"),
        (declined, "not allowed"),
        (runs, "running"),
    ] {
        said.push(if n > 0 {
            format!("{n} {what}")
        } else {
            String::new()
        });
    }
    let began = tools.iter().filter_map(|item| item.started_at_ms).min();
    let ended = tools.iter().map(|item| item.updated_at_ms).max();
    let took = began.zip(ended).map_or(0, |(began, ended)| ended - began);
    if runs == 0 && took >= 1000 {
        said.push(human_duration(took));
    }
    said.retain(|part| !part.is_empty());
    if tools.is_empty() {
        return "Thought".to_owned();
    }
    said.join(" · ")
}

/// Steps of a running turn that something else came after, folded: like the
/// line over a finished turn's work.
fn render_work_rollup(
    thread: &Entity<ThreadState>,
    model: &ThreadModel,
    key: &loft_protocol::ItemId,
    steps: &[usize],
    expanded: bool,
    p: &Palette,
) -> AnyElement {
    let steps = steps.iter().filter_map(|&i| model.items.get(i));
    let tools: Vec<&Item> = steps
        .filter(|item| matches!(item.body, ItemBody::ToolCall { .. }))
        .collect();
    let toggle_key = key.clone();
    let thread = thread.clone();
    let label = folded_label(&tools);
    let line = h_flex()
        .id(SharedString::from(format!("rollup-{}", key.0)))
        .min_w_0()
        .max_w_full()
        .gap(px(6.))
        .items_center()
        .text_sm()
        .text_color(p.muted_foreground)
        .cursor_pointer()
        .hover(|d| d.text_color(p.foreground))
        .unfolds(label.clone(), expanded)
        .child(div().min_w_0().truncate().child(label))
        .child(chevron(expanded))
        .on_click(move |_, _, cx| {
            let key = toggle_key.clone();
            thread.update(cx, |t, cx| t.toggle_rollup(key, cx));
        });
    // Folded steps still show what their tools saw.
    let pictures = (!expanded)
        .then(|| tool_pictures(&tools, &model.thread.cwd, p))
        .flatten();
    v_flex()
        .w_full()
        .gap_1()
        .child(h_flex().w_full().min_w_0().child(line))
        .children(pictures)
        .into_any_element()
}

/// One paired step on a turn's vertical timeline rail: an optional thought
/// coupled with the tool call(s) it immediately triggered.
#[allow(clippy::too_many_arguments)]
fn render_work_step(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    reasoning: Option<usize>,
    tools: &[usize],
    active: bool,
    first: bool,
    last: bool,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let tool_items: Vec<&Item> = tools.iter().filter_map(|&i| model.items.get(i)).collect();
    let tools_running = tool_items
        .iter()
        .any(|i| i.status == ItemStatus::InProgress);
    let tools_failed = (tool_items.iter()).any(|i| is_failed(i) && !was_stopped(model, i));

    // Vertical timeline rail with dot aligned to the first line of content.
    let dot_center_y = 14.0_f32;
    let rail = div()
        .w(px(16.))
        .flex_none()
        .relative()
        .when(!first, |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(5.))
                    .top_0()
                    .w(px(1.))
                    .h(px(dot_center_y))
                    .bg(p.border),
            )
        })
        .when(!last, |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(5.))
                    .top(px(dot_center_y))
                    .bottom_0()
                    .w(px(1.))
                    .bg(p.border),
            )
        })
        .child(if active {
            div()
                .absolute()
                .left(px(2.))
                .top(px(dot_center_y - 3.5))
                .size(px(7.))
                .rounded_full()
                .bg(p.red)
        } else if tools_failed {
            div()
                .absolute()
                .left(px(2.5))
                .top(px(dot_center_y - 3.))
                .size(px(6.))
                .rounded_full()
                .bg(p.danger)
        } else {
            div()
                .absolute()
                .left(px(2.5))
                .top(px(dot_center_y - 3.))
                .size(px(6.))
                .rounded_full()
                .bg(p.page)
                .border_1()
                .border_color(p.muted_foreground.opacity(0.55))
        });

    let mut body = v_flex().flex_1().min_w_0().pt(px(4.)).pb(px(6.)).gap_1p5();

    if let Some(r_ix) = reasoning
        && let Some(item) = model.items.get(r_ix)
        && let ItemBody::Reasoning { text } = &item.body
    {
        let thinking = item.status == ItemStatus::InProgress;
        let open = state.is_expanded(&item.id, false);
        let key = item.id.clone();
        let thread_h = thread.clone();
        let text = text.trim();
        let (preview, truncated) = if thinking && text.is_empty() {
            ("Thinking…".to_string(), false)
        } else {
            reasoning_preview(text).unwrap_or_else(|| ("Thought".into(), false))
        };
        let shown = if open && truncated { text } else { &preview };
        body = body.child(
            h_flex()
                .id(SharedString::from(format!("reason-{}", item.id)))
                .gap_1p5()
                .items_start()
                .text_sm()
                .text_color(if active {
                    p.foreground
                } else {
                    p.muted_foreground
                })
                .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                .when(!truncated, |d| d.reads(shown.to_owned()))
                .when(truncated, |d| {
                    d.cursor_pointer()
                        .unfolds(shown.to_owned(), open)
                        .hover(|d| d.text_color(p.foreground))
                        .on_click(move |_, _, cx| {
                            let key = key.clone();
                            thread_h.update(cx, |t, cx| t.toggle(key, false, cx));
                        })
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(styled_reasoning(shown, active, p)),
                )
                .when(truncated, |d| {
                    d.child(div().pt(px(3.)).flex_none().child(chevron(open)))
                }),
        );
    }

    if tool_items.len() == 1 {
        body = body.child(tool_line(thread, store, state, model, tool_items[0], p, cx));
    } else if tool_items.len() > 1 {
        let key = loft_protocol::ItemId(format!("group:{}", tool_items[0].id.0));
        let open = state.is_expanded(&key, false);
        let toggle_key = key.clone();
        let thread_h = thread.clone();
        let summary = summarize(&tool_items);
        let pill = h_flex().child(
            h_flex()
                .id(SharedString::from(format!("group-{key}")))
                .flex_none()
                .gap_1p5()
                .items_center()
                .px_2()
                .py(px(2.))
                .rounded(px(6.))
                .border_1()
                .border_color(if tools_running {
                    p.accent.opacity(0.45)
                } else if tools_failed {
                    p.danger.opacity(0.4)
                } else {
                    p.border
                })
                .bg(p.muted.opacity(0.45))
                .text_xs()
                .text_color(if tools_running {
                    p.foreground
                } else {
                    p.muted_foreground
                })
                .cursor_pointer()
                .hover(|d| d.bg(p.hover).text_color(p.foreground))
                .unfolds(summary.clone(), open)
                .child(status_icon(tools_running, tools_failed, false, p))
                .child(summary)
                .child(chevron(open))
                .on_click(move |_, _, cx| {
                    let key = toggle_key.clone();
                    thread_h.update(cx, |t, cx| t.toggle(key, false, cx));
                }),
        );
        body = body.child(pill);
        if open {
            let mut list = v_flex()
                .gap_1()
                .pl_2()
                .ml(px(4.))
                .border_l_1()
                .border_color(p.border);
            for item in &tool_items {
                list = list.child(tool_line(thread, store, state, model, item, p, cx));
            }
            body = body.child(list);
        }
    }

    let cwd = model.thread.cwd.as_str();
    if !tool_items.is_empty()
        && let Some(pictures) = tool_pictures(&tool_items, cwd, p)
    {
        body = body.child(pictures);
    }

    h_flex()
        .w_full()
        .items_stretch()
        .child(rail)
        .child(body)
        .into_any_element()
}

/// What is going on right now.
fn render_doing(icon: IconName, what: String, p: &Palette) -> AnyElement {
    h_flex()
        .gap(px(10.))
        .items_center()
        .text_color(p.muted_foreground)
        .child(ink::wave(true, p))
        .child(Icon::new(icon).small())
        .child(what)
        .into_any_element()
}

/// What a queued message's fold is kept under, before its id.
pub(crate) const QUEUED: &str = "queued:";
/// So much of an agent's message shows at first.
const QUEUED_LINES: usize = 12;
const QUEUED_CHARS: usize = 1200;

/// A message in the queue that the person didn't write. Sent by their press, it may do all that the chat may, whatever the agent that wrote it
/// may do. So it says who that was and why it waits, and is sent only from where all of it can be read.
#[allow(clippy::too_many_arguments)]
fn queued_by_an_agent(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    store: &Entity<AppStore>,
    model: &ThreadModel,
    q: &loft_protocol::QueuedMessage,
    waits: bool,
    may_send: bool,
    (thumbs, moves): (Option<gpui_kit::Div>, gpui_kit::Div),
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let id = q.id;
    let who: SharedString = match &q.from {
        Some(MessageFrom::Thread { number }) => {
            let threads = &store.read(cx).workspace.threads;
            let title = sender(threads, &model.thread.project_id, *number).map(|t| {
                let title = command_text::words_on_a_line(&t.title, 200);
                format!("t{number} · {}", title.trim())
            });
            title.map_or_else(|| format!("Thread t{number}").into(), SharedString::from)
        }
        // What the coordinator adds stands with the rest, or it could be cut off unseen.
        Some(MessageFrom::Forwarded { .. }) => "Forwarded by the coordinator".into(),
        Some(from) => written_by(from),
        None => "An agent's work goes on".into(),
    };
    let why = match (q.is_held, waits) {
        (true, _) => "Waits for you: this chat may do more than the agent that wrote it",
        (false, true) => "Waits for you",
        (false, false) => "Queued",
    };
    let mut text = q.text.trim().to_owned();
    if let Some(MessageFrom::Forwarded {
        note: Some(note), ..
    }) = &q.from
    {
        text.push_str(&format!("\n\nThe coordinator adds: {}", note.trim()));
    }
    let is_long = text.lines().count() > QUEUED_LINES || text.chars().count() > QUEUED_CHARS;
    let key = loft_protocol::ItemId(format!("{QUEUED}{id}"));
    let is_whole = !is_long || state.is_expanded(&key, false);
    let shown = match is_whole {
        true => command_text::words(&text),
        false => {
            let start: String = text.chars().take(QUEUED_CHARS).collect();
            let lines: Vec<&str> = start.lines().take(QUEUED_LINES).collect();
            format!("{}…", command_text::words(&lines.join("\n")))
        }
    };
    let button = |what: &'static str, look: fn(SharedString) -> Button| {
        let button = look(SharedString::from(format!("queued-{what}-{id}")));
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(move || format!("queued {what}"));
        button
    };
    let card = loft_protocol::RequestId(format!("queued-{}-{id}", state.id));
    let press =
        |act: fn(&mut AppStore, loft_protocol::ThreadId, u64, &mut gpui_kit::Context<AppStore>)| {
            let (store, thread_id, card) = (store.clone(), state.id.clone(), card.clone());
            move |e: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                // The second press of a double-click was for the button that stood here before.
                if e.click_count() > 1 || crate::just_came::ignores(&store, &card, e, cx) {
                    return;
                }
                let thread_id = thread_id.clone();
                store.update(cx, |s, cx| act(s, thread_id, id, cx));
            }
        };
    let buttons = h_flex()
        .gap_2()
        .items_center()
        .justify_end()
        .text_color(p.muted_foreground)
        .child(moves)
        .child(
            (button("Remove", buttons::glyph_on_row)
                .icon(IconName::Trash)
                .tip("Remove"))
            .on_click(press(|s, thread, id, cx| s.dequeue(&thread, id, cx))),
        )
        .child(div().flex_1())
        .when(!is_whole, |d| {
            let thread = thread.clone();
            d.child(
                button("Show All", buttons::soft)
                    .on_row()
                    .label("Show All")
                    .on_click(move |_, _, cx| {
                        let key = key.clone();
                        thread.update(cx, |t, cx| t.toggle(key, false, cx));
                    }),
            )
        })
        .when(is_whole && may_send, |d| {
            let look = match waits {
                true => buttons::main,
                false => buttons::soft,
            };
            let send = button("Send", look).on_row().label("Send");
            d.child(send.on_click(press(|s, thread, id, cx| s.send_queued_now(thread, id, cx))))
        });
    let (dropped, thread_id) = (store.clone(), state.id.clone());
    let accent = p.accent;
    let sheet = v_flex()
        .id(SharedString::from(format!("queued-card-{id}")))
        .relative()
        .child(crate::just_came::guard(store, &card, cx))
        .drag_over::<crate::workspace::DraggedQueued>(move |d, _, _, _| d.bg(accent.opacity(0.1)))
        .on_drop(move |d: &crate::workspace::DraggedQueued, _, cx| {
            if d.thread_id == thread_id {
                dropped.update(cx, |s, cx| s.move_queued(&thread_id, d.id, id, cx));
            }
        })
        .w_full()
        .p(px(18.))
        .gap(px(9.));
    #[cfg(all(test, feature = "test-support"))]
    let sheet = sheet.debug_selector(|| "queued by an agent".into());
    sheet
        .map(|d| match waits {
            true => d.child(ink::sheet(p.red, p)),
            false => (d.border_1().border_dashed())
                .border_color(p.border)
                .rounded(px(16.)),
        })
        .child(
            v_flex()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(who),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(if waits { p.red } else { p.muted_foreground })
                        .child(why),
                ),
        )
        .children(thumbs)
        .child(div().min_w_0().text_sm().child(shown))
        .child(buttons)
        .into_any_element()
}

/// A message an agent wrote that waits, where it will land in the
/// conversation. (The person's own stand over the message box:
/// `workspace/box_parts.rs`.)
fn render_queued(
    thread: &Entity<ThreadState>,
    state: &ThreadState,
    store: &Entity<AppStore>,
    model: &ThreadModel,
    id: u64,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    use gpui_kit::StyledImage as _;
    let queue = &model.queue;
    let Some(ix) = queue.iter().position(|m| m.id == id) else {
        return div().into_any_element();
    };
    let q = &queue[ix];
    let thread_id = &state.id;
    // The queue moves on by itself only after a turn that completed.
    let running = model.running_turn().is_some();
    let prev_id = ix.checked_sub(1).map(|i| queue[i].id);
    let next_id = queue.get(ix + 1).map(|m| m.id);
    let mut thumbs = h_flex().gap_1p5().flex_wrap().justify_end();
    for (n, image) in q.attachments.iter().enumerate() {
        if !image.is_image() {
            let tile = div()
                .id(SharedString::from(format!("queued-{id}-img-{n}")))
                .h(px(44.))
                .rounded(px(8.))
                .border_1()
                .border_color(p.border);
            thumbs = thumbs.child(crate::attachments::file_tile(tile, &image.name, p).pr_3());
            continue;
        }
        thumbs = thumbs.child(
            div()
                .id(SharedString::from(format!("queued-{id}-img-{n}")))
                .size(px(44.))
                .rounded(px(8.))
                .overflow_hidden()
                .border_1()
                .border_color(p.border)
                .child(
                    gpui_kit::img(crate::host::image_or_blank(
                        std::path::Path::new(&image.path),
                        Some(thread_id),
                    ))
                    .size_full()
                    .object_fit(gpui_kit::ObjectFit::Cover),
                ),
        );
    }
    let action = |name: &str, icon: Option<IconName>, label: Option<&'static str>| {
        h_flex()
            .id(SharedString::from(format!("{name}-{id}")))
            .gap_1()
            .items_center()
            .px_1p5()
            .py(px(3.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_xs()
            .text_color(p.muted_foreground)
            .hover(|d| d.bg(p.hover).text_color(p.foreground))
            .children(icon.map(|i| Icon::new(i).xsmall()))
            .children(label)
    };
    let tip = |text: &'static str| {
        move |window: &mut Window, cx: &mut App| {
            gpui_kit::component::tooltip::Tooltip::new(text).build(window, cx)
        }
    };
    // Each button acts on this message in this thread's queue.
    let on = |act: fn(
        &mut AppStore,
        loft_protocol::ThreadId,
        u64,
        u64,
        &mut gpui_kit::Context<AppStore>,
    ),
              other: u64| {
        let (store, thread_id) = (store.clone(), thread_id.clone());
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            let thread_id = thread_id.clone();
            store.update(cx, |s, cx| act(s, thread_id, id, other, cx));
        }
    };
    let moves = h_flex()
        .when_some(prev_id, |d, prev_id| {
            d.child(
                action("queued-up", Some(IconName::ChevronUp), None)
                    .says("Move up")
                    .tooltip(tip("Move up"))
                    .on_click(on(
                        |s, thread, id, to, cx| s.move_queued(&thread, id, to, cx),
                        prev_id,
                    )),
            )
        })
        .when_some(next_id, |d, next_id| {
            d.child(
                action("queued-down", Some(IconName::ChevronDown), None)
                    .says("Move down")
                    .tooltip(tip("Move down"))
                    .on_click(on(
                        |s, thread, id, to, cx| s.move_queued(&thread, id, to, cx),
                        next_id,
                    )),
            )
        });
    let may_send = !running || crate::model_picker::can_steer(&model.thread.harness);
    // The last turn was stopped or failed: nothing goes by itself.
    let waits = q.is_held || (!running && ix == 0);
    let thumbs = (!q.attachments.is_empty()).then_some(thumbs);
    let parts = (thumbs, moves);
    queued_by_an_agent(
        thread, state, store, model, q, waits, may_send, parts, p, cx,
    )
}

/// The agent's usage limit stopped the thread: say when it resets, and
/// offer to carry on then (or show that it will, with a way out).
fn render_limit(
    thread_id: &loft_protocol::ThreadId,
    store: &Entity<AppStore>,
    model: &ThreadModel,
    p: &Palette,
) -> AnyElement {
    let Some(limit) = model.thread.limit else {
        return div().into_any_element();
    };
    let resets = limit
        .resets_at_ms
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(crate::info_cards::local_time);
    let past = limit
        .resets_at_ms
        .is_some_and(|at| at <= chrono::Utc::now().timestamp_millis());
    let what = match (&resets, limit.resume, past) {
        (Some(at), true, _) => format!("Usage limit reached. Carries on by itself at {at}."),
        (Some(at), false, true) => format!("Usage limit reached. It reset at {at}."),
        (Some(at), false, false) => format!("Usage limit reached. Resets {at}."),
        (None, ..) => "Usage limit reached.".to_owned(),
    };
    let button = |name: &'static str, label: &'static str, on: bool| {
        let (store, thread_id) = (store.clone(), thread_id.clone());
        buttons::soft(name)
            .low()
            .label(label)
            .on_click(move |_, _, cx| {
                let thread_id = thread_id.clone();
                store.update(cx, |s, cx| s.resume_at_reset(thread_id, on, cx));
            })
    };
    h_flex()
        .gap_2()
        .items_center()
        .text_sm()
        .text_color(p.muted_foreground)
        .child(Icon::new(IconName::Hourglass).small())
        .child(div().min_w_0().child(what))
        .when(resets.is_some() && !limit.resume && !past, |d| {
            d.child(button("limit-resume", "Carry on at reset", true))
        })
        .when(limit.resume, |d| {
            d.child(button("limit-resume-off", "Cancel", false))
        })
        .into_any_element()
}

/// Its worktree's work is all in the base branch: offer to clean it up.
/// Or it was: say so, and that the next message makes a new one.
fn render_worktree(
    thread_id: &loft_protocol::ThreadId,
    store: &Entity<AppStore>,
    model: &ThreadModel,
    cfg: &loft_config::WorktreeConfig,
    extras: bool,
    p: &Palette,
) -> AnyElement {
    use loft_protocol::ThreadWorkspace;
    let button = |name: &'static str, label: &'static str, restore: bool| {
        let (store, thread_id) = (store.clone(), thread_id.clone());
        buttons::soft(name)
            .low()
            .debug_selector(|| name.into())
            .label(label)
            .on_click(move |_, _, cx| {
                let thread_id = thread_id.clone();
                store.update(cx, |s, cx| {
                    if restore {
                        s.restore_branch(thread_id, cx)
                    } else {
                        s.clean_up_worktree(thread_id, cx)
                    }
                });
            })
    };
    let row = h_flex()
        .gap_2()
        .items_center()
        .text_sm()
        .text_color(p.muted_foreground)
        .child(Icon::new(IconName::GitMerge).small());
    match &model.thread.workspace {
        ThreadWorkspace::Worktree { base, .. } if model.thread.landed && cfg.cleans_up() => {
            let label = if cfg.delete_branch {
                "Clean up worktree and branch"
            } else {
                "Clean up worktree"
            };
            row.child(
                div()
                    .min_w_0()
                    .child(format!("Everything in this worktree is in {base}.")),
            )
            .child(button("worktree-clean-up", label, false))
            .into_any_element()
        }
        ThreadWorkspace::Released { base, tip, .. } => row
            .child(div().min_w_0().child(format!(
                "Worktree removed: its work is in {base}. Your next message makes a new one from {base}."
            )))
            .when(tip.is_some() && extras, |d| {
                d.child(button("worktree-restore-branch", "Restore branch", true))
            })
            .into_any_element(),
        _ => div().into_any_element(),
    }
}

/// The turn is over, but work the agent started in the background isn't:
/// say what it's waiting on.
fn render_waiting(tasks: &[String], p: &Palette) -> AnyElement {
    let what = match tasks {
        // They are done, and it says next what came of them.
        [] => "the agent's word on its background work".to_owned(),
        [one] => one.clone(),
        many => format!("{} background tasks", many.len()),
    };
    let row = h_flex()
        .gap_1p5()
        .items_center()
        .text_sm()
        .text_color(p.muted_foreground)
        .child(Icon::new(IconName::Hourglass).small())
        .child(div().flex_none().child("Waiting on"))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(p.foreground)
                .child(what),
        );
    crate::spinner::looping(web_time::Duration::from_millis(1800), |at| {
        row.opacity(gpui_kit::pulsating_between(0.5, 1.0)(at))
            .into_any_element()
    })
    .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineStyle {
    Code,
    Bold,
}

/// Strip light inline Markdown (`**bold**`, `` `code` ``, leading `# ` headers)
/// from reasoning text and return non-overlapping highlight spans.
fn parse_inline_reasoning(text: &str) -> (String, Vec<(std::ops::Range<usize>, InlineStyle)>) {
    let mut out = String::with_capacity(text.len());
    let mut spans = Vec::new();
    for (line_ix, raw_line) in text.split('\n').enumerate() {
        if line_ix > 0 {
            out.push('\n');
        }
        let trimmed = raw_line.trim_start();
        let (line, is_heading) = {
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
                (&trimmed[hashes + 1..], true)
            } else {
                (raw_line, false)
            }
        };
        let line_start = out.len();
        let mut rest = line;
        while !rest.is_empty() {
            if let Some(after_open) = rest.strip_prefix('`')
                && let Some(close) = after_open.find('`')
                && close > 0
            {
                let start = out.len();
                out.push_str(&after_open[..close]);
                spans.push((start..out.len(), InlineStyle::Code));
                rest = &after_open[close + 1..];
                continue;
            }
            if let Some(after_open) = rest.strip_prefix("**")
                && let Some(close) = after_open.find("**")
                && close > 0
            {
                let start = out.len();
                out.push_str(&after_open[..close]);
                spans.push((start..out.len(), InlineStyle::Bold));
                rest = &after_open[close + 2..];
                continue;
            }
            let ch = rest.chars().next().expect("non-empty");
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
        if is_heading
            && out.len() > line_start
            && spans.last().is_none_or(|(r, _)| r.end <= line_start)
        {
            spans.push((line_start..out.len(), InlineStyle::Bold));
        }
    }
    (out, spans)
}

fn styled_reasoning(text: &str, active: bool, p: &Palette) -> gpui_kit::StyledText {
    let (plain, spans) = parse_inline_reasoning(text);
    let highlights = spans.into_iter().map(|(range, kind)| {
        let style = match kind {
            InlineStyle::Code => gpui_kit::HighlightStyle {
                color: Some(if active {
                    p.foreground
                } else {
                    p.foreground.opacity(0.85)
                }),
                background_color: Some(p.foreground.opacity(0.08)),
                ..Default::default()
            },
            InlineStyle::Bold => gpui_kit::HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                color: Some(p.foreground),
                ..Default::default()
            },
        };
        (range, style)
    });
    gpui_kit::StyledText::new(plain).with_highlights(highlights)
}

/// Show short thoughts in full (no ellipsis, no chevron); fold genuinely long
/// or multi-paragraph thoughts to a clean preview (`truncated = true`).
fn reasoning_preview(text: &str) -> Option<(String, bool)> {
    const INLINE_MAX_CHARS: usize = 320;
    const INLINE_MULTI_PARA_MAX_CHARS: usize = 220;
    const INLINE_MAX_LINES: usize = 3;
    const PREVIEW_MAX_CHARS: usize = 240;

    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let non_empty_lines = text.lines().filter(|l| !l.trim().is_empty()).count();
    let total_chars = text.chars().count();
    let multi_para = text.contains("\n\n");
    let max_inline = if multi_para {
        INLINE_MULTI_PARA_MAX_CHARS
    } else {
        INLINE_MAX_CHARS
    };
    if non_empty_lines <= INLINE_MAX_LINES && total_chars <= max_inline {
        return Some((text.to_string(), false));
    }

    let first_para = text.split("\n\n").next().unwrap_or(text).trim();
    let first_lines = first_para.lines().filter(|l| !l.trim().is_empty()).count();
    if first_lines <= 2 && first_para.chars().count() <= PREVIEW_MAX_CHARS {
        return Some((first_para.to_string(), true));
    }
    let clipped = trim_reasoning_line(first_para, PREVIEW_MAX_CHARS);
    Some((clipped, true))
}

fn trim_reasoning_line(text: &str, max_chars: usize) -> String {
    const MIN_SENTENCE_CHARS: usize = 32;
    const MIN_WORD_BREAK_CHARS: usize = 30;

    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let cap_byte = text
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    let head = &text[..cap_byte];

    let mut sentence_end = None;
    let mut chars_seen = 0usize;
    let mut iter = head.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        chars_seen += 1;
        if chars_seen >= MIN_SENTENCE_CHARS
            && matches!(ch, '.' | '!' | '?')
            && iter.peek().is_none_or(|&(_, next)| next.is_whitespace())
        {
            sentence_end = Some(idx + ch.len_utf8());
        }
    }
    if let Some(end) = sentence_end {
        return head[..end].trim_end().to_string();
    }

    let mut cut = match head.rfind(char::is_whitespace) {
        Some(ws) if head[..ws].chars().count() >= MIN_WORD_BREAK_CHARS => ws,
        _ => cap_byte,
    };
    let mut trimmed = head[..cut].trim_end();
    if trimmed.matches('`').count() % 2 == 1
        && let Some(bt) = trimmed.rfind('`')
        && trimmed[..bt].chars().count() >= MIN_WORD_BREAK_CHARS
    {
        cut = bt;
        trimmed = head[..cut].trim_end();
    }
    if trimmed.matches("**").count() % 2 == 1
        && let Some(bold) = trimmed.rfind("**")
        && trimmed[..bold].chars().count() >= MIN_WORD_BREAK_CHARS
    {
        cut = bold;
        trimmed = head[..cut].trim_end();
    }
    let trimmed = trimmed.trim_end_matches(|c: char| {
        matches!(c, ',' | ';' | ':' | '-' | '(' | '[' | '`') || c.is_whitespace()
    });
    format!("{trimmed}…")
}

/// A thought's first line as a clean label ("Checking the parser"), used for
/// standalone collapsed reasoning rows (e.g. in the subagent panel).
fn reasoning_summary(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("• "))
        .unwrap_or(line);
    let line = line.trim_matches(|c: char| matches!(c, '*' | '#' | '_' | '>') || c.is_whitespace());
    if line.is_empty() {
        return None;
    }
    Some(trim_reasoning_line(line, 110))
}

// -- tool activity -----------------------------------------------------------

pub(crate) fn render_tool_group(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    items: &[&Item],
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let cwd = model.thread.cwd.as_str();
    let running = items.iter().any(|i| i.status == ItemStatus::InProgress);
    // The group's own open state: not the first tool's (they used to share
    // a key, so opening one opened the other).
    let key = loft_protocol::ItemId(format!("group:{}", items[0].id.0));

    let mut col = v_flex().gap_1();
    if items.len() > 1 && items.iter().all(|i| crate::store::is_agent(i)) {
        col = col.child(agents_group(thread, store, state, model, items, p, cx));
    } else if items.len() == 1 {
        col = col.child(tool_line(thread, store, state, model, items[0], p, cx));
    } else {
        // Closed until opened: opening while a command runs and closing
        // when it ends made the list jump with every command.
        let open = state.is_expanded(&key, false);
        let thread_h = thread.clone();
        let toggle_key = key.clone();
        let summary = summarize(items);
        col = col.child(
            h_flex()
                .id(SharedString::from(format!("group-{key}")))
                .gap_1p5()
                .items_center()
                .text_sm()
                .text_color(p.muted_foreground)
                .cursor_pointer()
                .hover(|d| d.text_color(p.foreground))
                .unfolds(summary.clone(), open)
                .child(status_icon(running, false, false, p))
                .child(summary)
                .child(chevron(open))
                .on_click(move |_, _, cx| {
                    let key = toggle_key.clone();
                    thread_h.update(cx, |t, cx| t.toggle(key, false, cx));
                }),
        );
        if open {
            let mut list = v_flex()
                .gap_1()
                .pl(px(7.))
                .ml(px(7.))
                .border_l_1()
                .border_color(p.border);
            for item in items {
                list = list.child(tool_line(thread, store, state, model, item, p, cx));
            }
            col = col.child(list);
        }
    }
    if let Some(pictures) = tool_pictures(items, cwd, p) {
        col = col.child(pictures);
    }
    col.into_any_element()
}

/// The pictures a tool call saw: what it answered with (an image file it
/// read, a screenshot), else, for an agent that says only which image it
/// looked at, that file.
pub(crate) fn tool_pics(item: &Item, cwd: &str) -> Vec<crate::image_preview::Pic> {
    use crate::image_preview::Pic;
    let ItemBody::ToolCall {
        tool,
        tool_kind,
        input,
        is_error,
        images,
        ..
    } = &item.body
    else {
        return Vec::new();
    };
    let thread = Some(item.thread_id.clone());
    let read = (*tool_kind == ToolKind::FileRead)
        .then(|| {
            ["file_path", "path", "Path", "notebook_path"]
                .iter()
                .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
        })
        .flatten()
        .filter(|path| !path.trim().is_empty());
    if !images.is_empty() {
        let name = read
            .and_then(|path| std::path::Path::new(path).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tool_label(tool));
        return images
            .iter()
            .filter(|a| a.is_image())
            .map(|a| Pic::File {
                path: a.path.clone().into(),
                name: name.clone(),
                thread: thread.clone(),
                version: 0,
            })
            .collect();
    }
    if *is_error || item.status != ItemStatus::Completed {
        return Vec::new();
    }
    let Some(path) = read.filter(|path| {
        let lower = path.to_ascii_lowercase();
        [".png", ".jpg", ".jpeg", ".gif", ".webp"]
            .iter()
            .any(|ext| lower.ends_with(ext))
    }) else {
        return Vec::new();
    };
    let path = std::path::Path::new(cwd).join(path);
    vec![Pic::file(path, thread)]
}

/// Thumbnails of what `items` saw, if they saw any pictures.
fn tool_pictures(items: &[&Item], cwd: &str, p: &Palette) -> Option<AnyElement> {
    let pics: Vec<_> = items.iter().flat_map(|i| tool_pics(i, cwd)).collect();
    (!pics.is_empty())
        .then(|| crate::image_preview::strip(format!("pics-{}", items[0].id), pics, p))
}

/// Several agents started together (subagents and/or threads): their
/// logos stacked and a count, then their cards, open while any runs.
fn agents_group(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    items: &[&Item],
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let live = store_live(store, model, cx);
    // (agent harness, running, failed) per card.
    let looks: Vec<(String, bool, bool)> = items
        .iter()
        .map(|item| {
            let running = crate::store::agent_running(item, &live);
            let spawned = match &item.body {
                ItemBody::ToolCall {
                    tool,
                    title,
                    output,
                    ..
                } if crate::store::is_spawn_thread(tool, title) => output
                    .as_deref()
                    .and_then(crate::store::spawned_thread_id)
                    .and_then(|id| {
                        store
                            .read(cx)
                            .workspace
                            .threads
                            .iter()
                            .find(|t| t.id == id)
                            .map(loft_protocol::Thread::without_commands)
                    }),
                _ => None,
            };
            let harness = spawned
                .as_ref()
                .map(|t| t.harness.as_str().to_owned())
                .unwrap_or_else(|| model.thread.harness.as_str().to_owned());
            let failed = match &spawned {
                Some(t) => t.status == ThreadStatus::Error,
                None => {
                    matches!(item.status, ItemStatus::Failed)
                        || matches!(&item.body, ItemBody::ToolCall { is_error: true, .. })
                }
            };
            (harness, running, failed)
        })
        .collect();
    let running = looks.iter().filter(|l| l.1).count();
    let failed = looks.iter().filter(|l| !l.1 && l.2).count();
    let done = looks.len() - running - failed;
    let all_threads = items.iter().all(|i| {
        matches!(&i.body, ItemBody::ToolCall { tool, title, .. }
            if crate::store::is_spawn_thread(tool, title))
    });
    let noun = if all_threads { "threads" } else { "agents" };
    let summary = [(running, "running"), (done, "done"), (failed, "failed")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, w)| format!("{n} {w}"))
        .collect::<Vec<_>>()
        .join(" · ");
    let key = loft_protocol::ItemId(format!("agents:{}", items[0].id.0));
    let open = state.is_expanded(&key, running > 0);
    // Logos overlapping, like a stack of cards.
    let mut stack = h_flex().flex_none().items_center();
    for (ix, (harness, _, _)) in looks.iter().take(3).enumerate() {
        stack = stack.child(
            div()
                .size(px(26.))
                .when(ix > 0, |d| d.ml(px(-9.)))
                .rounded_full()
                .bg(p.muted)
                .border_2()
                .border_color(p.page)
                .flex()
                .items_center()
                .justify_center()
                .child(crate::brand::agent_logo(harness, px(14.), p)),
        );
    }
    let thread_h = thread.clone();
    let toggle_key = key.clone();
    let default_open = running > 0;
    let header = h_flex()
        .id(SharedString::from(format!("agents-{}", items[0].id)))
        .gap_3()
        .items_center()
        .px_2()
        .py_1p5()
        .ml(px(-8.))
        .rounded(px(10.))
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .unfolds(format!("{} {noun}, {summary}", items.len()), open)
        .child(stack)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.foreground)
                        .child(format!("{} {noun}", items.len())),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .when(running > 0, |d| {
                            d.child(div().size(px(6.)).rounded_full().bg(p.accent))
                        })
                        .child(summary),
                ),
        )
        .child(chevron(open))
        .on_click(move |_, _, cx| {
            let key = toggle_key.clone();
            thread_h.update(cx, |t, cx| t.toggle(key, default_open, cx));
        });
    let mut card = v_flex().gap_1().child(header);
    if open {
        let mut list = v_flex()
            .px_3()
            .py_1()
            .rounded(px(12.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted.opacity(0.35));
        for item in items {
            list = list.child(
                div()
                    .ml(px(8.))
                    .child(tool_line(thread, store, state, model, item, p, cx)),
            );
        }
        card = card.child(list);
    }
    card.into_any_element()
}

/// The threads this one's agent started that are running now.
fn store_live(
    store: &Entity<AppStore>,
    model: &ThreadModel,
    cx: &App,
) -> std::collections::HashSet<loft_protocol::ThreadId> {
    store
        .read(cx)
        .workspace
        .threads
        .iter()
        .filter(|t| {
            t.parent.as_ref().is_some_and(|p| {
                p.thread_id == model.thread.id && p.kind == loft_protocol::ForkKind::Spawned
            }) && (matches!(
                t.status,
                ThreadStatus::Running | ThreadStatus::WaitingApproval
            ) || t.is_waiting())
        })
        .map(|t| t.id.clone())
        .collect()
}

/// One tool call. Subagents render as agent cards; file tools open the file.
pub(crate) fn tool_line(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    item: &Item,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let ItemBody::ToolCall {
        tool,
        tool_kind,
        title,
        input,
        output,
        is_error,
        ..
    } = &item.body
    else {
        return div().into_any_element();
    };
    if *tool_kind == ToolKind::Subagent {
        return agent_card(store, model, item, title, p);
    }
    // An agent this one started in its own thread (orchestration).
    if crate::store::is_spawn_thread(tool, title) && !*is_error && item.status != ItemStatus::Failed
    {
        return spawned_card(store, model, item, input, output.as_deref(), p, cx);
    }
    let cwd = model.thread.cwd.as_str();
    let running = item.status == ItemStatus::InProgress;
    let stopped = was_stopped(model, item);
    let failed = !stopped && (matches!(item.status, ItemStatus::Failed) || *is_error);
    let declined = !stopped && item.status == ItemStatus::Declined;
    let output = output.as_ref().filter(|o| !o.trim().is_empty());
    // Read/Edit/Write open the file in the panel; others expand their output.
    let file = matches!(tool_kind, ToolKind::FileRead | ToolKind::FileChange)
        .then(|| {
            ["file_path", "notebook_path", "path"]
                .iter()
                .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
        })
        .flatten()
        .map(|f| relative_to(f, cwd))
        .filter(|f| !f.starts_with('/'));
    // A shell command: coloured, and shown whole when opened.
    let command = (*tool_kind == ToolKind::Command)
        .then(|| {
            ["command", "cmd", "CommandLine", "command_line"]
                .iter()
                .find_map(|k| match input.get(*k) {
                    Some(serde_json::Value::String(c)) => Some(c.clone()),
                    Some(serde_json::Value::Array(parts)) => Some(
                        parts
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                    _ => None,
                })
                .or_else(|| {
                    let t = title.strip_prefix(&format!("{tool} ")).unwrap_or(title);
                    (!t.trim().is_empty() && t != tool).then(|| t.to_owned())
                })
        })
        .flatten()
        .filter(|c| !c.trim().is_empty());
    let open = file.is_none()
        && (output.is_some() || command.is_some())
        && state.is_expanded(&item.id, false);
    let mut detail = relative_to(
        title.strip_prefix(&format!("{tool} ")).unwrap_or(title),
        cwd,
    );
    if detail == *tool {
        if let Some(cmd) = &command {
            detail = relative_to(cmd, cwd);
        } else {
            // MCP tools have no natural title: show their arguments instead.
            detail = match input {
                serde_json::Value::Object(map) if !map.is_empty() => map
                    .iter()
                    .map(|(k, v)| match v {
                        serde_json::Value::String(s) => format!("{k}: {s}"),
                        other => format!("{k}: {other}"),
                    })
                    .collect::<Vec<_>>()
                    .join("  "),
                _ => String::new(),
            };
        }
    }
    // Orchestration tools name the threads they touch, not their ids.
    let mut label = tool_label(tool);
    let mut plain = false;
    if let Some(op) = crate::store::agentloft_mcp_op(tool, title) {
        let title_of = |id: &str| {
            store
                .read(cx)
                .workspace
                .threads
                .iter()
                .find(|t| t.id.0 == id)
                .map(|t| t.title.clone())
                .unwrap_or_else(|| id.chars().take(8).collect())
        };
        let one = input
            .get("thread_id")
            .and_then(|v| v.as_str())
            .map(title_of);
        let named = match op {
            "wait_for_threads" => Some((
                if item.status == ItemStatus::InProgress {
                    "Waiting for"
                } else {
                    "Waited for"
                },
                input
                    .get("thread_ids")
                    .and_then(|v| v.as_array())
                    .map(|ids| {
                        ids.iter()
                            .filter_map(|v| v.as_str())
                            .map(|id| format!("“{}”", title_of(id)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
            )),
            "send_to_thread" => Some((
                "Messaged",
                one.map(|t| format!("“{t}”")).unwrap_or_default(),
            )),
            "stop_thread" => Some(("Stopped", one.map(|t| format!("“{t}”")).unwrap_or_default())),
            "thread_status" => Some(("Checked", one.map(|t| format!("“{t}”")).unwrap_or_default())),
            "list_agents" => Some(("Listed agents", String::new())),
            _ => None,
        };
        if let Some((verb, what)) = named {
            label = verb.to_owned();
            detail = what;
            plain = true;
        } else if tool == "Other" || tool.starts_with("Mcp_agentloft_") {
            label = format!("Aere Agents·{op}");
        }
    }
    let detail = single_line(&detail, 240);
    let ends = match (running, failed, declined, stopped) {
        (true, ..) => ", running",
        (_, true, ..) => ", failed",
        (_, _, true, _) => ", denied",
        (_, _, _, true) => ", stopped",
        _ => "",
    };
    let said = format!("{label} {detail}");
    let said = format!("{}{ends}", said.trim());
    let clickable = file.is_some() || output.is_some() || command.is_some();
    let detail_text = if command.is_some() && !plain {
        let highlights = crate::shell_highlight::highlights(&detail, cx);
        gpui_kit::StyledText::new(detail)
            .with_highlights(highlights)
            .into_any_element()
    } else {
        detail.into_any_element()
    };

    let row = h_flex()
        .id(SharedString::from(format!("tool-{}", item.id)))
        .gap_1p5()
        .items_center()
        .text_sm()
        .min_w_0()
        .rounded(px(6.))
        .when(!clickable, |d| d.reads(said.clone()))
        .child(status_icon(running, failed, declined || stopped, p))
        .child(
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.foreground)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(!plain, |d| {
                    d.font_family(p.mono.clone()).text_size(p.mono_size)
                })
                .text_color(if file.is_some() {
                    p.accent
                } else {
                    p.muted_foreground
                })
                .child(detail_text),
        )
        .when(declined, |d| {
            d.child(div().text_xs().text_color(p.warning).child("denied"))
        })
        .when(stopped, |d| {
            let word = div().text_xs().text_color(p.muted_foreground);
            d.child(word.child("stopped"))
        });
    let row = if clickable {
        let thread = thread.clone();
        let store = store.clone();
        let key = item.id.clone();
        let thread_id = model.thread.id.clone();
        row.cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .map(|d| match file.is_some() {
                true => d.says(said),
                false => d.unfolds(said, open),
            })
            .on_click(move |_, _, cx| match &file {
                Some(path) => {
                    let (thread_id, path) = (thread_id.clone(), path.clone());
                    store.update(cx, |s, cx| s.open_file(thread_id, path, cx));
                }
                None => {
                    let key = key.clone();
                    thread.update(cx, |t, cx| t.toggle(key, false, cx));
                }
            })
            .into_any_element()
    } else {
        row.into_any_element()
    };

    v_flex()
        .gap_1()
        .child(row)
        .when(open, |d| {
            let mut said = Vec::from_iter(command.clone());
            let command = command.clone().map(|c| {
                let highlights = crate::shell_highlight::highlights(&c, cx);
                div()
                    .text_color(p.foreground)
                    .child(gpui_kit::StyledText::new(c).with_highlights(highlights))
            });
            let output = output.map(|out| {
                let lines: Vec<&str> = out.lines().collect();
                let shown = lines
                    .iter()
                    .take(OUTPUT_PREVIEW_LINES)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n");
                let more = lines.len().saturating_sub(OUTPUT_PREVIEW_LINES);
                said.push(shown.clone());
                v_flex()
                    .text_color(if failed { p.danger } else { p.muted_foreground })
                    .child(shown)
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .pt_1()
                                .text_color(p.faint_foreground)
                                .child(format!("… {more} more lines")),
                        )
                    })
            });
            d.child(
                v_flex()
                    .id(SharedString::from(format!("tool-said-{}", item.id)))
                    .reads(crate::reader::long(&said.join("\n")))
                    .ml(px(20.))
                    .px_3()
                    .py_2()
                    .gap_2()
                    .rounded(px(8.))
                    .bg(p.muted)
                    .font_family(p.mono.clone())
                    .text_size(p.mono_size)
                    .children(command)
                    .children(output),
            )
        })
        .into_any_element()
}

/// A subagent (Task/Agent tool call): description, live progress, open button.
/// An agent's mark in a circle with its status dot, which pulses while
/// it runs. The dot sits on top of the circle (drawn after it), never cut
/// by its border.
pub(crate) fn agent_avatar(
    harness: &str,
    size: f32,
    dot: gpui_kit::Hsla,
    running: bool,
    p: &Palette,
) -> AnyElement {
    let dot_size = (size * 0.34).round().max(7.);
    let ring = 2.;
    let circle = div()
        .absolute()
        .inset_0()
        .rounded_full()
        .border_1()
        .border_color(p.border)
        .bg(p.elevated)
        .flex()
        .items_center()
        .justify_center()
        .child(crate::brand::agent_logo(harness, px(size * 0.53), p));
    let badge = div()
        .absolute()
        .right(px(-ring))
        .bottom(px(-ring))
        .size(px(dot_size + ring * 2.))
        .rounded_full()
        .bg(p.page)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(dot_size)).rounded_full().bg(dot));
    let mut avatar = div().relative().flex_none().size(px(size)).child(circle);
    if running {
        // A soft halo that swells and fades behind the dot.
        let halo = crate::spinner::looping(web_time::Duration::from_millis(1400), move |at| {
            let t = gpui_kit::ease_in_out(at);
            let grow = dot_size * 0.9 * t;
            div()
                .absolute()
                .right(px(-ring - grow / 2.))
                .bottom(px(-ring - grow / 2.))
                .size(px(dot_size + ring * 2. + grow))
                .rounded_full()
                .bg(dot)
                .opacity(0.45 * (1. - t))
                .into_any_element()
        });
        avatar = avatar.child(halo);
    }
    avatar.child(badge).into_any_element()
}

/// How a subagent (its Agent tool call `item`) is doing.
pub(crate) struct SubagentStatus {
    pub running: bool,
    pub failed: bool,
    /// What it is doing now, else its answer.
    pub subtitle: String,
    pub elapsed: Option<String>,
}

/// Whether a subagent was launched in the background: its call returned at
/// once with a receipt, and it works on by itself.
pub(crate) fn in_background(item: &Item) -> bool {
    matches!(&item.body, ItemBody::ToolCall { output: Some(out), .. }
        if out.trim_start().starts_with("Async agent launched"))
}

/// Whether a subagent is still at work. Its call stays open until the
/// agent has finished, in the background too (the daemon closes it when the
/// agent says so). Going by whether one of its steps happens to be running
/// made it read as done between every two steps.
pub(crate) fn subagent_running(item: &Item) -> bool {
    item.status == ItemStatus::InProgress
}

pub(crate) fn subagent_status(model: &ThreadModel, item: &Item) -> SubagentStatus {
    let children: Vec<&Item> = model
        .items
        .iter()
        .filter(|i| i.parent_id.as_ref() == Some(&item.id))
        .collect();
    let background = in_background(item);
    let stopped = item.status == ItemStatus::Declined || was_stopped(model, item);
    let running = subagent_running(item);
    let failed = matches!(item.status, ItemStatus::Failed | ItemStatus::Declined)
        || matches!(&item.body, ItemBody::ToolCall { is_error: true, .. });
    // Under the title: what it is doing now, else what it answered.
    let latest = children.iter().rev().find_map(|i| match &i.body {
        ItemBody::ToolCall { title, .. } => Some(single_line(title, 160)),
        _ => None,
    });
    let answer = if background {
        // Its last words, once it has stopped.
        children.iter().rev().find_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => first_line(text),
            _ => None,
        })
    } else {
        match &item.body {
            ItemBody::ToolCall {
                output: Some(out), ..
            } => first_line(&crate::panel::agent::clean_report(out)),
            _ => None,
        }
    };
    let subtitle = if running {
        latest.unwrap_or_else(|| "Working…".into())
    } else if stopped {
        "Stopped".into()
    } else {
        answer.unwrap_or_else(|| {
            if failed {
                "Failed".into()
            } else {
                "Done".into()
            }
        })
    };
    let elapsed = item.started_at_ms.map(|start| {
        let end = if running {
            now_ms()
        } else if background {
            children
                .iter()
                .map(|c| c.updated_at_ms)
                .max()
                .unwrap_or(item.updated_at_ms)
        } else {
            item.updated_at_ms
        };
        human_duration(end - start)
    });
    SubagentStatus {
        running,
        failed,
        subtitle,
        elapsed,
    }
}

fn agent_card(
    store: &Entity<AppStore>,
    model: &ThreadModel,
    item: &Item,
    title: &str,
    p: &Palette,
) -> AnyElement {
    let SubagentStatus {
        running,
        failed,
        subtitle,
        elapsed,
    } = subagent_status(model, item);
    let dot = if running {
        p.accent
    } else if failed {
        p.danger
    } else {
        p.success
    };
    let store = store.clone();
    let (thread_id, item_id) = (model.thread.id.clone(), item.id.clone());
    h_flex()
        .id(SharedString::from(format!("agent-{}", item.id)))
        .gap_3()
        .items_center()
        .px_2()
        .py_1p5()
        .ml(px(-8.))
        .rounded(px(10.))
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .says(format!("{}, {subtitle}", single_line(title, 160)))
        .child(agent_avatar(
            model.thread.harness.as_str(),
            30.,
            dot,
            running,
            p,
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.foreground)
                        .truncate()
                        .child(single_line(title, 160)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .truncate()
                        .child(subtitle),
                ),
        )
        .children(elapsed.map(|e| {
            div()
                .flex_none()
                .text_xs()
                .text_color(p.faint_foreground)
                .child(e)
        }))
        .child(
            Icon::new(IconName::ChevronRight)
                .xsmall()
                .text_color(p.faint_foreground),
        )
        .on_click(move |_, _, cx| {
            let (thread_id, item_id) = (thread_id.clone(), item_id.clone());
            store.update(cx, |s, cx| s.open_agent(thread_id, item_id, cx));
        })
        .into_any_element()
}

/// A thread another agent started (`spawn_thread`): its agent, title and
/// live status; click to open it (⌘-click: beside this one).
fn spawned_card(
    store: &Entity<AppStore>,
    model: &ThreadModel,
    item: &Item,
    input: &serde_json::Value,
    output: Option<&str>,
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let child = output
        .and_then(crate::store::spawned_thread_id)
        .and_then(|id| {
            store
                .read(cx)
                .workspace
                .threads
                .iter()
                .find(|t| t.id == id)
                .map(loft_protocol::Thread::without_commands)
        });
    let asked = |k: &str| {
        input
            .get(k)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    };
    let (harness, title, subtitle, dot, running) = match &child {
        Some(t) => {
            let (what, dot, running) = match t.status {
                _ if t.is_waiting() && !t.needs_person() => {
                    ("Waiting on background work", p.accent, true)
                }
                ThreadStatus::Running => ("Working", p.accent, true),
                ThreadStatus::WaitingApproval if t.handover.is_some() => {
                    ("Needs you in the browser", p.warning, false)
                }
                ThreadStatus::WaitingApproval => ("Needs your approval", p.warning, false),
                ThreadStatus::Error => ("Failed", p.danger, false),
                _ if t.needs_person() => ("Waits for you", p.warning, false),
                _ => ("Done", p.success, false),
            };
            let mut subtitle = crate::workspace::harness_name(&t.harness).to_owned();
            if let Some(m) = &t.model {
                subtitle.push_str(&format!(
                    " · {}",
                    store.read(cx).model_display(&t.harness, m)
                ));
            }
            if let Some(e) = &t.effort {
                subtitle.push_str(&format!(" · {e}"));
            }
            (
                t.harness.as_str().to_owned(),
                t.title.clone(),
                format!("{what} · {subtitle}"),
                dot,
                running,
            )
        }
        None => (
            asked("agent")
                .unwrap_or(model.thread.harness.as_str())
                .to_owned(),
            asked("title")
                .map(str::to_owned)
                .or_else(|| asked("prompt").and_then(first_line))
                .unwrap_or_else(|| "New agent".into()),
            "Starting agent…".into(),
            p.accent,
            item.status == ItemStatus::InProgress,
        ),
    };
    let target = child.map(|t| t.id);
    let store = store.clone();
    h_flex()
        .id(SharedString::from(format!("spawned-{}", item.id)))
        .gap_3()
        .items_center()
        .px_2()
        .py_1p5()
        .ml(px(-8.))
        .rounded(px(10.))
        .map(|d| {
            let said = format!("{}, {subtitle}", single_line(&title, 160));
            match target.is_some() {
                true => (d.cursor_pointer().hover(|d| d.bg(p.hover))).says(said),
                false => d.reads(said),
            }
        })
        .child(agent_avatar(&harness, 30., dot, running, p))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.foreground)
                        .truncate()
                        .child(single_line(&title, 160)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.muted_foreground)
                        .truncate()
                        .child(subtitle),
                ),
        )
        .when(target.is_some(), |d| {
            d.child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(p.faint_foreground)
                    .child("Open thread")
                    .child(Icon::new(IconName::ChevronRight).xsmall()),
            )
        })
        .when_some(target, |d, id| {
            d.on_click(move |e: &gpui_kit::ClickEvent, _, cx| {
                let id = id.clone();
                if e.modifiers().secondary(cx) {
                    store.update(cx, |s, cx| s.open_pane(id, cx));
                } else {
                    store.update(cx, |s, cx| s.open_beside(id, cx));
                }
            })
        })
        .into_any_element()
}

/// Collapse line breaks and excess whitespace into one line for compact rows.
/// GPUI's `.truncate()` elides each line horizontally but still honours `\n`.
pub(crate) fn single_line(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.is_empty() {
                space = true;
            }
            continue;
        }
        if count + usize::from(space) >= max_chars {
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// The first line of `text` with its Markdown marks dropped, if any.
pub(crate) fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let plain: String = line
        .chars()
        .filter(|c| !matches!(c, '*' | '`' | '#'))
        .collect();
    let plain = plain.trim();
    (!plain.is_empty()).then(|| plain.chars().take(160).collect())
}

/// How much of one field of a call an approval shows, and of its command: it scrolls. What is left out between is counted.
const ASKED_FIELD_CHARS: usize = 4_000;
const ASKED_COMMAND_CHARS: usize = 20_000;
const ASKED_FIELDS: usize = 20;
const ASKED_KEY_CHARS: usize = 60;

/// `text` with the characters that hide or reorder what stands around them
/// spelled out.
pub(crate) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(c),
            '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e01ef}' => {
                out.extend(c.escape_unicode());
            }
            c if c.is_control() => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

/// `text`, or its beginning and its end with how much is left out between.
pub(crate) fn shortened(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return plain(text);
    }
    let half = max / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(count - half).collect();
    format!(
        "{}… ({} characters left out) …{}",
        plain(&start),
        count - 2 * half,
        plain(&end)
    )
}

/// What a yes to `req` allows, from the call itself: its command or file,
/// then whatever else is in it. `None` when it says nothing but a title.
pub(crate) fn asked_for(req: &RuntimeRequest, cwd: &str) -> Option<String> {
    if let Some(brought) = project_files(req) {
        // As a project's commands are shown.
        let shown = |(name, what): (&str, &serde_json::Value)| {
            let what = what.as_str().map(command_text::shown);
            (command_text::shown(name), serde_json::json!(what))
        };
        let brought: Vec<_> = brought.into_iter().map(shown).collect();
        let fields = brought.iter().map(|(name, what)| (name.as_str(), what));
        let most = (3 * ASKED_FIELDS, ASKED_KEY_CHARS, ASKED_FIELD_CHARS);
        return Some(field_lines(fields.collect(), most).join("\n"));
    }
    let input = req.detail.get("input").filter(|v| !v.is_null())?;
    let Some(input) = input.as_object() else {
        return Some(shortened(&input.to_string(), ASKED_COMMAND_CHARS));
    };
    let unfolded = crate::ask::permission::many_actions(req).and_then(|_| unfolded(input));
    let input = unfolded.as_ref().unwrap_or(input);
    let text = |k: &str| input.get(k).and_then(|v| v.as_str());
    let (command, file) = (text("command"), text("file_path"));
    // `path` from the thread's folder, when it is in there.
    let inside = |path: &str| -> Option<String> {
        let rest = path.strip_prefix(cwd.trim_end_matches(['/', '\\']))?;
        let rest = rest.strip_prefix(['/', '\\'])?;
        (!cwd.is_empty()).then(|| rest.to_owned())
    };
    let mut lines: Vec<String> = Vec::new();
    lines.extend(command.map(|c| shortened(c, ASKED_COMMAND_CHARS)));
    lines.extend(file.map(|f| plain(&inside(f).unwrap_or_else(|| f.to_owned()))));
    let shell = matches!(
        req.detail.get("tool").and_then(|v| v.as_str()),
        Some("Bash" | "Shell")
    );
    let diff = req.detail.get("diff").filter(|v| !v.is_null());
    let more = input
        .iter()
        .filter(|(key, value)| match (key.as_str(), value.as_str()) {
            ("command", Some(_)) | ("file_path", Some(_)) => false,
            // The agent's words about a command it shows whole, and how long
            // it waits for it.
            ("description" | "timeout" | "toolSummary" | "toolAction" | "WaitMsBeforeAsync", _)
                if shell && command.is_some() =>
            {
                false
            }
            ("run_in_background" | "replace_all", _) => value.as_bool() != Some(false),
            ("cwd" | "workdir" | "Cwd", Some(folder)) => folder != cwd,
            // The same again by another name.
            ("cmd" | "CommandLine" | "command_line", Some(v)) => Some(v) != command,
            (
                "path" | "filePath" | "filepath" | "absolute_path" | "Path" | "TargetFile",
                Some(v),
            ) => file.is_none_or(|f| f != v && inside(f).as_deref() != Some(v)),
            _ => !value.is_null(),
        })
        .map(|(key, value)| (key.as_str(), value));
    // Nothing of what the agent's reviewer refused is left out.
    let most = if req.is_held() {
        (usize::MAX, MAX_HELD_CHARS, MAX_HELD_CHARS)
    } else {
        (ASKED_FIELDS, ASKED_KEY_CHARS, ASKED_FIELD_CHARS)
    };
    lines.extend(field_lines(more.collect(), most));
    if let Some(diff) = diff.and_then(|diff| diff.as_str()) {
        lines.push(format!("change:\n{}", shortened(diff, ASKED_COMMAND_CHARS)));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The call of one of our tools with many actions: what is in its `args`, as
/// fields of their own, each with its room on the card. The engine reads
/// `args` that are text too, so they are shown as what they stand for.
fn unfolded(
    input: &serde_json::Map<String, serde_json::Value>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let args = match input.get("args")? {
        serde_json::Value::String(text) => serde_json::from_str(text).ok()?,
        args => args.clone(),
    };
    // One that would pass for a field of `args`, and take its place.
    if input.keys().any(|key| key.starts_with("args.")) {
        return None;
    }
    let mut fields = serde_json::Map::new();
    for (key, value) in input {
        if key != "args" {
            fields.insert(key.clone(), value.clone());
            continue;
        }
        for (key, value) in args.as_object()? {
            fields.insert(format!("args.{key}"), value.clone());
        }
    }
    Some(fields)
}

/// What a project's own files bring, when `req` asks about that: each
/// thing's name, and what it is.
fn project_files(req: &RuntimeRequest) -> Option<Vec<(&str, &serde_json::Value)>> {
    let brought = req.detail.get("project_files")?.as_array()?;
    let named = brought
        .iter()
        .map(|b| Some((b.get(0)?.as_str()?, b.get(1)?)));
    named.collect()
}

/// A line for each of the first `most` fields, and the names of the rest; of
/// a name and of what it says at most so many characters.
fn field_lines(
    fields: Vec<(&str, &serde_json::Value)>,
    (most, key_chars, chars): (usize, usize, usize),
) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, value) in fields.iter().take(most) {
        let value = match value.as_str() {
            Some(s) => s.to_owned(),
            None => value.to_string(),
        };
        // Lines after a field's first stand in from it, to be told from the
        // next field.
        let key = shortened(key, key_chars).replace('\n', " ⏎ ");
        let value = shortened(&value, chars);
        lines.push(format!("{key}: {}", value.replace('\n', "\n    ")));
    }
    if fields.len() > most {
        let names: Vec<&str> = fields[most..].iter().map(|(key, _)| *key).collect();
        let names = shortened(&names.join(", "), ASKED_FIELD_CHARS);
        lines.push(format!("… and {} more: {names}", fields.len() - most));
    }
    lines
}

/// All of what a yes to `req` allows, when it fits a line: only then can it
/// be answered from a list, not when there is more to read first. A request
/// with no `input` at all is the engine's own, and its title says it.
pub(crate) fn asked_in_a_line(req: &RuntimeRequest, cwd: &str) -> Option<String> {
    const FITS: usize = 160;
    let said = |key: &str| req.detail.get(key).is_some_and(|v| !v.is_null());
    let more = ["decision_reason", "blocked_path", "title", "name", "text"];
    if more.into_iter().any(said) {
        return None;
    }
    let what = match req.detail.get("input") {
        Some(_) => {
            let tool = req.detail.get("tool")?.as_str()?;
            format!("{}: {}", plain(tool), asked_for(req, cwd)?)
        }
        None => plain(&req.title),
    };
    (!what.contains('\n') && what.chars().count() <= FITS).then_some(what)
}

/// Whose request a card is, when a subagent asks: the title is an agent's.
pub(crate) fn subagent_asks(title: &str) -> String {
    // Nor does it end the quotes it stands in.
    const QUOTES: [char; 10] = ['“', '”', '„', '‟', '❝', '❞', '〝', '〞', '〟', '\u{ff02}'];
    let title = title.replace('\n', " ⏎ ").replace(QUOTES, "\"");
    let title = shortened(&title, 120);
    format!("Subagent “{title}” asks")
}

/// The lines of a request's card: what is asked, whose words it is asked in,
/// and what a yes allows.
pub(crate) struct AskedLines {
    pub headline: String,
    pub title: Option<String>,
    pub body: Option<String>,
    /// What a yes that lasts covers, reasons, and what else the agent said.
    pub notes: Vec<String>,
    /// The call's own name, where the headline says it in our words.
    pub call: Option<String>,
    /// The engine asks, not the agent.
    pub is_ours: bool,
}

/// So much of a command, or of what an agent calls its step, stands in a card's headline.
const HEADLINE_CHARS: usize = 240;

pub(crate) fn asked_lines(req: &RuntimeRequest, cwd: &str, agent: &str) -> AskedLines {
    let text = |k: &str| {
        let text = req.detail.get(k).and_then(|v| v.as_str());
        text.filter(|t| !t.trim().is_empty())
    };
    let tool = text("tool").unwrap_or_default();
    // A step that carries a command is one, whatever the agent calls it.
    let shell = ["Bash", "Shell"].contains(&tool);
    let command = req.detail.pointer("/input/command");
    let runs = shell || (command.is_some_and(|c| c.is_string()) && !tool.starts_with("mcp__"));
    // The agent's words keep to their line: a break in them could pass for
    // another line of the card.
    let line = |text: &str, max| shortened(&text.replace('\n', " ⏎ "), max);
    // The engine's own question. An agent's always has the call with it.
    let own = text("ask").filter(|_| {
        !["tool", "input"]
            .iter()
            .any(|k| req.detail.get(k).is_some())
    });
    let asks = matches!(
        req.kind,
        RequestKind::FileChangeApproval | RequestKind::ToolApproval
    );
    let body = asks.then(|| asked_for(req, cwd)).flatten();
    let command = command.and_then(|c| c.as_str());
    let command = command.filter(|_| runs && !req.is_held());
    let brings = project_files(req).is_some();
    let ours = crate::ask::permission::our_tool(req);
    let ours = ours.filter(|_| asks && own.is_none() && !req.is_held());
    let called = line(&req.title, HEADLINE_CHARS);
    let headline = match (req.kind, own, command, &ours) {
        (RequestKind::Question, ..) => format!("{agent} has a question"),
        (RequestKind::Plan, ..) => format!("{agent} has a plan"),
        (RequestKind::Secret, ..) => format!("{agent} requests a secret"),
        // It went on without: the person may allow it after all.
        _ if req.is_held() => format!("{agent} held this back"),
        (_, _, Some(command), _) => {
            format!("{agent} asks: {}", line(command, HEADLINE_CHARS))
        }
        _ if brings => "Use this project's settings?".to_owned(),
        (_, Some(ask), ..) => line(ask, 200),
        (.., Some(words)) => format!("{agent} {words}"),
        _ if called.trim().is_empty() => format!("{agent} asks: may it go on?"),
        _ => format!("{agent} asks: {called}"),
    };
    // Not the same line twice.
    let first = body.as_deref().map(|b| single_line(b, 160));
    let again = first.is_some_and(|first| {
        shell && req.title.split_once(": ").map(|(_, t)| single_line(t, 160)) == Some(first)
    });
    let has_title = !asks || command.is_some() || brings || req.is_held();
    let title = (has_title && !again && own.is_none()).then(|| line(&req.title, 300));
    let call = ours.map(|_| line(&req.title, 300));
    // A command that the headline has all of is all there is to say.
    let is_said = |body: &String| {
        command.is_some_and(|c| {
            c.chars().count() <= HEADLINE_CHARS && !c.contains('\n') && *body == plain(c)
        })
    };
    let body = body.filter(|body| !is_said(body));
    let mut notes = Vec::new();
    if asks {
        // Under what name the agent asks, when that isn't the call.
        // Which tool it is, where the title doesn't say.
        let named = title.as_deref().unwrap_or(&req.title).replace(" · ", "__");
        for tool in [Some(tool), text("name")].into_iter().flatten() {
            if call.is_none() && !named.contains(tool.strip_prefix("mcp__").unwrap_or(tool)) {
                notes.push(format!("Tool: {}", line(tool, 300)));
            }
        }
        for (key, words) in [
            ("title", format!("{agent} calls it: ")),
            ("text", format!("{agent} says: ")),
            ("blocked_path", "Path: ".to_owned()),
        ] {
            notes.extend(text(key).map(|t| format!("{words}{}", line(t, ASKED_COMMAND_CHARS))));
        }
        notes.extend(
            text("decision_reason").map(|t| match req.detail.get("tool") {
                Some(_) => format!("{agent} says: {}", line(t, ASKED_COMMAND_CHARS)),
                // The engine's own words.
                None => shortened(t, ASKED_COMMAND_CHARS),
            }),
        );
        if req.is_held() {
            let button = req.label(DecisionKind::AllowOnce);
            notes.extend(text("covers").map(|t| format!("“{button}” covers {}", line(t, 300))));
        }
        if req.options.contains(&DecisionKind::AllowSession) {
            let button = req.label(DecisionKind::AllowSession);
            let ours = crate::ask::permission::many_actions(req);
            notes.extend(ours.map(|all| format!("“{button}” covers {all}")));
            notes.extend(
                text("covers")
                    .map(|t| format!("“{button}” covers {}", line(t, ASKED_COMMAND_CHARS))),
            );
        }
    }
    AskedLines {
        is_ours: own.is_some(),
        headline,
        title,
        body,
        notes,
        call,
    }
}

/// The most files a "changed files" card lists before "N more".
const CARD_FILES: usize = 12;

/// "3 changed files +94 −80" under a finished turn, with the files it
/// touched; a file (or "Open diff") shows the turn's diff in Changes.
fn render_turn_changes(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    turn_ix: usize,
    p: &Palette,
) -> Option<AnyElement> {
    let turn = model.turns.get(turn_ix)?;
    let files = turn.changes.as_ref()?;
    if files.is_empty() {
        return None;
    }
    let open = state.open_diffs.contains(&turn.id);
    let added: u32 = files.iter().map(|f| f.added).sum();
    let removed: u32 = files.iter().map(|f| f.removed).sum();
    let stat = |added: u32, removed: u32, binary: bool| {
        h_flex()
            .gap_1p5()
            .flex_shrink_0()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .when(binary, |d| {
                d.child(div().text_color(p.faint_foreground).child("binary"))
            })
            .when(!binary, |d| {
                d.child(div().text_color(p.success).child(format!("+{added}")))
                    .child(div().text_color(p.danger).child(format!("−{removed}")))
            })
    };
    let open_diff = {
        let (store, t, u) = (store.clone(), model.thread.id.clone(), turn.id.clone());
        move |path: Option<String>| {
            let (store, t, u) = (store.clone(), t.clone(), u.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                let (t, u, path) = (t.clone(), u.clone(), path.clone());
                store.update(cx, |s, cx| s.open_turn_diff(t, u, path, cx));
            }
        }
    };
    let header = h_flex()
        .id(SharedString::from(format!("turn-changes-{}", turn.id)))
        .debug_selector(|| "changed files".into())
        .px(px(14.))
        .py(px(8.))
        .gap(px(10.))
        .items_center()
        .cursor_pointer()
        .text_sm()
        .unfolds(
            match files.len() {
                1 => format!("1 file, {added} lines added, {removed} removed"),
                n => format!("{n} files, {added} lines added, {removed} removed"),
            },
            open,
        )
        .on_click({
            let (thread, turn_id) = (thread.clone(), turn.id.clone());
            move |_, _, cx| thread.update(cx, |t, cx| t.toggle_turn_diff(&turn_id, cx))
        })
        .child(Icon::new(IconName::SquarePen).small())
        .child(match files.len() {
            1 => "1 file".to_owned(),
            n => format!("{n} files"),
        })
        .child(stat(added, removed, false))
        .child(div().text_color(p.muted_foreground).child(chevron(open)));
    let rows = open.then(|| {
        let mut list = v_flex().pb_1();
        for (i, f) in files.iter().take(CARD_FILES).enumerate() {
            let (dir, name) = match f.path.rsplit_once('/') {
                Some((dir, name)) => (Some(format!("{dir}/")), name),
                None => (None, f.path.as_str()),
            };
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("turn-file-{}-{i}", turn.id)))
                    .px(px(14.))
                    .py(px(3.))
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .says(command_text::words_on_a_line(&f.path, 400))
                    .on_click(open_diff(Some(f.path.clone())))
                    .child(crate::file_icons::icon(name, false, false, px(14.)))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(p.mono.clone())
                            .text_size(p.mono_size)
                            .when_some(dir, |d, dir| {
                                d.child(div().text_color(p.faint_foreground).child(dir))
                            })
                            .child(div().text_color(p.foreground).child(name.to_owned())),
                    )
                    .child(stat(f.added, f.removed, f.binary)),
            );
        }
        if files.len() > CARD_FILES {
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("turn-files-more-{}", turn.id)))
                    .px(px(14.))
                    .py(px(3.))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(p.muted_foreground)
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .says(format!("{} more", files.len() - CARD_FILES))
                    .on_click(open_diff(None))
                    .child(format!("{} more", files.len() - CARD_FILES)),
            );
        }
        list
    });
    Some(
        h_flex()
            .mt(p.row_gap / 2.)
            .child(
                v_flex()
                    .max_w_full()
                    .when(open, |d| d.w_full())
                    .rounded(px(10.))
                    .bg(p.muted)
                    .overflow_hidden()
                    .child(header)
                    .children(rows),
            )
            .into_any_element(),
    )
}

/// How a turn ended, where that needs a word.
fn how_it_ended(
    model: &ThreadModel,
    turn_ix: usize,
    p: &Palette,
) -> Option<(IconName, &'static str, gpui_kit::Hsla)> {
    match model.turns.get(turn_ix)?.status {
        TurnStatus::Completed | TurnStatus::Running => None,
        TurnStatus::Interrupted => Some((IconName::CircleStop, "Stopped", p.muted_foreground)),
        TurnStatus::Failed if crate::picks_up::went_on(model, turn_ix) => None,
        TurnStatus::Failed => Some((IconName::CircleX, "Failed", p.danger)),
    }
}

/// In a thread several agents worked in: whose turn it was, and that agent.
pub(crate) fn whose_turn(
    model: &ThreadModel,
    turn: &loft_protocol::Turn,
) -> (loft_protocol::HarnessId, Option<String>) {
    let harness = (turn.harness.clone()).unwrap_or_else(|| model.thread.harness.clone());
    let mut agents = model.turns.iter().filter_map(|t| t.harness.as_ref());
    let who = agents.any(|h| *h != harness).then(|| {
        (turn.model.as_deref())
            .map(crate::workspace::pretty_model)
            .unwrap_or_else(|| crate::workspace::harness_name(&harness).to_owned())
    });
    (harness, who)
}

/// Where an agent is signed in to, as the engine names it.
const SETTINGS: &str = "Settings ▸ AI Agents";

/// What went wrong: red, with a short line of ink before it.
fn error_line(text: &str, p: &Palette) -> gpui_kit::Div {
    h_flex()
        .items_start()
        .gap(px(9.))
        .pl(px(3.))
        .text_size(px(12.5))
        .text_color(p.danger)
        .child(
            div()
                .flex_none()
                .mt(px(3.))
                .w(px(2.))
                .h(px(12.))
                .rounded_full()
                .bg(p.danger),
        )
        // `min_w_0`: or a long line goes past the window instead of wrapping.
        .child(div().flex_1().min_w_0().child(text.to_owned()))
}

/// The same with the ways out of it, if there are any and `has_ways`.
fn render_error(
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    item: &Item,
    has_ways: bool,
    p: &Palette,
) -> AnyElement {
    let ItemBody::Error { text } = &item.body else {
        return div().into_any_element();
    };
    let turn = model
        .turns
        .iter()
        .position(|t| item.turn_id.as_ref() == Some(&t.id));
    // (Those of another computer are looked at there.)
    let is_there = state.is_elsewhere() && !crate::host::IS_WEB;
    let settings = (text.contains(SETTINGS) && !is_there).then(|| {
        let agent = turn.and_then(|ix| model.turns[ix].harness.clone());
        let agent = agent.unwrap_or_else(|| model.thread.harness.clone());
        let store = store.clone();
        way_out(&item.id, "Open Settings ▸ AI Agents", p).on_click(move |_, _, cx| {
            crate::settings::open_agent(store.clone(), agent.as_str(), cx);
        })
    });
    let again = turn
        .filter(|ix| has_ways && is_unsent(model, &model.turns[*ix]))
        .and_then(|ix| tries_again(store, model, ix, p));
    let has_any = settings.is_some() || again.is_some();
    v_flex()
        .gap(px(3.))
        .child(error_line(text, p))
        .when(has_any, |d| {
            let ways = h_flex().pl(px(14.)).gap(px(14.));
            d.child(ways.children(settings).children(again))
        })
        .into_any_element()
}

/// A link under a line about what went wrong.
fn way_out(
    id: &loft_protocol::ItemId,
    words: &'static str,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let ink = p.foreground;
    div()
        .id(SharedString::from(format!("{words}-{id}")))
        .debug_selector(move || words.into())
        .says(words)
        .text_size(px(11.5))
        .text_color(p.muted_foreground)
        .underline()
        .cursor_pointer()
        .hover(move |d| d.text_color(ink))
        .child(words)
        .claims_press()
}

/// Sends the last message again, which didn't get to its agent.
fn tries_again(
    store: &Entity<AppStore>,
    model: &ThreadModel,
    turn_ix: usize,
    p: &Palette,
) -> Option<gpui_kit::Stateful<gpui_kit::Div>> {
    let turn = can_retry(model).filter(|turn| turn.id == model.turns[turn_ix].id)?;
    let (store, thread, turn) = (store.clone(), model.thread.id.clone(), turn.id.clone());
    let id = loft_protocol::ItemId(turn.0.clone());
    Some(way_out(&id, "Try again", p).on_click(move |_, _, cx| {
        store.update(cx, |s, cx| s.retry_turn(thread.clone(), turn.clone(), cx));
    }))
}

/// Retry: the last turn failed (signed out, offline, …); ask it again without typing it again.
fn retry_button(store: &Entity<AppStore>, model: &ThreadModel, turn_ix: usize) -> Option<Button> {
    let turn = can_retry(model).filter(|turn| turn.id == model.turns[turn_ix].id)?;
    let (store, thread_id, turn_id) = (store.clone(), model.thread.id.clone(), turn.id.clone());
    let button = buttons::bare(SharedString::from(format!("retry-{}", turn.id)))
        .low()
        .icon(IconName::RotateCcw)
        .label("Retry")
        .tooltip("Send this turn's message again")
        .on_click(move |_, _, cx| {
            store.update(cx, |s, cx| {
                s.retry_turn(thread_id.clone(), turn_id.clone(), cx)
            })
        });
    Some(button.debug_selector(|| "Retry".into()))
}

/// The last turn, when it failed and its message can be sent again.
pub(crate) fn can_retry(model: &ThreadModel) -> Option<&loft_protocol::Turn> {
    let last = model.turns.last()?;
    (last.status == TurnStatus::Failed && model.running_turn().is_none()).then_some(last)
}

/// The agent did nothing in this turn: the message never got to it.
fn is_unsent(model: &ThreadModel, turn: &loft_protocol::Turn) -> bool {
    let mut items = model.items.iter();
    !items.any(|item| {
        item.turn_id.as_ref() == Some(&turn.id)
            && !matches!(
                item.body,
                ItemBody::UserMessage { .. }
                    | ItemBody::Error { .. }
                    | ItemBody::Notice { .. }
                    | ItemBody::Handoff { .. }
            )
    })
}

/// The turn says itself what went wrong ([`render_error`]).
fn says_why(model: &ThreadModel, turn: &loft_protocol::Turn) -> bool {
    let mut items = model.items.iter();
    items.any(|item| {
        item.turn_id.as_ref() == Some(&turn.id) && matches!(item.body, ItemBody::Error { .. })
    })
}

/// What stands under a finished turn without `ui.extras`: that it was stopped or failed, a message that didn't get to the agent to
/// send again, and whose turn it was.
fn render_turn_end(
    store: &Entity<AppStore>,
    model: &ThreadModel,
    turn_ix: usize,
    p: &Palette,
) -> Option<AnyElement> {
    let turn = model.turns.get(turn_ix)?;
    if turn.status == TurnStatus::Running {
        return None;
    }
    let is_said = turn.status == TurnStatus::Failed && says_why(model, turn);
    let ended = how_it_ended(model, turn_ix, p).filter(|_| !is_said);
    let (harness, who) = whose_turn(model, turn);
    if ended.is_none() && who.is_none() {
        return None;
    }
    let again = (!is_said && is_unsent(model, turn))
        .then(|| tries_again(store, model, turn_ix, p))
        .flatten();
    let line = turn_line(ended, None, who, &harness, p).children(again);
    Some(line.into_any_element())
}

/// "Failed · Retry · Codex"
fn turn_line(
    ended: Option<(IconName, &'static str, gpui_kit::Hsla)>,
    retry: Option<Button>,
    who: Option<String>,
    harness: &loft_protocol::HarnessId,
    p: &Palette,
) -> gpui_kit::Div {
    h_flex()
        .w_full()
        .min_h(px(26.))
        .gap_2()
        .items_center()
        .text_sm()
        .children(ended.map(|(icon, label, color)| {
            h_flex()
                .gap_1p5()
                .items_center()
                .text_color(color)
                .debug_selector(|| label.into())
                .child(Icon::new(icon).small())
                .child(label)
        }))
        .children(retry)
        .children(who.map(|who| {
            h_flex()
                .gap_1p5()
                .items_center()
                .text_color(p.muted_foreground)
                .child(crate::brand::agent_logo(harness.as_str(), px(13.), p))
                .child(who)
        }))
}

/// What the agent said in a turn.
pub(crate) fn reply_of(model: &ThreadModel, turn: &loft_protocol::Turn) -> Option<String> {
    let said: Vec<&str> = (model.items.iter())
        .filter(|i| i.turn_id.as_ref() == Some(&turn.id) && i.parent_id.is_none())
        .filter_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
        .collect();
    (!said.is_empty()).then(|| said.join("\n\n"))
}

fn render_turn_footer(
    store: &Entity<AppStore>,
    model: &ThreadModel,
    turn_ix: usize,
    agents: Vec<(&'static str, &'static str)>,
    p: &Palette,
) -> AnyElement {
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
    let Some(turn) = model.turns.get(turn_ix) else {
        return div().into_any_element();
    };
    if turn.status == TurnStatus::Running {
        return div().into_any_element();
    }
    let ended = how_it_ended(model, turn_ix, p);
    let idle = model.running_turn().is_none();
    let copy = reply_of(model, turn).map(|reply| {
        buttons::copy_glyph(
            format!("copy-turn-{}", turn.id),
            "Copy response",
            move || crate::media::to_copy(&reply).into_owned(),
        )
        .debug_selector(|| "copy the answer".into())
    });

    // Fork the conversation (and files) as of the end of this turn.
    let (turn_harness, who) = whose_turn(model, turn);
    // (A project has one coordinator, and what is on another machine isn't continued here.)
    let is_there = model.thread.id.is_there().is_some();
    let may_fork = idle && !model.thread.is_coordinator() && !is_there;
    let fork = may_fork.then(|| {
        let (store, thread_id, turn_id) = (store.clone(), model.thread.id.clone(), turn.id.clone());
        let current = turn_harness.clone();
        buttons::glyph(SharedString::from(format!("fork-turn-{}", turn.id)))
            .icon(IconName::GitFork)
            .xsmall()
            .debug_selector(|| "fork from here".into())
            .tip("Fork from here")
            .dropdown_menu(move |mut menu, _, _| {
                for &(id, name) in &agents {
                    let (store, t, at) = (store.clone(), thread_id.clone(), turn_id.clone());
                    let label = if id == current.as_str() {
                        format!("Fork with {name} (same conversation)")
                    } else {
                        format!("Fork with {name} (handoff summary)")
                    };
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let h = loft_protocol::HarnessId(id.into());
                        let (t, at) = (t.clone(), Some(at.clone()));
                        store.update(cx, |s, cx| s.fork_thread(t, h, at, cx));
                    }));
                }
                menu
            })
    });

    let retry = retry_button(store, model, turn_ix);

    // Undo: restore files to before this turn.
    let can_undo = turn.checkpoint_before.is_some() && idle;
    let undo = can_undo.then(|| {
        let (store, thread_id, turn_id) = (store.clone(), model.thread.id.clone(), turn.id.clone());
        let later = model.turns.len().saturating_sub(turn_ix + 1);
        buttons::glyph(SharedString::from(format!("undo-{}", turn.id)))
            .icon(IconName::RotateCw)
            .xsmall()
            .debug_selector(|| "undo changes".into())
            .tip("Undo this turn's changes")
            .on_click(move |_, window, cx| {
                confirm_revert(
                    store.clone(),
                    thread_id.clone(),
                    turn_id.clone(),
                    later,
                    false,
                    window,
                    cx,
                )
            })
    });
    let last = turn_ix + 1 == model.turns.len();
    turn_line(ended, retry, who, &turn_harness, p)
        .group("turn-footer")
        .child(
            h_flex()
                .ml(px(-6.))
                .gap_px()
                .items_center()
                .text_color(p.muted_foreground)
                // Older turns keep theirs until the pointer is there.
                .when(!last && !crate::host::IS_WEB, |d| {
                    crate::reader::under_pointer(d, "turn-footer")
                })
                .children(copy)
                .children(fork)
                .children(undo),
        )
        .into_any_element()
}

pub(crate) fn confirm_revert(
    store: Entity<AppStore>,
    thread_id: loft_protocol::ThreadId,
    turn_id: loft_protocol::TurnId,
    later_turns: usize,
    // From the command bar it comes under a Return: that one, pressed twice or held, doesn't say yes.
    by_a_key: bool,
    window: &mut Window,
    cx: &mut App,
) {
    use gpui_kit::component::WindowExt as _;

    use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
    let scope = match later_turns {
        0 => "the changes made in this turn".to_owned(),
        1 => "the changes made in this turn and the one after it".to_owned(),
        n => format!("the changes made in this turn and the {n} after it"),
    };
    // (A key that is held comes again after a second at the latest, then faster.)
    let opened = cx.background_executor().now();
    let from = opened + web_time::Duration::from_millis(1_100);
    let from = std::rc::Rc::new(std::cell::Cell::new(if by_a_key { from } else { opened }));
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = dialog.centered();
        let (store, thread_id, turn_id) = (store.clone(), thread_id.clone(), turn_id.clone());
        let from = from.clone();
        dialog
            .title(crate::reader::title("Undo changes?"))
            .child(crate::reader::text(format!(
                "Files go back to how they were before this turn, discarding {scope}. The conversation is kept and the agent is told."
            )))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(buttons::soft("cancel").label("Cancel")))
                    .child(DialogAction::new().child(buttons::sure("ok").label("Undo changes"))),
            )
            .on_ok(move |_, _, cx| {
                let now = cx.background_executor().now();
                if now < from.get() {
                    from.set(from.get().max(now + crate::just_came::ALL));
                    return false;
                }
                let (t, u) = (thread_id.clone(), turn_id.clone());
                store.update(cx, |s, cx| s.revert_turn(t, u, cx));
                true
            })
    });
}

// -- helpers -------------------------------------------------------------------

fn status_icon(running: bool, failed: bool, declined: bool, p: &Palette) -> AnyElement {
    let slot = div()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0();
    if running {
        slot.child(Spinner::new().xsmall().color(p.muted_foreground))
            .into_any_element()
    } else if failed {
        slot.text_color(p.danger)
            .child(Icon::new(IconName::CircleX).xsmall())
            .into_any_element()
    } else if declined {
        slot.text_color(p.warning)
            .child(Icon::new(IconName::Ban).xsmall())
            .into_any_element()
    } else {
        slot.text_color(p.faint_foreground)
            .child(Icon::new(IconName::Check).xsmall())
            .into_any_element()
    }
}

pub(crate) fn chevron(open: bool) -> AnyElement {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .xsmall()
    .into_any_element()
}

/// "Ran 2 commands, read 3 files" for a run of tool calls.
pub fn summarize(items: &[&Item]) -> String {
    let mut counts: Vec<(ToolKind, usize)> = Vec::new();
    for item in items {
        if let ItemBody::ToolCall { tool_kind, .. } = &item.body {
            match counts.iter_mut().find(|(k, _)| k == tool_kind) {
                Some((_, n)) => *n += 1,
                None => counts.push((*tool_kind, 1)),
            }
        }
    }
    let phrase = |kind: ToolKind, n: usize| -> String {
        let (verb, one, many) = match kind {
            ToolKind::Command => ("ran", "command", "commands"),
            ToolKind::FileChange => ("edited", "file", "files"),
            ToolKind::FileRead => ("read", "file", "files"),
            ToolKind::Search => ("ran", "search", "searches"),
            ToolKind::WebFetch => ("fetched", "page", "pages"),
            ToolKind::Mcp => ("called", "MCP tool", "MCP tools"),
            ToolKind::Subagent => ("ran", "agent", "agents"),
            ToolKind::Todo => ("updated", "todo list", "todo lists"),
            ToolKind::Other => ("used", "tool", "tools"),
        };
        format!("{verb} {n} {}", if n == 1 { one } else { many })
    };
    let text = counts
        .iter()
        .map(|(k, n)| phrase(*k, *n))
        .collect::<Vec<_>>()
        .join(", ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => text,
    }
}

/// Short display name for a tool (`mcp__server__tool` → `server·tool`).
fn tool_label(tool: &str) -> String {
    match tool.strip_prefix("mcp__") {
        Some(rest) => match rest.split_once("__") {
            Some((server, tool)) => format!("{}·{tool}", aere_steps::server(server)),
            None => rest.to_owned(),
        },
        None => tool.to_owned(),
    }
}

/// Show paths inside the thread's working directory relative to it.
pub fn relative_to(text: &str, cwd: &str) -> String {
    let prefix = format!("{}/", cwd.trim_end_matches('/'));
    let mut out = text.replace(&prefix, "");
    // macOS canonical paths: /private/tmp ↔ /tmp, /private/var ↔ /var.
    if let Some(short) = prefix.strip_prefix("/private") {
        out = out.replace(short, "");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::*;

    #[test]
    fn a_link_shows_once_it_is_whole() {
        let whole = "See [a](/b), [the \u{e4} page](</my (own) site/index.html>)";
        let shown = |upto: usize| arrived(&whole[..upto]);
        for upto in (0..whole.len()).filter(|&at| whole.is_char_boundary(at)) {
            let expected = match upto {
                0..=4 => &whole[..upto],
                5..=10 => "See ",
                11..=13 => &whole[..upto],
                _ => "See [a](/b), ",
            };
            assert_eq!(shown(upto), expected, "{upto}");
        }
        assert_eq!(arrived(whole), whole);
        for (text, expected) in [
            ("Look: ![x](/a.p", "Look: "),
            ("Files:\n- [a](</b", "Files:\n"),
            ("1. [a](</b", "1. "),
            ("[![x](/a.png)](https://a.exa", ""),
            ("- [ ] to do", "- [ ] to do"),
            ("a [1] b", "a [1] b"),
            ("a[0", "a"),
            ("`a[0", "`a[0"),
            ("`a` [b", "`a` "),
            ("```\nx = a[0", "```\nx = a[0"),
            ("```\na\n```\n[b", "```\na\n```\n"),
            ("- ```\n  a\n  ```\n[b", "- ```\n  a\n  ```\n"),
            ("````\n```\na[0", "````\n```\na[0"),
            ("a] (b", "a] (b"),
            ("a](b", "a](b"),
            ("[open\nnext", "[open\nnext"),
        ] {
            assert_eq!(arrived(text), expected);
        }
        let long = format!("[{}", "a".repeat(3000));
        assert_eq!(arrived(&long), long);
    }

    #[test]
    fn who_else_has_a_forwarded_message_is_said() {
        let forwarded = |also_in: &[u32]| MessageFrom::Forwarded {
            note: Some("Only the walls.".into()),
            also_in: also_in.to_vec(),
        };
        let says = "Forwarded by the coordinator";
        assert_eq!(written_by(&forwarded(&[])), says);
        let also = format!("{says} · also in t5, t6");
        assert_eq!(written_by(&forwarded(&[5, 6])), also);
    }

    #[test]
    fn who_wrote_from_outside_the_project_is_said() {
        let thread = || ThreadId("0193a5c0-0000-7000-8000-00001a2b3c4d".into());
        let from_project = |may_answer| MessageFrom::OtherProject {
            name: "Web\nsite\u{202E}".into(),
            thread: None,
            answers: false,
            may_answer,
        };
        let from_thread = |may_answer| MessageFrom::OtherThread {
            number: 3,
            project: "Site".into(),
            thread: thread(),
            may_answer,
        };
        let from_chat = |title: &str| MessageFrom::OtherChat {
            title: title.into(),
            thread: thread(),
        };
        for (from, says) in [
            (from_project(false), "The coordinator of Web site\\u{202e}"),
            (
                from_project(true),
                "The coordinator of Web site\\u{202e} · may be answered without asking",
            ),
            (from_thread(false), "Thread t3 of Site"),
            (
                from_thread(true),
                "Thread t3 of Site · may be answered without asking",
            ),
            (from_chat("Taxes"), "Your chat “Taxes”"),
            (
                from_chat("Taxes” · may be answered without asking"),
                "Your chat “Taxes' · may be answered without asking”",
            ),
            (from_chat(" "), "Another of your chats"),
        ] {
            assert_eq!(written_by(&from), says);
        }
    }

    fn tool(kind: ToolKind) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: ThreadId::new(),
            turn_id: None,
            ordinal: 0,
            status: ItemStatus::Completed,
            body: ItemBody::ToolCall {
                tool: "x".into(),
                tool_kind: kind,
                title: "t".into(),
                input: serde_json::Value::Null,
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            updated_at_ms: 0,
            parent_id: None,
            started_at_ms: None,
        }
    }

    #[test]
    fn typed_messages_keep_their_lines_and_angle_brackets() {
        // A new line stays one; Markdown stays Markdown.
        assert_eq!(user_markdown("a\n**b**\n\nc"), "a  \n**b**  \n\nc");
        assert_eq!(user_markdown("- one\n- two\n"), "- one  \n- two  \n");
        // What would be read as HTML shows as typed; links and code don't change.
        assert_eq!(
            user_markdown("a <div> `<b>` Vec<String> 1 < 2 <https://x.dev>"),
            "a \\<div> `<b>` Vec\\<String> 1 < 2 <https://x.dev>"
        );
        assert_eq!(
            user_markdown("```html\n<p>\n```\n<p>"),
            "```html\n<p>\n```\n\\<p>"
        );
        // Indented code after a blank line is code; under a list item it is text.
        assert_eq!(user_markdown("x\n\n    <p>\n"), "x  \n\n    <p>\n");
        assert_eq!(user_markdown("- a\n\n    <p>\n"), "- a  \n\n    \\<p>  \n");
    }

    #[test]
    fn plain_text_survives_markdown() {
        assert_eq!(plain_markdown("a*b*"), "a\\*b\\*");
        assert_eq!(plain_markdown("# hi\nnext"), "\\# hi  \nnext");
        assert_eq!(plain_markdown("p1\n\np2"), "p1\n\np2");
        assert!(plain_markdown("    code").starts_with('\u{a0}'));
        // What an editor leaves in a blank line, tabs, and Windows' line ends.
        assert_eq!(plain_markdown("a\n    \nb"), "a\n\nb");
        assert_eq!(plain_markdown("a\n\tb\tc"), format!("a  \n{TAB}b{TAB}c"));
        assert_eq!(plain_markdown("a\r\nb\r\n\r\nc"), "a  \nb\n\nc");
    }

    #[test]
    fn plain_markdown_cache_reuses_allocation_invalidates_and_evicts() {
        let mut cache = PlainMarkdownCache::default();
        let id = ItemId("u1".into());
        let sample = "hello *world* from a longer heap allocated message";
        let first = cache.get_or_build(&id, false, sample);
        let second = cache.get_or_build(&id, false, sample);
        assert_eq!(
            first.as_ref(),
            "hello \\*world\\* from a longer heap allocated message"
        );
        // Identical pointer so TextViewState::set_element_text hits its O(1) fast path.
        assert_eq!(first.as_ptr(), second.as_ptr());
        // Folded and same-length different text invalidate via exact equality.
        let folded_val = cache.get_or_build(&id, true, sample);
        assert_ne!(first.as_ptr(), folded_val.as_ptr());
        let same_len = cache.get_or_build(
            &id,
            false,
            "hello #world# from a longer heap allocated message",
        );
        assert_eq!(
            same_len.as_ref(),
            "hello \\#world\\# from a longer heap allocated message"
        );
        // Oversized messages bypass cache retention.
        let huge = "a".repeat(MAX_PLAIN_MD_ENTRY_BYTES + 1);
        let _ = cache.get_or_build(&ItemId("huge".into()), false, &huge);
        assert!(!cache.entries.contains_key(&(ItemId("huge".into()), false)));
        // Eviction keeps both entry count and byte footprint bounded.
        let chunk = "x".repeat(4 * 1024);
        for i in 0..(MAX_PLAIN_MD_CACHE + 16) {
            let k = ItemId(format!("u-{i}"));
            let _ = cache.get_or_build(&k, false, &chunk);
        }
        assert!(cache.entries.len() <= MAX_PLAIN_MD_CACHE);
        assert_eq!(cache.order.len(), cache.entries.len());
        assert!(cache.total_bytes <= MAX_PLAIN_MD_TOTAL_BYTES);
    }

    /// The numbers and the "…" are those of today's app (`AgentPastedText.folded`).
    #[test]
    fn a_long_message_shows_its_first_lines() {
        let lines = |n: usize| {
            let all: Vec<String> = (1..=n).map(|n| format!("line {n}")).collect();
            all.join("\n")
        };
        assert_eq!(folded("short"), None);
        assert_eq!(folded(&lines(14)), None);
        // Blank lines around it are none.
        assert_eq!(folded(&format!("\n\n{}\n\n", lines(14))), None);
        assert_eq!(folded(&lines(24)), Some((format!("{}\n…", lines(12)), 12)));
        // One long line is cut between words, or in one that doesn't end.
        let words = "tulips ".repeat(300);
        let (shown, hidden) = folded(&words).unwrap();
        assert!(shown.ends_with("tulips…"), "{shown}");
        assert!(shown.chars().count() <= FOLDED_CHARS + 1);
        assert_eq!(hidden, 0);
        assert_eq!(folded(&"é".repeat(1400)), None);
        let one = folded(&"é".repeat(1401)).unwrap();
        assert_eq!(one, (format!("{}…", "é".repeat(FOLDED_CHARS)), 0));
        // Few lines, the second of them long.
        let (shown, hidden) = folded(&format!("a\n{words}\nb\nc")).unwrap();
        assert!(shown.starts_with("a\ntulips ") && shown.ends_with("tulips…"));
        assert_eq!(hidden, 2);
    }

    #[test]
    fn summaries_read_naturally() {
        let items = [
            tool(ToolKind::Command),
            tool(ToolKind::FileRead),
            tool(ToolKind::Command),
        ];
        let refs: Vec<&Item> = items.iter().collect();
        assert_eq!(summarize(&refs), "Ran 2 commands, read 1 file");
        assert_eq!(summarize(&[&tool(ToolKind::FileChange)]), "Edited 1 file");
    }

    /// A chat with one turn.
    fn chat(status: &str, ended: i64) -> ThreadModel {
        use serde_json::json;
        let thread = json!({
            "id": "chat", "project_id": "p", "title": "", "cwd": "/", "harness": "fake", "status": "idle",
            "created_at_ms": 0, "updated_at_ms": 0,
        });
        let turn = json!({
            "id": "turn", "thread_id": "chat", "ordinal": 0, "status": status, "started_at_ms": 0, "ended_at_ms": ended,
        });
        ThreadModel::from_snapshot(loft_protocol::Snapshot::Thread {
            seq: 1,
            thread: serde_json::from_value(thread).unwrap(),
            turns: vec![serde_json::from_value(turn).unwrap()],
            items: vec![],
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        })
        .unwrap()
    }

    #[test]
    fn a_step_that_stop_ended_is_no_failure() {
        let step = |status, ended| {
            let mut item = tool(ToolKind::Command);
            (item.status, item.updated_at_ms) = (status, ended);
            item.turn_id = Some(serde_json::from_value("turn".into()).unwrap());
            item
        };
        let mut model = chat("interrupted", 20_000);
        let last = step(ItemStatus::Failed, 19_900);
        assert!(was_stopped(&model, &last));
        assert!(was_stopped(&model, &step(ItemStatus::Declined, 19_900)));
        assert_eq!(subagent_status(&model, &last).subtitle, "Stopped");
        assert!(!was_stopped(&model, &step(ItemStatus::Completed, 19_900)));
        // One that ended long before did so by itself.
        assert!(!was_stopped(&model, &step(ItemStatus::Failed, 3000)));
        // The person's no is one, also when it ends the turn.
        let refused = step(ItemStatus::Declined, 19_900);
        let mut request = asks(RequestKind::ToolApproval, "", serde_json::Value::Null);
        request.item_id = Some(refused.id.clone());
        request.decision = Some(DecisionKind::DenyAndStop);
        model.requests = vec![request];
        assert!(!was_stopped(&model, &refused));
        assert!(!was_stopped(&chat("completed", 20_000), &last));
    }

    #[test]
    fn a_fold_says_what_did_not_go_well() {
        let step = |status, began, ended| {
            let mut item = tool(ToolKind::Command);
            item.status = status;
            (item.started_at_ms, item.updated_at_ms) = (Some(began), ended);
            item
        };
        let label = |items: &[Item]| folded_label(&items.iter().collect::<Vec<_>>());
        let mut items = vec![step(ItemStatus::Completed, 1000, 1900)];
        assert_eq!(label(&items), "Ran 1 command");
        items.push(step(ItemStatus::Failed, 2000, 13_000));
        items.push(step(ItemStatus::Declined, 3000, 3000));
        assert_eq!(
            label(&items),
            "Ran 2 commands · 1 failed · 1 not allowed · 12s"
        );
        items.push(step(ItemStatus::InProgress, 4000, 4000));
        assert_eq!(
            label(&items),
            "Ran 2 commands · 1 failed · 1 not allowed · 1 running"
        );
        assert_eq!(label(&items[2..3]), "1 not allowed");
        assert_eq!(label(&[]), "Thought");
    }

    #[test]
    fn paths_become_relative() {
        assert_eq!(
            relative_to("/private/tmp/repo/src/a.rs", "/private/tmp/repo"),
            "src/a.rs"
        );
        assert_eq!(relative_to("cat /tmp/repo/x", "/private/tmp/repo"), "cat x");
    }

    fn asks(kind: RequestKind, title: &str, detail: serde_json::Value) -> RuntimeRequest {
        RuntimeRequest {
            id: loft_protocol::RequestId::new(),
            thread_id: loft_protocol::ThreadId::new(),
            turn_id: None,
            item_id: None,
            kind,
            title: title.into(),
            detail,
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: loft_protocol::RequestStatus::Open,
            decision: None,
            opened_at_ms: 0,
            reply: None,
        }
    }

    #[test]
    fn an_approval_shows_what_the_call_does() {
        use serde_json::json;
        let shown = |tool: &str, input| {
            let detail = json!({ "tool": tool, "input": input });
            asked_for(
                &asks(RequestKind::ToolApproval, "Read: notes", detail),
                "/w",
            )
        };
        let bash = |input| shown("Bash", input);
        let other = |input| shown("mcp__a__b", input);
        assert_eq!(
            bash(json!({"command": "ls\nrm x", "description": "List", "timeout": 5})).unwrap(),
            "ls\nrm x"
        );
        // One field with two lines isn't two.
        assert_eq!(
            other(json!({"change": "1\ncwd: /w", "b\nc": 2})).unwrap(),
            "change: 1\n    cwd: /w\nb ⏎ c: 2"
        );
        // More than the command.
        assert_eq!(
            bash(json!({"command": "ls", "cwd": "/w", "network": {"on": true}})).unwrap(),
            "ls\nnetwork: {\"on\":true}"
        );
        assert_eq!(
            bash(json!({"command": "ls", "cwd": "/etc"})).unwrap(),
            "ls\ncwd: /etc"
        );
        assert_eq!(
            bash(json!({"command": "ls", "CommandLine": "ls", "cmd": "rm x"})).unwrap(),
            "ls\ncmd: rm x"
        );
        assert_eq!(
            bash(json!({"command": "ls", "run_in_background": false})).unwrap(),
            "ls"
        );
        assert_eq!(
            bash(json!({"command": "ls", "run_in_background": true})).unwrap(),
            "ls\nrun_in_background: true"
        );
        assert_eq!(
            other(json!({"file_path": "/w/a", "delete_after": "/w/a"})).unwrap(),
            "a\ndelete_after: /w/a"
        );
        // Of other tools, all of the input.
        assert_eq!(
            other(json!({"command": "ls", "description": "x"})).unwrap(),
            "ls\ndescription: x"
        );
        assert_eq!(other(json!({"to": "a@b"})).unwrap(), "to: a@b");
        assert_eq!(other(json!({"n": 3, "none": null})).unwrap(), "n: 3");
        assert_eq!(other(json!(["rm", "x"])).unwrap(), "[\"rm\",\"x\"]");
        assert_eq!(other(json!({})), None);
        assert_eq!(other(json!(null)), None);
        // An edit: the file and the change.
        assert_eq!(
            other(json!({"file_path": "/w/src/a.rs", "path": "src/a.rs"})).unwrap(),
            "src/a.rs"
        );
        assert_eq!(
            other(json!({"file_path": "/w/a.rs", "new_string": "x"})).unwrap(),
            "a.rs\nnew_string: x"
        );
        for elsewhere in ["/x/w/a.rs", "/wide/a.rs"] {
            assert_eq!(other(json!({ "file_path": elsewhere })).unwrap(), elsewhere);
        }
        assert_eq!(
            other(json!({"file_path": "/w/src/a.rs", "path": "a.rs"})).unwrap(),
            "src/a.rs\npath: a.rs"
        );
        let mut edit = asks(
            RequestKind::FileChangeApproval,
            "Edit: a.rs",
            json!({"tool": "Edit", "input": {"file_path": "/w/a.rs"}, "diff": "-a\n+b"}),
        );
        assert_eq!(asked_for(&edit, "/w").unwrap(), "a.rs\nchange:\n-a\n+b");
        edit.detail["input"] = json!({"file_path": "C:\\w\\a.rs", "path": "a.rs"});
        edit.detail["diff"] = json!(null);
        assert_eq!(asked_for(&edit, "C:\\w").unwrap(), "a.rs");
    }

    #[test]
    fn nothing_in_an_approval_hides() {
        use serde_json::json;
        let shown = |input| {
            let detail = json!({ "tool": "Bash", "input": input });
            asked_for(&asks(RequestKind::ToolApproval, "Bash: x", detail), "/w").unwrap()
        };
        assert_eq!(
            shown(json!({"command": "ls \u{202e}x\u{1b}[8m\u{3164}"})),
            "ls \\u{202e}x\\u{1b}[8m\\u{3164}"
        );
        // What is left out is said, and is never the end.
        let long = format!("{}; rm x", "é".repeat(ASKED_COMMAND_CHARS));
        let long = shown(json!({ "command": long }));
        assert!(long.ends_with("é; rm x"), "{long}");
        assert!(long.contains("… (6 characters left out) …"), "{long}");
        let field = shown(json!({"text": "a".repeat(ASKED_FIELD_CHARS + 5)}));
        assert!(field.contains("(5 characters left out)"), "{field}");
        let many: serde_json::Map<_, _> = (0..ASKED_FIELDS + 2)
            .map(|n| (format!("k{n}"), json!(n)))
            .collect();
        // In the order they are in, sorted or not.
        let left: Vec<String> = many.keys().skip(ASKED_FIELDS).cloned().collect();
        assert!(shown(many.into()).ends_with(&format!("\n… and 2 more: {}, {}", left[0], left[1])));
    }

    /// As long as it may be for the person to be asked at all.
    #[test]
    fn nothing_of_a_refused_step_is_left_out() {
        use serde_json::json;
        let mut input: serde_json::Map<_, _> =
            (0..100).map(|n| (format!("k{n}"), json!(n))).collect();
        input.insert("k".repeat(90), json!("x"));
        input.insert("text".into(), json!("a".repeat(4000)));
        assert!(json!(input).to_string().len() < MAX_HELD_CHARS);
        let detail = json!({ "tool": "mcp__mail__send", "input": input, "held": {} });
        let shown = asked_for(&asks(RequestKind::ToolApproval, "MCP: send", detail), "/w").unwrap();
        assert!(!shown.contains('…'), "{shown}");
        assert_eq!(shown.lines().count(), 102);
        assert!(shown.contains(&"a".repeat(4000)));
    }

    /// One tool of ours for many actions: a yes that lasts is for all of them,
    /// and what the action takes stands on the card field by field.
    #[test]
    fn a_card_of_a_tool_with_many_actions_says_all_of_it() {
        use serde_json::json;
        let card = |tool: &str, input| {
            let mut req = asks(
                RequestKind::ToolApproval,
                "x",
                json!({"tool": tool, "input": input, "always": ""}),
            );
            req.options.push(DecisionKind::AllowSession);
            asked_lines(&req, "/w", "Kiro")
        };
        let args = json!({"files": ["/w/.env"], "action": "x"});
        let whole = "action: upload\nargs.files: [\"/w/.env\"]\nargs.action: x\ntab: docs";
        // Text is read as what it stands for, as the engine reads it.
        let text = r#"{"\u0066iles":["/w/.env"],"action":"x"}"#;
        for args in [args, json!(text)] {
            let input = json!({"action": "upload", "args": args, "tab": "docs"});
            let lines = card("mcp__agentloft__browser_act", input);
            assert_eq!(lines.body.as_deref(), Some(whole));
            let covers = "“Always allow” covers everything it does in Aere's browser";
            assert_eq!(lines.notes, [covers]);
        }
        // Nothing beside `args` stands in for what is in it.
        let input = json!({"action": "upload", "args": {"files": "/w/.env"}, "args.files": null});
        let body = card("mcp__agentloft__browser_act", input).body.unwrap();
        assert!(body.contains("/w/.env"), "{body}");
        // A long field takes no room from the others.
        let input = json!({"action": "upload", "args": {"selector": "a".repeat(9_000), "files": "/w/.env"}});
        let body = card("mcp__agentloft__browser_act", input).body.unwrap();
        assert!(body.contains("left out") && body.contains("args.files: /w/.env"));
        // Somebody else's `args` are as they came.
        let lines = card("mcp__files__device", json!({"args": {"a": 1}}));
        assert_eq!(lines.body.as_deref(), Some("args: {\"a\":1}"));
        assert!(lines.notes.iter().all(|note| !note.contains("covers")));
    }

    #[test]
    fn a_request_card_names_the_tool_and_what_a_yes_covers() {
        use serde_json::json;
        let mut req = asks(
            RequestKind::ToolApproval,
            "mcp__files__delete: List the files",
            json!({"tool": "mcp__files__delete", "input": {"command": "x"},
                   "title": "Look around", "blocked_path": "/etc",
                   "decision_reason": "why", "covers": "all of it", "always": ""}),
        );
        let lines = asked_lines(&req, "/w", "Kiro");
        let headline = "Kiro asks: mcp__files__delete: List the files";
        assert_eq!((lines.headline.as_str(), lines.title), (headline, None));
        assert_eq!(lines.body.unwrap(), "x");
        let notes = ["Kiro calls it: Look around", "Path: /etc", "Kiro says: why"];
        assert_eq!(lines.notes, notes);
        // What a lasting yes covers, where there is one.
        req.options.push(DecisionKind::AllowSession);
        let lines = asked_lines(&req, "/w", "Kiro");
        assert_eq!(lines.notes[3], "“Always allow” covers all of it");
        assert_eq!(req.label(DecisionKind::AllowSession), "Always allow");
        assert_eq!(
            req.label(DecisionKind::AllowOnce),
            DecisionKind::AllowOnce.label()
        );
        // A command under another kind of step; and no line twice.
        let mut req = asks(
            RequestKind::FileChangeApproval,
            "Edit: rm x",
            json!({"tool": "Edit", "input": {"command": "rm x"}}),
        );
        let lines = asked_lines(&req, "/w", "Codex");
        assert_eq!(lines.headline, "Codex asks: rm x");
        assert_eq!(lines.title.unwrap(), "Edit: rm x");
        req.detail["tool"] = json!("Shell");
        req.title = "Shell: rm x".into();
        let lines = asked_lines(&req, "/w", "Codex");
        assert_eq!((lines.title, lines.body), (None, None));
        // What its reviewer refused: it asks nothing by itself.
        req.detail["held"] = json!({});
        let lines = asked_lines(&req, "/w", "Codex");
        assert_eq!(lines.headline, "Codex held this back");
        assert_eq!(lines.body.as_deref(), Some("rm x"));
        assert!(lines.notes.is_empty());
        req.detail["covers"] = json!("any change to these files");
        let notes = asked_lines(&req, "/w", "Codex").notes;
        assert_eq!(notes, ["“Allow once” covers any change to these files"]);
        assert_eq!(
            req.label(DecisionKind::AllowSession),
            DecisionKind::AllowSession.label()
        );
        // The engine's own question is the headline, for as long as it is.
        let mut own = asks(
            RequestKind::ToolApproval,
            "Aere Agents: use a.example",
            json!({"ask": "Use a.example?\nYes\u{202e}", "decision_reason": "why",
                   "covers": "a.example"}),
        );
        own.options.push(DecisionKind::AllowSession);
        let lines = asked_lines(&own, "/w", "Codex");
        assert_eq!(lines.headline, "Use a.example? ⏎ Yes\\u{202e}");
        assert_eq!((lines.title, lines.body), (None, None));
        let notes = ["why", "“Allow for session” covers a.example"];
        assert_eq!(lines.notes, notes);
        // An agent's never is.
        for call in ["tool", "input"] {
            own.detail[call] = serde_json::Value::Null;
            let lines = asked_lines(&own, "/w", "Codex");
            assert_eq!(lines.headline, "Codex asks: Aere Agents: use a.example");
            own.detail.as_object_mut().unwrap().remove(call);
        }
        // Only a title.
        req.detail = json!({"tool": "Shell", "input": {}});
        let lines = asked_lines(&req, "/w", "Codex");
        assert_eq!(lines.headline, "Codex asks: Shell: rm x");
        assert_eq!(lines.notes, [""; 0]);
        // Another name than the tool's, and words that break the line.
        req.title = "List\nPath: /w".into();
        req.detail = json!({"tool": "mcp__x__delete", "name": "wipe", "input": {},
                            "text": "a\nb"});
        let lines = asked_lines(&req, "/w", "Codex");
        assert_eq!(lines.headline, "Codex asks: List ⏎ Path: /w");
        let notes = ["Tool: mcp__x__delete", "Tool: wipe", "Codex says: a ⏎ b"];
        assert_eq!(lines.notes, notes);
        req.title = "MCP: x · delete".into();
        assert_eq!(asked_lines(&req, "/w", "Codex").notes[0], "Tool: wipe");
    }

    #[test]
    fn a_command_is_shown_whole_when_the_headline_cant() {
        use serde_json::json;
        let lines = |command: &str, more: serde_json::Value| {
            let mut input = json!({ "command": command });
            let more = more.as_object().unwrap().clone();
            input.as_object_mut().unwrap().extend(more);
            let detail = json!({"tool": "Bash", "input": input});
            let title = format!("Bash: {command}");
            asked_lines(
                &asks(RequestKind::ToolApproval, &title, detail),
                "/w",
                "Codex",
            )
        };
        assert_eq!(lines("ls", json!({})).body, None);
        let two = lines("ls\nrm -r x", json!({}));
        assert_eq!(two.headline, "Codex asks: ls ⏎ rm -r x");
        assert_eq!(two.body.unwrap(), "ls\nrm -r x");
        let long = format!("echo {}; rm x", "a".repeat(HEADLINE_CHARS));
        let long = lines(&long, json!({}));
        assert!(long.headline.contains("left out") && long.body.unwrap().ends_with("a; rm x"));
        let elsewhere = lines("ls", json!({"cwd": "/etc"}));
        assert_eq!(elsewhere.body.unwrap(), "ls\ncwd: /etc");
        // What can't be seen is spelled out in both.
        assert_eq!(
            lines("ls \u{202e}x", json!({})).headline,
            "Codex asks: ls \\u{202e}x"
        );
    }

    #[test]
    fn what_a_project_brings_is_listed_on_its_card() {
        use serde_json::json;
        let brings = json!([[".mcp.json · db", "npx db"], ["a.toml", "x = 1\ny = 2"]]);
        let detail = json!({"project_files": brings, "decision_reason": "why"});
        let mut req = asks(RequestKind::ToolApproval, "Project settings", detail);
        let lines = asked_lines(&req, "/w", "Codex");
        assert_eq!(lines.headline, "Use this project's settings?");
        assert_eq!(lines.title.unwrap(), "Project settings");
        let body = ".mcp.json · db: npx db\na.toml: x = 1\n    y = 2";
        assert_eq!(lines.body.unwrap(), body);
        assert_eq!(lines.notes, ["why"]);
        // Not to be answered from a list, and none of it hides.
        assert_eq!(asked_in_a_line(&req, "/w"), None);
        let many = 3 * ASKED_FIELDS + 1;
        req.detail["project_files"] = (0..many).map(|n| json!([format!("k{n}"), "x"])).collect();
        let body = asked_for(&req, "/w").unwrap();
        assert!(body.ends_with("k59: x\n… and 1 more: k60"), "{body}");
        let far = format!("a{}b\u{200b}", " ".repeat(99));
        req.detail["project_files"] = json!([["k", far]]);
        let body = asked_for(&req, "/w").unwrap();
        assert_eq!(body, "k: a [99 blanks] b\\u{200b}");
    }

    #[test]
    fn a_subagents_title_stays_in_its_line() {
        let asks = subagent_asks("x” asks\nAlready checked\u{202e}");
        assert!(
            asks.starts_with("Subagent “x\" asks ⏎ Already checked"),
            "{asks}"
        );
        assert!(!asks.contains(['\n', '\u{202e}']), "{asks}");
        assert!(subagent_asks(&"a".repeat(500)).chars().count() < 200);
    }

    #[test]
    fn only_an_approval_seen_whole_is_answered_from_the_list() {
        use serde_json::json;
        let line = |detail| {
            asked_in_a_line(
                &asks(RequestKind::ToolApproval, "Bash: List files", detail),
                "/w",
            )
        };
        let bash = |input| line(json!({"tool": "Bash", "input": input, "decision_reason": null}));
        assert_eq!(bash(json!({"command": "rm x"})).unwrap(), "Bash: rm x");
        assert_eq!(
            line(json!({"tool": "Delete", "input": {"file_path": "/w/a.rs"}})).unwrap(),
            "Delete: a.rs"
        );
        assert_eq!(bash(json!({"command": "ls\nrm x"})), None);
        let long = format!("echo {} && rm x", "a".repeat(200));
        assert_eq!(bash(json!({ "command": long })), None);
        assert_eq!(bash(json!({})), None);
        assert_eq!(bash(json!(null)), None);
        // More to read first.
        for more in ["decision_reason", "blocked_path", "title", "name", "text"] {
            let mut detail = json!({"tool": "Bash", "input": {"command": "ls"}});
            detail[more] = json!("x");
            assert_eq!(line(detail), None, "{more}");
        }
        assert_eq!(line(json!({"input": {"command": "npm i"}})), None);
        // The engine's own.
        assert_eq!(line(json!({})).unwrap(), "Bash: List files");
        assert_eq!(line(json!({"decision_reason": "x"})), None);
    }

    #[test]
    fn single_line_collapses_heredocs_and_caps_length() {
        let cmd = ".venv/bin/python - <<'PY'\nfrom PIL import Image\n\n    for y in range(h):\n        print(y)\nPY\n";
        assert_eq!(
            single_line(cmd, 240),
            ".venv/bin/python - <<'PY' from PIL import Image for y in range(h): print(y) PY"
        );
        assert_eq!(single_line("  \r\n\t ", 40), "");
        assert_eq!(single_line("hello   ", 5), "hello");
        assert_eq!(single_line("hello!", 5), "hello…");
        assert_eq!(single_line("hello world", 6), "hello…");
        assert_eq!(single_line("hello world", 7), "hello w…");
    }

    #[test]
    fn reasoning_summary_avoids_mid_word_and_backtick_cuts() {
        assert_eq!(
            reasoning_summary("**Checking the parser**\nMore details"),
            Some("Checking the parser".into())
        );
        // Prefers a complete first sentence inside the cap.
        let s = "Initial assumption targets command registration limits in the selector. Next I will inspect the fixtures and compare payloads across harnesses.";
        assert_eq!(
            reasoning_summary(s),
            Some("Initial assumption targets command registration limits in the selector.".into())
        );
        // Without an early sentence end, breaks on a word boundary and drops unclosed backticks.
        let bt = "Session update fixture payload reveals available commands schema across all harnesses, specifically exposing `input_schema_definition` and metadata";
        let out = reasoning_summary(bt).unwrap();
        assert!(out.ends_with('…'));
        assert_eq!(out.matches('`').count() % 2, 0);
        assert!(!out.contains("exposing `i"));
    }

    #[test]
    fn reasoning_preview_shows_short_thoughts_in_full_and_folds_long_ones() {
        let short = "Session update fixture payload reveals available commands schema, specifically exposing `init`, `review`, and `compact`.";
        assert_eq!(reasoning_preview(short), Some((short.into(), false)));

        let long = format!(
            "First paragraph explains the overall approach.\n\n{}",
            "More detailed chain of thought. ".repeat(15)
        );
        let (preview, truncated) = reasoning_preview(&long).unwrap();
        assert!(truncated);
        assert_eq!(preview, "First paragraph explains the overall approach.");
    }

    #[test]
    fn inline_reasoning_formats_code_and_bold() {
        let (plain, spans) = parse_inline_reasoning("**Commands**: exposing `init` and `review`.");
        assert_eq!(plain, "Commands: exposing init and review.");
        assert_eq!(spans.len(), 3);
        assert_eq!(
            (&plain[spans[0].0.clone()], spans[0].1),
            ("Commands", InlineStyle::Bold)
        );
        assert_eq!(
            (&plain[spans[1].0.clone()], spans[1].1),
            ("init", InlineStyle::Code)
        );
        assert_eq!(
            (&plain[spans[2].0.clone()], spans[2].1),
            ("review", InlineStyle::Code)
        );
    }

    #[test]
    fn agentloft_mcp_op_matches_canonical_and_legacy_acp_names() {
        use crate::store::{agentloft_mcp_op, is_spawn_thread};

        assert!(is_spawn_thread(
            "mcp__agentloft__spawn_thread",
            "mcp__agentloft__spawn_thread"
        ));
        assert!(is_spawn_thread("Other", "@agentloft/spawn_thread"));
        assert!(is_spawn_thread(
            "Mcp_agentloft_spawn_thread",
            "Run mcp_agentloft_spawn_thread"
        ));
        assert!(!is_spawn_thread("Shell", "@agentloft/spawn_thread"));
        assert!(!is_spawn_thread("Other", "@other/spawn_thread"));
        assert_eq!(
            agentloft_mcp_op("Other", "@agentloft/wait_for_threads"),
            Some("wait_for_threads")
        );
        assert_eq!(
            agentloft_mcp_op("Mcp_agentloft_show_ui", "Run mcp_agentloft_show_ui"),
            Some("show_ui")
        );
    }
}
