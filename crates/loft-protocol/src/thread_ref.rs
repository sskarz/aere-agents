// Changed for Aere Agents.
//! Another thread as context for a message: what the composer's `@` chip
//! is sent as, one line the agent can act on:
//!
//! ```text
//! [Aere Agents thread "Title" (thread_id 0193…): read it with the Aere Agents read_chat tool if it is relevant]
//! ```
//!
//! The core reads it back too: a thread the person named this way in a
//! message of theirs is one that thread's agent may read, whatever its
//! permissions (`loft-core`'s `agent_limits`).

use crate::ThreadId;

pub const OPEN: &str = "[Aere Agents thread \"";
pub const ID: &str = "\" (thread_id ";
pub const CLOSE: &str = "): read it with the Aere Agents read_chat tool if it is relevant]";

/// `line` as a thread reference (its title and thread), if it is exactly one.
pub fn parse(line: &str) -> Option<(&str, ThreadId)> {
    let inner = line.trim().strip_prefix(OPEN)?.strip_suffix(CLOSE)?;
    // The id is last and has no quote in it; the title may.
    let (title, id) = inner.rsplit_once(ID)?;
    let plain = !id.is_empty() && !id.contains(|c: char| c.is_whitespace() || c == '"');
    plain.then(|| (title, ThreadId(id.to_owned())))
}

/// `text` with nothing in it that [`ids`] would find: for what an agent
/// wrote and is sent as a message. Only the person can let an agent read a
/// thread by naming it.
pub fn without_ids(text: &str) -> std::borrow::Cow<'_, str> {
    if ids(text).next().is_none() {
        return text.into();
    }
    let lines: Vec<String> = text
        .lines()
        .map(|line| match parse(line) {
            Some(_) => format!("> {}", line.trim()),
            None => line.to_owned(),
        })
        .collect();
    lines.join("\n").into()
}

/// The threads `text` refers to, in order.
pub fn ids(text: &str) -> impl Iterator<Item = ThreadId> + '_ {
    let any = text.contains(OPEN);
    text.lines()
        .filter(move |_| any)
        .filter_map(|l| parse(l).map(|(_, id)| id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_ids_leaves_words_and_no_reference() {
        let line = |id: &str| format!("{OPEN}A \"title\"{ID}{id}{CLOSE}");
        assert_eq!(without_ids("plain\ntext\n"), "plain\ntext\n");
        let text = format!("see\n  {}  \r\nand\n{}", line("one"), line("two"));
        assert_eq!(ids(&text).count(), 2);
        let clean = without_ids(&text);
        assert_eq!(ids(&clean).count(), 0, "{clean}");
        // Still there to be read, and only done once.
        assert!(clean.contains("one") && clean.contains("two"), "{clean}");
        assert_eq!(without_ids(&clean), clean);
    }
}
