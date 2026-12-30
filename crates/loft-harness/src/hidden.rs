// Added for Aere Agents.
//! What an agent says without the person's own key in it: it was given one,
//! and nobody but the agent gets to see it.

use loft_protocol::SecretString;

/// As long a part of a key says something of it.
const PART: usize = 8;

/// Whether some of `key` is in `text`: also a part, as where the text was cut.
pub fn holds_some_of(text: &str, key: &SecretString) -> bool {
    let key = key.expose();
    match key.len() <= PART || !key.is_ascii() {
        true => !key.is_empty() && text.contains(key),
        false => (0..=key.len() - PART).any(|at| text.contains(&key[at..at + PART])),
    }
}

/// `said` with a mark in the place of `key`, or nothing of it where only a
/// part of the key stands there.
pub fn without_key(said: String, key: &SecretString) -> String {
    if !holds_some_of(&said, key) {
        return said;
    }
    let said = said.replace(key.expose(), "[key]");
    match holds_some_of(&said, key) {
        true => "(left out: it had a key in it)".into(),
        false => said,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neither_a_key_nor_a_part_of_it_is_left() {
        let key = SecretString::new("sk-made-up-0123456789");
        let said = |text: &str| without_key(text.into(), &key);
        assert_eq!(said("It has expired."), "It has expired.");
        assert_eq!(said("no: sk-made-up-0123456789."), "no: [key].");
        let gone = "(left out: it had a key in it)";
        assert_eq!(said("no: sk-made-up-01…"), gone);
        assert_eq!(said("sk-made-up-0123456789, ends in 23456789"), gone);
        let none = SecretString::new("");
        assert_eq!(without_key("a".into(), &none), "a");
        assert!(!holds_some_of("a", &none));
    }
}
