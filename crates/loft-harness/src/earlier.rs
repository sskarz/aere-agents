// Added for Aere Agents.
//! An agent's own earlier chats (`Harness::earlier_chats`): what it lists and
//! what was said in one. Files and programs that others write say it, so all
//! of it is cleaned and cut here, and nothing of an agent's is ever changed.

use crate::ToolResult;
use loft_protocol::{EarlierChat, EarlierPage, ItemBody, ItemStatus};
use serde_json::Value;
use std::collections::VecDeque;

/// As many of one page are taken.
pub const MOST_ON_A_PAGE: usize = 200;
/// The longest title kept, in characters.
pub const LONGEST_TITLE: usize = 200;
/// The longest id of a chat, in bytes.
pub const LONGEST_ID: usize = 512;
const LONGEST_PATH: usize = 4096;
const LONGEST_CURSOR: usize = 4096;

/// So many messages and steps of a chat are read, the newest.
pub const MOST_ITEMS: usize = 2_000;
/// The longest text of one of them, in bytes.
pub const LONGEST_TEXT: usize = 1024 * 1024;
/// All of them together, in bytes.
pub const MOST_BYTES: usize = 48 * 1024 * 1024;

/// The agent has no way to list its chats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListsNone;

impl std::fmt::Display for ListsNone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the agent doesn't list its earlier chats")
    }
}

impl std::error::Error for ListsNone {}

/// The agent doesn't have the chat any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the agent doesn't have this chat any more")
    }
}

impl std::error::Error for Gone {}

/// What can't be seen, or turns the writing round.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// `text` as one line that can be shown, at most `most` characters of it:
/// without what can't be seen or turns the writing round.
pub fn line(text: &str, most: usize) -> String {
    let (mut line, mut count, mut space) = (String::new(), 0, false);
    for c in text.chars() {
        if unseen(c) {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            space = count > 0;
            continue;
        }
        if count + usize::from(space) >= most {
            break;
        }
        if std::mem::take(&mut space) {
            line.push(' ');
            count += 1;
        }
        line.push(c);
        count += 1;
    }
    line
}

/// Whether a title only says that there is none: "New session", "Untitled
/// chat 3", "New session - 2026-12-25T…". Not "New chat button does nothing".
pub fn is_placeholder(title: &str) -> bool {
    let title = title.to_lowercase();
    let mut words = title.splitn(2, ' ');
    if !matches!(words.next(), Some("new" | "untitled")) {
        return false;
    }
    let rest = words.next().unwrap_or_default();
    let kinds = ["session", "chat", "conversation", "thread"];
    let Some(rest) = kinds.iter().find_map(|kind| rest.strip_prefix(kind)) else {
        return false;
    };
    let after = rest.trim_start_matches(|c: char| c.is_whitespace() || "-–—:#(".contains(c));
    rest.is_empty() || after.starts_with(|c: char| c.is_ascii_digit())
}

/// A time as agents write it: ISO 8601, or seconds or milliseconds since 1970.
pub fn when(at: &Value) -> Option<i64> {
    let ms = match at {
        Value::Number(n) => {
            let n = n.as_f64()?;
            // Past the year 5000 in seconds: those are milliseconds.
            if n > 1e11 { n } else { n * 1000.0 }
        }
        Value::String(text) if text.len() <= 64 => {
            let at = chrono::DateTime::parse_from_rfc3339(text).ok()?;
            at.timestamp_millis() as f64
        }
        _ => return None,
    };
    // Up to the year 9999: what comes after is no time.
    (ms > 0.0 && ms < 2.5e14).then_some(ms as i64)
}

/// Whether `id` can be the agent's id for a chat.
pub fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= LONGEST_ID && !id.chars().any(char::is_control)
}

/// One chat as the agent lists it. `None`: it has no id that could be used.
pub fn chat(id: &Value, title: &Value, folder: &Value, at: &Value) -> Option<EarlierChat> {
    let id = id.as_str().filter(|id| is_id(id))?;
    let folder = folder
        .as_str()
        .filter(|path| is_folder(path))
        .map(str::to_owned);
    Some(EarlierChat {
        id: id.to_owned(),
        title: line(title.as_str().unwrap_or_default(), LONGEST_TITLE),
        folder,
        updated_at_ms: when(at),
        ..Default::default()
    })
}

fn is_folder(path: &str) -> bool {
    let is_odd = |c: char| c.is_control() || unseen(c);
    !path.is_empty() && path.len() <= LONGEST_PATH && !path.chars().any(is_odd)
}

