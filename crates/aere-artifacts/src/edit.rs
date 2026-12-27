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
    for (index, given) in edits.iter().enumerate() {
        let number = index + 1;
        if given.old.is_empty() {
            return Err(Problem::Slip(format!(
                "Edit {number}: needs old_text and new_text."
            )));
        }
        // Which line ends a file has doesn't show, and agents write "\n": both are looked for.
        let windows = (given.old.contains('\n') && text.contains("\r\n"))
            .then(|| with_windows_ends(given))
            .filter(|windows| windows.old != given.old);
        let mut count = 0;
        let mut found = None;
        for edit in [Some(given), windows.as_ref()].into_iter().flatten() {
            let (place, more) = places(&text, &edit.old);
            count += more;
            found = found.or(place.map(|place| (place, edit)));
        }
        let Some((place, edit)) = found else {
            return Err(Problem::Slip(format!(
                "Edit {number}: old_text isn't in {name} (the latest). Read it again with read_artifact."
            )));
        };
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

fn with_windows_ends(edit: &Edit) -> Edit {
    let ends = |text: &str| text.replace("\r\n", "\n").replace('\n', "\r\n");
    Edit {
        old: ends(&edit.old),
        new: ends(&edit.new),
    }
}

/// Where `old` first starts, and how often it does, overlapping ones too ("aa" is twice in "aaa"). Not in the middle of a Windows line end.
/// Stops after 100: that is enough to say no, and a space is in a long text a million times.
fn places(text: &str, old: &str) -> (Option<usize>, usize) {
    let (mut first, mut count) = (None, 0);
    let mut from = 0;
    for _ in 0..=100 {
        let Some(place) = text[from..].find(old).map(|found| from + found) else {
            break;
        };
        if !(old.starts_with('\n') && text[..place].ends_with('\r')) {
            first = first.or(Some(place));
            count += 1;
        }
        from = place + text[place..].chars().next().map_or(1, char::len_utf8);
    }
    (first, count)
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

    #[test]
    fn lines_that_end_as_on_windows_are_found() {
        let made = |old: &str, new: &str| apply(&[edit(old, new)], "a\r\nb\r\nc\n", "a1 v1");
        assert_eq!(made("a\nb", "x\ny\r\nz").unwrap(), "x\r\ny\r\nz\r\nc\n");
        assert_eq!(
            made("a\r\nb", "x\ny").unwrap(),
            "x\ny\r\nc\n",
            "as it was asked"
        );
        assert_eq!(made("c\n", "d\n").unwrap(), "a\r\nb\r\nd\n");
        assert!(made("b\na", "x").is_err());
        assert_eq!(
            made("\nb", "").unwrap(),
            "a\r\nc\n",
            "no half of a line end is left"
        );
        let mixed = "a\r\nb\r\n-\r\na\nb\n";
        let slip = apply(&[edit("a\nb", "x")], mixed, "a1 v1").unwrap_err();
        assert!(slip.words().contains("appears 2 times"), "{slip:?}");
        // (Not quick, this would not end.)
        let ends = "\r\n".repeat(1_000_000);
        assert!(apply(&[edit(&"\n\r".repeat(100_000), "x")], &ends, "a1 v1").is_err());
    }
}
