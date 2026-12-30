//! How each machine is called on a command line.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

/// The longest, in letters.
const LONGEST: usize = 40;

/// A machine that gets a name.
#[derive(Clone, Debug)]
pub struct Named {
    pub id: Uuid,
    /// "Mac mini".
    pub name: String,
    /// Whose it is, also after it was set up again: the machine's key.
    pub owner: String,
    /// The one it has.
    pub kept: Option<String>,
}

/// "Mac mini" is `mac-mini`, a second one of that name `mac-mini-2`. A machine keeps its own until it is renamed. `given`: whose each was
/// before; an agent may still know it, so nobody else gets it.
pub fn aliases(machines: &[Named], given: &HashMap<String, String>) -> HashMap<Uuid, String> {
    let mut used = HashSet::new();
    let mut all = HashMap::new();
    let is_given = |name: &str, to: &Named| given.get(name).is_none_or(|owner| *owner == to.owner);
    for machine in machines {
        let Some(kept) = &machine.kept else { continue };
        let is_of_its_name = kept
            .strip_prefix(&alias(&machine.name))
            .is_some_and(|rest| rest.is_empty() || is_number(rest));
        if is_of_its_name && is_given(kept, machine) && used.insert(kept.clone()) {
            all.insert(machine.id, kept.clone());
        }
    }
    for machine in machines {
        if all.contains_key(&machine.id) {
            continue;
        }
        let base = alias(&machine.name);
        let mut name = base.clone();
        let mut number = 2;
        while used.contains(&name) || !is_given(&name, machine) {
            name = format!("{base}-{number}");
            number += 1;
        }
        used.insert(name.clone());
        all.insert(machine.id, name);
    }
    all
}

/// "-2".
fn is_number(rest: &str) -> bool {
    rest.strip_prefix('-')
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// Small letters, digits and single dashes: nothing that `ssh`, `scp` or a shell reads as something else.
pub fn alias(name: &str) -> String {
    let mut alias = String::new();
    for letter in name.chars() {
        let plain = plain(letter);
        if plain.is_empty() {
            if !matches!(letter, '\'' | '\u{2019}' | '\u{300}'..='\u{36f}')
                && !alias.is_empty()
                && !alias.ends_with('-')
            {
                alias.push('-');
            }
        } else {
            alias.push_str(plain.as_str());
        }
        if alias.len() >= LONGEST {
            break;
        }
    }
    alias.truncate(LONGEST);
    let alias = alias.trim_end_matches('-');
    if alias.is_empty() {
        "machine".to_owned()
    } else {
        alias.to_owned()
    }
}

/// The letter without its marks, small. Empty: none of a-z or 0-9.
fn plain(letter: char) -> String {
    let small: String = letter.to_lowercase().collect();
    let plain = match small.as_str() {
        "à" | "á" | "â" | "ã" | "ä" | "å" | "ā" | "ă" | "ą" => "a",
        "ç" | "ć" | "č" => "c",
        "ď" => "d",
        "è" | "é" | "ê" | "ë" | "ē" | "ė" | "ę" | "ě" => "e",
        "ğ" => "g",
        "ì" | "í" | "î" | "ï" | "ī" | "į" => "i",
        "ñ" | "ń" | "ň" => "n",
        "ò" | "ó" | "ô" | "õ" | "ö" | "ō" | "ő" => "o",
        "ř" => "r",
        "ś" | "š" | "ş" => "s",
        "ť" | "ţ" => "t",
        "ù" | "ú" | "û" | "ü" | "ū" | "ů" | "ű" => "u",
        "ý" | "ÿ" => "y",
        "ź" | "ż" | "ž" => "z",
        other => other,
    };
    // ("İ" is an i and a mark.)
    plain
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(id: u128, name: &str, owner: &str, kept: Option<&str>) -> Named {
        Named {
            id: Uuid::from_u128(id),
            name: name.to_owned(),
            owner: owner.to_owned(),
            kept: kept.map(str::to_owned),
        }
    }

    fn names(machines: &[Named], given: &[(&str, &str)]) -> Vec<String> {
        let given = given.iter().map(|(a, b)| (a.to_string(), b.to_string()));
        let all = aliases(machines, &given.collect());
        machines.iter().map(|one| all[&one.id].clone()).collect()
    }

    #[test]
    fn a_name_is_one_word() {
        for (name, expected) in [
            ("Mac mini", "mac-mini"),
            ("Sam\u{2019}s MacBook Pro", "sams-macbook-pro"),
            ("書斎", "machine"),
            ("-oProxyCommand=x", "oproxycommand-x"),
            ("Büro 2", "buro-2"),
            ("Bu\u{308}ro", "buro"),
            ("a  --  b!", "a-b"),
            ("", "machine"),
            ("; rm -rf ~", "rm-rf"),
        ] {
            assert_eq!(alias(name), expected, "{name}");
        }
        let long = alias(&"ab ".repeat(100));
        assert!(long.len() <= LONGEST && !long.ends_with('-'), "{long}");
        assert_eq!(alias(&long), long, "it is its own");
    }

    /// An agent that has a yes for one machine and knows it by a name must not reach another one by it.
    #[test]
    fn a_name_stays_with_its_machine() {
        let one = named(1, "Mac mini", "a", Some("mac-mini"));
        let two = named(2, "Mac mini", "b", Some("mac-mini-2"));
        assert_eq!(
            names(&[two.clone(), one.clone()], &[]),
            ["mac-mini-2", "mac-mini"]
        );
        assert_eq!(names(&[two], &[]), ["mac-mini-2"], "the first one is gone");
        let new = named(2, "Mac mini", "b", None);
        assert_eq!(names(&[new.clone(), one], &[]), ["mac-mini-2", "mac-mini"]);
        // Renamed: a new one, and nobody gets the old one but the machine itself, also when it was set up again.
        let given = [("mac-mini", "a")];
        let renamed = named(1, "Studio", "a", Some("mac-mini"));
        assert_eq!(names(&[renamed, new], &given), ["studio", "mac-mini-2"]);
        let again = named(3, "Mac mini", "a", None);
        assert_eq!(names(&[again], &given), ["mac-mini"]);
        // What stands in the list isn't believed.
        let strange = named(1, "Mac mini", "a", Some("mac-mini-x"));
        assert_eq!(names(&[strange], &[]), ["mac-mini"]);
        let same = [
            named(1, "Mac mini", "a", Some("mac-mini")),
            named(2, "Mac mini", "b", Some("mac-mini")),
        ];
        assert_eq!(names(&same, &[]), ["mac-mini", "mac-mini-2"]);
    }
}