/// What the agent listed. No more is asked for after a page with nothing on
/// it: OpenCode says each time that there is.
pub fn page(chats: impl IntoIterator<Item = EarlierChat>, next: &Value) -> EarlierPage {
    let chats: Vec<_> = chats.into_iter().take(MOST_ON_A_PAGE).collect();
    let next = next
        .as_str()
        .filter(|next| !next.is_empty() && next.len() <= LONGEST_CURSOR && !chats.is_empty());
    EarlierPage {
        next: next.map(str::to_owned),
        chats,
        ..Default::default()
    }
}

/// One message or step of a chat, as it would be in a thread of ours.
#[derive(Debug, Clone)]
pub struct Said {
    pub body: ItemBody,
    /// What a tool gave back; of the person's message, only its pictures.
    pub result: Option<ToolResult>,
    pub status: ItemStatus,
    pub at_ms: Option<i64>,
}

impl Said {
    pub fn new(body: ItemBody, at_ms: Option<i64>) -> Self {
        Self {
            body,
            result: None,
            status: ItemStatus::Completed,
            at_ms,
        }
    }

    pub fn by_person(&self) -> bool {
        matches!(self.body, ItemBody::UserMessage { .. })
    }

    /// Cuts what is too long to keep. The bytes that are left.
    pub fn fit(&mut self) -> usize {
        let mut size = 256;
        let mut fit = |text: &mut String| {
            if text.len() > LONGEST_TEXT {
                text.truncate(text.floor_char_boundary(LONGEST_TEXT));
                text.push('…');
            }
            size += text.len();
        };
        match &mut self.body {
            ItemBody::UserMessage { text, .. }
            | ItemBody::AssistantMessage { text }
            | ItemBody::Reasoning { text }
            | ItemBody::Notice { text, .. }
            | ItemBody::Error { text } => fit(text),
            ItemBody::ToolCall {
                tool, title, input, ..
            } => {
                let whole = input.to_string().len();
                if whole > LONGEST_TEXT {
                    *input = Value::Object(Default::default());
                }
                fit(tool);
                fit(title);
                size += input.to_string().len();
            }
            _ => {}
        }
        if let Some(result) = &mut self.result {
            if result.output.len() > LONGEST_TEXT {
                let end = result.output.floor_char_boundary(LONGEST_TEXT);
                result.output.truncate(end);
                result.output.push('…');
            }
            size += result.output.len();
            size += result.images.iter().map(|i| i.data.len()).sum::<usize>();
        }
        size
    }
}

/// What was said in a chat, the oldest first. Holds only the newest of it,
/// whoever fills it.
#[derive(Debug, Default)]
pub struct Past {
    said: VecDeque<(Said, usize)>,
    bytes: usize,
    left_out: bool,
}

impl Past {
    pub fn push(&mut self, mut said: Said) {
        let size = said.fit();
        self.bytes += size;
        self.said.push_back((said, size));
        while self.said.len() > MOST_ITEMS || self.bytes > MOST_BYTES {
            let Some((_, size)) = self.said.pop_front() else {
                break;
            };
            self.bytes -= size;
            self.left_out = true;
        }
    }

    /// Whether the chat began before what is here.
    pub fn is_cut(&self) -> bool {
        self.left_out
    }

    pub fn set_cut(&mut self) {
        self.left_out = true;
    }

    pub fn is_empty(&self) -> bool {
        self.said.is_empty()
    }

    pub fn len(&self) -> usize {
        self.said.len()
    }

    /// What the person asked first, of what is here.
    pub fn first_message(&self) -> Option<&str> {
        self.said.iter().find_map(|(said, _)| match &said.body {
            ItemBody::UserMessage { text, .. } => Some(&text[..]),
            _ => None,
        })
    }

