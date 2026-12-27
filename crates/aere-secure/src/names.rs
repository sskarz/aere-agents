use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

const MAX_CHARACTERS: usize = 60;
/// One character can go on for as long as somebody likes (a letter with a thousand accents).
const MAX_BYTES: usize = 1_000;

/// A machine's name as another one shows it: one line, nothing that hides or turns text around, at most 60 characters.
pub fn clean_name(name: &str) -> String {
    use GeneralCategory as Is;
    let shown: String = name
        .chars()
        .filter(|character| {
            !matches!(
                character.general_category(),
                Is::Control
                    | Is::Format
                    | Is::LineSeparator
                    | Is::ParagraphSeparator
                    | Is::PrivateUse
                    | Is::Surrogate
                    | Is::Unassigned
            )
        })
        .collect();
    let words: Vec<_> = shown.split(' ').filter(|word| !word.is_empty()).collect();
    let line = words.join(" ");
    let mut end = 0;
    for (start, character) in line.grapheme_indices(true).take(MAX_CHARACTERS) {
        if start + character.len() > MAX_BYTES {
            break;
        }
        end = start + character.len();
    }
    match line[..end].trim() {
        "" => "Unnamed Mac".to_owned(),
        short => short.to_owned(),
    }
}
