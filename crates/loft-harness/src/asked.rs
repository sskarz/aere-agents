//! The questions an agent waits on, while the person decides.
//!
//! Agents number their questions themselves and may use a number again. An
//! answer must never reach another question than the one on the card it was
//! given to, so each gets a name here that is never used twice.

/// More than any agent has open for a person; past that they are refused.
const MOST: usize = 200;

/// Questions nobody is asked, to be answered with a no.
#[derive(Debug, PartialEq)]
pub struct Refused<T> {
    /// One that was open, with its name: it is closed now.
    pub open: Option<(String, T)>,
    pub new: T,
}

#[derive(Debug)]
pub struct Asked<T> {
    count: u64,
    /// In the order they came: our name, the agent's id, the question.
    open: Vec<(String, String, T)>,
}

impl<T> Default for Asked<T> {
    fn default() -> Self {
        Self {
            count: 0,
            open: Vec::new(),
        }
    }
}

impl<T> Asked<T> {
    /// Keep a question until it is answered; returns our name for it. If one
    /// with the same id is still open, nobody could tell which of the two an
    /// answer is for, so neither is kept.
    pub fn add(&mut self, id: &str, new: T) -> Result<String, Box<Refused<T>>> {
        if let Some(ix) = self.open.iter().position(|(_, open, _)| open == id) {
            let (name, _, open) = self.open.remove(ix);
            let open = Some((name, open));
            return Err(Box::new(Refused { open, new }));
        }
        if self.open.len() >= MOST {
            return Err(Box::new(Refused { open: None, new }));
        }
        self.count += 1;
        let name = format!("{id}#{}", self.count);
        self.open.push((name.clone(), id.to_owned(), new));
        Ok(name)
    }

    /// The question of that name, which is then closed.
    pub fn take(&mut self, name: &str) -> Option<T> {
        let ix = self.open.iter().position(|(n, _, _)| n == name)?;
        Some(self.open.remove(ix).2)
    }

    /// The agent withdrew its question `id`: our name for it, and what it was.
    pub fn withdraw(&mut self, id: &str) -> Option<(String, T)> {
        let ix = self.open.iter().position(|(_, open, _)| open == id)?;
        let (name, _, question) = self.open.remove(ix);
        Some((name, question))
    }

    /// Every open question with its name, oldest first; none is open after.
    pub fn take_all(&mut self) -> Vec<(String, T)> {
        self.take_those(|_| true)
    }

    /// The same of some of them; the others stay open.
    pub fn take_those(&mut self, which: impl Fn(&T) -> bool) -> Vec<(String, T)> {
        self.open
            .extract_if(.., |(_, _, question)| which(question))
            .map(|(name, _, question)| (name, question))
            .collect()
    }

    pub fn any(&self, which: impl Fn(&T) -> bool) -> bool {
        self.open.iter().any(|(_, _, question)| which(question))
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

/// Nothing in it to show a person: empty, or only empty fields. A request
/// that says nothing else either is refused, there being nothing to say yes
/// to.
pub fn says_nothing(value: &serde_json::Value) -> bool {
    use serde_json::Value;
    match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.iter().all(says_nothing),
        Value::Object(o) => o.values().all(says_nothing),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_never_used_twice() {
        let mut asked = Asked::default();
        let first = asked.add("0", "ls").unwrap();
        assert_eq!(asked.take(&first), Some("ls"));
        let second = asked.add("0", "rm").unwrap();
        assert_ne!(first, second);
        assert_eq!(asked.take(&first), None, "an answer that comes late");
        assert_eq!(asked.take(&second), Some("rm"));
        assert!(asked.is_empty());
    }

    #[test]
    fn two_questions_with_one_id_are_both_given_back() {
        let mut asked = Asked::default();
        let name = asked.add("0", "ls").unwrap();
        let other = asked.add("1", "cat").unwrap();
        assert_eq!(
            asked.add("0", "rm"),
            Err(Box::new(Refused {
                open: Some((name.clone(), "ls")),
                new: "rm"
            }))
        );
        assert_eq!(asked.take(&name), None);
        assert_eq!(asked.take(&other), Some("cat"));
    }

    #[test]
    fn there_is_an_end_to_the_open_questions() {
        let mut asked = Asked::default();
        for n in 0..MOST {
            asked.add(&n.to_string(), n).unwrap();
        }
        let refused = Refused {
            open: None,
            new: MOST,
        };
        assert_eq!(asked.add("one more", MOST), Err(Box::new(refused)));
        asked.withdraw("0");
        assert!(asked.add("one more", MOST).is_ok());
    }

    #[test]
    fn a_withdrawn_question_takes_no_answer() {
        let mut asked = Asked::default();
        let name = asked.add("0", "ls").unwrap();
        assert_eq!(asked.withdraw("0"), Some((name.clone(), "ls")));
        assert_eq!(asked.withdraw("0"), None);
        assert_eq!(asked.take(&name), None);
    }

    #[test]
    fn some_are_taken_and_the_others_stay() {
        let mut asked = Asked::default();
        let ls = asked.add("0", "ls").unwrap();
        let rm = asked.add("1", "rm").unwrap();
        assert_eq!(asked.take_those(|what| *what == "ls"), [(ls, "ls")]);
        assert!(asked.any(|what| *what == "rm") && !asked.any(|what| *what == "ls"));
        assert_eq!(asked.take(&rm), Some("rm"));
    }

    #[test]
    fn all_are_taken_in_the_order_they_came() {
        let mut asked = Asked::default();
        let names: Vec<String> = (0..12)
            .map(|n| asked.add(&n.to_string(), n).unwrap())
            .collect();
        let all = asked.take_all();
        assert!(all.iter().map(|(name, _)| name).eq(&names));
        assert!(all.iter().map(|(_, n)| *n).eq(0..12));
        assert!(asked.is_empty());
    }
}
