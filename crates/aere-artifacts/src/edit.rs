use crate::limits;
use crate::problem::Problem;

/// One change to a text: the only place that says `old` says `new` from now on.
#[derive(Clone, PartialEq, Eq)]
pub struct Edit {
    pub old: String,
    pub new: String,
}

/// `text` with `edits` made one after another, each on what the one before left. If one doesn't fit none is made, and the words say which and
/// why. `name` is what the text is called there: "a4 v5".
pub fn apply(edits: &[Edit], text: &str, name: &str) -> Result<String, Problem> {
    if edits.is_empty() || edits.len() > limits::EDITS {
        return Err(Problem::Slip(format!("Give 1 to {} edits.", limits::EDITS)));
    }
    let mut text = text.to_owned();
    for (index, edit) in edits.iter().enumerate() {
        let number = index + 1;
        if edit.old.is_empty() {
            return Err(Problem::Slip(format!(
                "Edit {number}: needs old_text and new_text."
            )));
        }
        let Some(place) = text.find(&edit.old) else {
            return Err(Problem::Slip(format!(
                "Edit {number}: old_text isn't in {name} (the latest). Read it again with read_artifact."
            )));
        };
        let count = 1 + others(&text, &edit.old, place);
        if count > 1 {
            let count = if count > 100 {
                "over 100".to_owned()
            } else {
                count.to_string()
            };
            return Err(Problem::Slip(format!(
                "Edit {number}: old_text appears {count} times in {name}; include more around it."
            )));
        }
        if text.len() - edit.old.len() + edit.new.len() > limits::FILE_BYTES {
            return Problem::refused(format!(
                "Edit {number} makes the file longer than 20 MB, the limit for one file."
            ));
        }
        text.replace_range(place..place + edit.old.len(), &edit.new);
    }
    Ok(text)
}

/// How often `old` starts after the place it was found, overlapping ones too ("aa" is twice in "aaa"). Stops at 100: that is enough to say
/// no, and a space is in a long text a million times.
fn others(text: &str, old: &str, mut place: usize) -> usize {
    let mut count = 0;
    while count < 100 {
        let after = place + text[place..].chars().next().map_or(1, char::len_utf8);
        let Some(found) = text[after..].find(old) else {
            break;
        };
        place = after + found;
        count += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(old: &str, new: &str) -> Edit {
        Edit {
            old: old.into(),
            new: new.into(),
        }
    }

    fn slip(edits: &[Edit], text: &str) -> String {
        match apply(edits, text, "a1 v1") {
            Err(Problem::Slip(words)) => words,
            other => panic!("no slip: {other:?}"),
        }
    }

    #[test]
    fn edits_are_made_in_order_on_what_the_one_before_left() {
        assert_eq!(
            apply(&[edit("one", "two"), edit("two!", "three")], "one!", "").unwrap(),
            "three"
        );
        assert_eq!(apply(&[edit("b", "")], "abc", "").unwrap(), "ac");
        assert_eq!(apply(&[edit("é", "e")], "né", "").unwrap(), "ne");
    }

    #[test]
    fn what_does_not_fit_says_which_and_why() {
        assert_eq!(
            slip(&[edit("a", "b"), edit("zz", "")], "a"),
            "Edit 2: old_text isn't in a1 v1 (the latest). Read it again with read_artifact."
        );
        assert_eq!(
            slip(&[edit("aa", "b")], "aaa"),
            "Edit 1: old_text appears 2 times in a1 v1; include more around it."
        );
        assert!(slip(&[edit("é", "b")], &"é".repeat(100)).contains("appears 100 times"));
        assert!(slip(&[edit("é", "b")], &"é".repeat(101)).contains("over 100 times"));
        assert!(slip(&[edit("", "b")], "a").contains("needs old_text"));
        assert!(slip(&[], "a").contains("1 to 50"));
        assert!(slip(&vec![edit("a", "a"); 51], "a").contains("1 to 50"));
        assert!(
            slip(&[edit("É", "b")], "E\u{301}").contains("isn't in"),
            "exactly as written"
        );
    }

    #[test]
    fn edits_never_grow_a_text_past_the_limit() {
        let half = "x".repeat(limits::FILE_BYTES / 2 + 1);
        let words = apply(&[edit("a", &half), edit("b", &half)], "ab", "").unwrap_err();
        assert!(
            matches!(&words, Problem::Refused(words) if words.starts_with("Edit 2")),
            "{words:?}"
        );
    }
}