    pub fn into_said(self) -> impl Iterator<Item = Said> {
        self.said.into_iter().map(|(said, _)| said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(text: impl Into<String>) -> Said {
        Said::new(ItemBody::AssistantMessage { text: text.into() }, None)
    }

    #[test]
    fn a_title_is_one_line_that_can_be_seen() {
        assert_eq!(
            line("  Fix\n\tthe \u{202e}login\u{0} page ", 80),
            "Fix the login page"
        );
        assert_eq!(line("one two", 4), "one");
        assert_eq!(line("one two", 5), "one t");
        assert_eq!(line("👩‍💻 ok", 80), "👩‍💻 ok");
        assert_eq!(line(" \n ", 80), "");
    }

    #[test]
    fn some_titles_say_nothing() {
        for none in [
            "New session",
            "untitled chat 3",
            "New session - 2026-12-25T10:00:00Z",
            "New thread #4",
        ] {
            assert!(is_placeholder(none), "{none}");
        }
        for real in [
            "New chat button does nothing",
            "New",
            "",
            "Session",
            "New sessions",
            "Untitled chat - why",
        ] {
            assert!(!is_placeholder(real), "{real}");
        }
    }

    #[test]
    fn times_of_every_kind() {
        let at = Some(1_798_548_142_048);
        assert_eq!(when(&json!("2026-12-29T12:42:22.048Z")), at);
        assert_eq!(when(&json!("2026-12-29T13:42:22.048+01:00")), at);
        assert_eq!(when(&json!(1_798_548_142_048_i64)), at);
        assert_eq!(when(&json!(1_798_548_142)), Some(1_798_548_142_000));
        for none in [
            json!(true),
            json!(null),
            json!("soon"),
            json!(0),
            json!(-5),
            json!(1e300),
        ] {
            assert_eq!(when(&none), None, "{none}");
        }
        assert_eq!(when(&json!("9".repeat(100))), None);
    }

    #[test]
    fn a_chat_without_a_usable_id_is_none() {
        let none = Value::Null;
        for id in [
            json!(null),
            json!(""),
            json!(7),
            json!("a\nb"),
            json!("x".repeat(513)),
        ] {
            assert_eq!(chat(&id, &none, &none, &none), None);
        }
        let long = json!("/".repeat(5000));
        let it = chat(&json!("a"), &json!("t".repeat(900)), &long, &none).unwrap();
        assert_eq!((it.title.len(), it.folder), (LONGEST_TITLE, None));
    }

    #[test]
    fn a_page_holds_so_many_and_an_empty_one_is_the_last() {
        let one = |n: usize| chat(&json!(format!("{n}")), &json!("x"), &json!("/a"), &json!(1));
        let all = page((0..900).filter_map(one), &json!("more"));
        assert_eq!(
            (all.chats.len(), all.next.as_deref()),
            (MOST_ON_A_PAGE, Some("more"))
        );
        assert_eq!(page([], &json!("more")).next, None);
        assert_eq!(page(one(1), &json!("x".repeat(5000))).next, None);
    }

    #[test]
    fn a_folder_whose_name_cant_be_read_is_none() {
        let folder = |path: &str| {
            let chat = chat(&json!("a"), &json!(""), &json!(path), &json!(null));
            chat.unwrap().folder
        };
        assert_eq!(folder("/code/été 1").as_deref(), Some("/code/été 1"));
        for path in ["", "/code/\u{202e}etis", "/a\u{200b}", "/a\nb"] {
            assert_eq!(folder(path), None, "{path:?}");
        }
    }

    #[test]
    fn the_newest_of_a_long_chat_is_kept() {
        let mut past = Past::default();
        for n in 0..MOST_ITEMS + 5 {
            past.push(message(n.to_string()));
        }
        assert!(past.is_cut());
        assert_eq!(past.len(), MOST_ITEMS);
        let first = past.into_said().next().unwrap();
        assert_eq!(first.body, ItemBody::AssistantMessage { text: "5".into() });
    }

    #[test]
    fn long_texts_are_cut_and_all_of_them_have_a_limit() {
        let mut past = Past::default();
        for _ in 0..60 {
            // Its last letter would be cut in two.
            past.push(message(format!("x{}", "é".repeat(LONGEST_TEXT))));
        }
        assert!(past.bytes <= MOST_BYTES && past.is_cut() && past.len() > 40);
        for said in past.into_said() {
            let ItemBody::AssistantMessage { text } = said.body else {
                panic!("not a message");
            };
            assert!(text.len() <= LONGEST_TEXT + 3 && text.ends_with("é…"));
        }
    }

    #[test]
    fn a_step_with_a_huge_input_stays_without_it() {
        let mut past = Past::default();
        let mut step = Said::new(
            ItemBody::ToolCall {
                tool: "Write".into(),
                tool_kind: loft_protocol::ToolKind::FileChange,
                title: "a".into(),
                input: json!({ "content": "x".repeat(LONGEST_TEXT + 1) }),
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            None,
        );
        step.result = Some(ToolResult {
            output: "y".repeat(LONGEST_TEXT * 2),
            ..Default::default()
        });
        past.push(step);
        assert!(past.bytes < LONGEST_TEXT + 1000);
    }
}
