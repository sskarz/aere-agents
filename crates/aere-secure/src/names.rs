use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

const MAX_CHARACTERS: usize = 60;
/// One character can go on for as long as somebody likes (a letter with a thousand accents).
const MAX_BYTES: usize = 1_000;

/// A machine's name as another one shows it: one line, nothing that hides or turns text around, at most 60 characters.
pub fn clean_name(name: &str) -> String {
    match clean(name) {
        name if name.is_empty() => "Unnamed Mac".to_owned(),
        name => name,
    }
}

/// Letters that show as nothing, or only change the one before.
pub fn is_blank(character: char) -> bool {
    matches!(
        character,
        '\u{34F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'
            ..='\u{180F}' | '\u{2800}' | '\u{3164}' | '\u{FFA0}'
    )
}

/// Any other text from another machine, the same way. It may be empty.
pub(crate) fn clean(text: &str) -> String {
    use GeneralCategory as Is;
    let shown: String = text
        .chars()
        .filter(|character| {
            !is_blank(*character)
                && !matches!(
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
    let line = line[..end].trim();
    // These alone show nothing either (they choose how an emoji or a Japanese letter looks).
    let is_choice = |one| matches!(one, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}');
    if line.chars().all(|one| is_choice(one) || one == ' ') {
        return String::new();
    }
    line.to_owned()
}
