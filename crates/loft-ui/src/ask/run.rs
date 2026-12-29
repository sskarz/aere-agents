// Changed for Aere Agents: new here.
//! The questions an agent asks at once, answered one after the other: what is picked, what was given, going back and on again. The agent gets
//! every answer together at the end. No window code (`sheet.rs` shows it).

use loft_protocol::{Question, QuestionAnswer};

/// Strip a leading or trailing "(Recommended)" from a choice: it shows as a tag. (Claude puts it at the end, Antigravity at the start.)
pub(super) fn split_recommended(label: &str) -> (&str, bool) {
    let is_mark = |text: &str| {
        ["(recommended)", "[recommended]"]
            .iter()
            .any(|mark| text.eq_ignore_ascii_case(mark))
    };
    const LONG: usize = "(recommended)".len();
    let label = label.trim();
    let cut = |at: usize| label.is_char_boundary(at).then(|| label.split_at(at));
    let end = label.len().checked_sub(LONG).and_then(cut);
    let start = cut(LONG.min(label.len()));
    let rest = match (start, end) {
        (_, Some((rest, mark))) if is_mark(mark) => rest,
        (Some((mark, rest)), _) if is_mark(mark) => rest,
        _ => return (label, false),
    };
    match rest.trim() {
        "" => (label, false),
        rest => (rest, true),
    }
}

/// What an answer leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Another question is on the screen now.
    Moved,
    /// The last one was answered or skipped.
    Done,
}

#[derive(Default)]
struct Answered {
    /// What was given. `None`: skipped, or not asked yet.
    given: Option<Vec<String>>,
    /// Which choices these are, if there is nothing else among them. (Two choices may read alike, so their words don't say it.)
    chosen: Option<Vec<usize>>,
    /// Answered or skipped once.
    was_asked: bool,
    /// Ticked, or the one picked before.
    picked: Vec<usize>,
    /// What was picked and typed when the question came up again: an answer from before.
    before: (Vec<usize>, String),
}

pub(super) struct Run {
    questions: Vec<Question>,
    answers: Vec<Answered>,
    at: usize,
}

impl Run {
    pub fn new(mut questions: Vec<Question>) -> Self {
        for question in &mut questions {
            question.multi_select &= !question.options.is_empty();
            question.allow_other |= question.options.is_empty();
        }
        Self {
            answers: questions.iter().map(|_| Answered::default()).collect(),
            questions,
            at: 0,
        }
    }

    pub fn count(&self) -> usize {
        self.questions.len()
    }

    /// Which question is on the screen.
    pub fn at(&self) -> usize {
        self.at
    }

    pub fn question(&self) -> Option<&Question> {
        self.questions.get(self.at)
    }

    pub fn questions(&self) -> &[Question] {
        &self.questions
    }

    pub fn is_last(&self) -> bool {
        self.at + 1 >= self.questions.len()
    }

    pub fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub fn is_picked(&self, option: usize) -> bool {
        (self.answers.get(self.at)).is_some_and(|answer| answer.picked.contains(&option))
    }

    /// Answered or skipped before, and here again.
    pub fn was_asked(&self) -> bool {
        self.answers.get(self.at).is_some_and(|a| a.was_asked)
    }

    /// Something was answered or picked.
    pub fn is_begun(&self) -> bool {
        self.answers
            .iter()
            .any(|a| a.was_asked || !a.picked.is_empty())
    }

    /// Ticked or typed since the question came up. `own`: what stands in its field.
    pub fn is_changed(&self, own: &str) -> bool {
        (self.answers.get(self.at))
            .is_some_and(|a| (&a.picked, own.trim()) != (&a.before.0, &a.before.1))
    }

    fn ticked(&self) -> Vec<usize> {
        let (Some(question), Some(answer)) = (self.question(), self.answers.get(self.at)) else {
            return Vec::new();
        };
        let mut picked = answer.picked.clone();
        picked.retain(|option| question.multi_select && *option < question.options.len());
        picked.sort_unstable();
        picked
    }

    fn label(&self, option: usize) -> Option<&String> {
        Some(&self.question()?.options.get(option)?.label)
    }

    /// What Send would give: the ticked choices and the person's own words.
    pub fn words(&self, own: &str) -> Vec<String> {
        let own = Some(own.trim().to_owned()).filter(|own| !own.is_empty());
        let ticked = self.ticked().into_iter();
        let ticked = ticked.filter_map(|option| self.label(option).cloned());
        ticked.chain(own).collect()
    }

    /// What is ticked or typed and not sent, for an answer that was written in the message box: it goes with that one. (Not an answer from
    /// before in the field: the new one is instead of it.)
    pub fn beside_a_message(&self, own: &str) -> Vec<String> {
        let is_old = (self.answers.get(self.at)).is_some_and(|a| own.trim() == a.before.1);
        self.words(if is_old { "" } else { own })
    }

    /// One press on a choice answers it, so Send only shows when there is something else to send.
    pub fn shows_send(&self, own: &str) -> bool {
        (self.question())
            .is_some_and(|q| q.multi_select || q.options.is_empty() || !own.trim().is_empty())
    }

    /// There is an answer to go on with: the one from before, or a new one.
    pub fn can_go_on(&self, own: &str) -> bool {
        self.was_asked() && (!self.is_changed(own) || !self.words(own).is_empty())
    }

    /// A press on a choice: it is ticked, or where only one may be picked, it is the answer.
    pub fn pick(&mut self, option: usize) -> Option<Step> {
        let question = self.questions.get(self.at)?;
        let label = question.options.get(option)?.label.clone();
        if !question.multi_select {
            self.settle(Some(vec![label]), vec![option]);
            return Some(self.next());
        }
        let picked = &mut self.answers[self.at].picked;
        match picked.iter().position(|one| *one == option) {
            Some(at) => _ = picked.remove(at),
            None => picked.push(option),
        }
        None
    }

    /// `None`: nothing to answer with.
    pub fn answer(&mut self, words: Vec<String>) -> Option<Step> {
        if words.is_empty() || self.questions.is_empty() {
            return None;
        }
        // What is ticked comes first in it (`words`).
        let mut ticked = self.ticked();
        let is_in = |(at, option): (usize, &usize)| words.get(at) == self.label(*option);
        if !ticked.iter().enumerate().all(is_in) {
            ticked.clear();
        }
        self.settle(Some(words), ticked);
        Some(self.next())
    }

    pub fn skip(&mut self) -> Option<Step> {
        if self.questions.is_empty() {
            return None;
        }
        self.settle(None, Vec::new());
        Some(self.next())
    }

    /// On without changing the answer from before.
    pub fn keep(&mut self) -> Option<Step> {
        self.was_asked().then(|| self.next())
    }

    pub fn back(&mut self) -> Option<Step> {
        self.can_go_back().then(|| {
            self.at -= 1;
            Step::Moved
        })
    }

    fn next(&mut self) -> Step {
        if self.is_last() {
            return Step::Done;
        }
        self.at += 1;
        Step::Moved
    }

    /// The answer stands, and is what shows when the person comes back. `picked`: the choices that the first of its words are.
    fn settle(&mut self, given: Option<Vec<String>>, mut picked: Vec<usize>) {
        let question = &self.questions[self.at];
        let mut own = Vec::new();
        for word in given.iter().flatten().skip(picked.len()) {
            match question.options.iter().position(|o| o.label == *word) {
                Some(option) if !picked.contains(&option) => picked.push(option),
                _ => own.push(word.as_str()),
            }
        }
        let chosen = (given.is_some() && own.is_empty()).then(|| picked.clone());
        let mut own = own.join(" ").trim().to_owned();
        // (A secret that was given is never shown again.)
        if question.secret {
            picked.clear();
            own.clear();
        }
        self.answers[self.at] = Answered {
            given,
            chosen,
            was_asked: true,
            picked: picked.clone(),
            before: (picked, own),
        };
    }

    /// What stands in question `at`'s field once it was answered.
    pub fn own_before(&self, at: usize) -> &str {
        self.answers.get(at).map_or("", |a| &a.before.1)
    }

    /// What the first question got: the choices picked, or all of it as words when some are the person's own.
    pub fn first_given(&self) -> (Vec<usize>, Option<String>) {
        let Some(answer) = self.answers.first() else {
            return (Vec::new(), None);
        };
        let given = answer.given.as_deref().unwrap_or_default();
        match &answer.chosen {
            Some(picked) => (picked.clone(), None),
            None if given.is_empty() => (Vec::new(), None),
            None => (Vec::new(), Some(given.join(", "))),
        }
    }

    /// For the agent. `None`: the person skipped all of them.
    pub fn reply(&self) -> Option<Vec<QuestionAnswer>> {
        let answers: Vec<QuestionAnswer> = (self.questions.iter().zip(&self.answers))
            .filter_map(|(question, answer)| {
                Some(QuestionAnswer {
                    id: question.id.clone(),
                    answers: answer.given.clone()?,
                })
            })
            .collect();
        (!answers.is_empty()).then_some(answers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::QuestionOption;

    fn question(id: &str, options: &[&str], multi_select: bool) -> Question {
        let option = |label: &&str| QuestionOption {
            label: (*label).to_owned(),
            description: String::new(),
        };
        Question {
            id: id.into(),
            question: format!("{id}?"),
            options: options.iter().map(option).collect(),
            multi_select,
            allow_other: true,
            ..Question::default()
        }
    }

    fn said(run: &Run) -> Vec<(String, String)> {
        let answers = run.reply().unwrap_or_default().into_iter();
        answers.map(|a| (a.id, a.answers.join("|"))).collect()
    }

    fn pair(id: &str, answer: &str) -> (String, String) {
        (id.into(), answer.into())
    }

    #[test]
    fn one_press_answers_and_goes_on_and_the_last_one_sends_all() {
        let mut run = Run::new(vec![
            question("db", &["SQLite", "Postgres"], false),
            question("extras", &["Tests", "Docs"], true),
        ]);
        assert!(!run.shows_send("") && !run.is_last() && !run.can_go_back());
        assert_eq!(run.pick(1), Some(Step::Moved));
        assert!(run.is_last() && run.can_go_back() && run.shows_send(""));
        assert_eq!(run.answer(run.words("")), None, "nothing is ticked");
        assert_eq!(run.pick(1), None);
        assert_eq!(run.pick(0), None);
        assert_eq!(run.words(" and more "), ["Tests", "Docs", "and more"]);
        assert_eq!(run.answer(run.words("")), Some(Step::Done));
        assert_eq!(
            said(&run),
            [pair("db", "Postgres"), pair("extras", "Tests|Docs")]
        );
    }

    #[test]
    fn a_cards_one_question_gives_choices_or_words() {
        let mut run = Run::new(vec![question("a", &["x", "y"], true)]);
        run.answer(vec!["x".into(), "y".into()]);
        assert_eq!(run.first_given(), (vec![0, 1], None));
        run.answer(vec!["y".into(), "but slowly".into()]);
        assert_eq!(run.first_given(), (vec![], Some("y, but slowly".into())));
    }

    #[test]
    fn of_two_choices_that_read_alike_the_pressed_one_counts() {
        let mut run = Run::new(vec![question("a", &["x", "x"], false)]);
        run.pick(1);
        assert_eq!(run.first_given(), (vec![1], None));
        let mut run = Run::new(vec![question("a", &["x", "x", "y"], true)]);
        run.pick(1);
        run.answer(run.words(""));
        assert_eq!(run.first_given(), (vec![1], None));
        assert!(run.is_picked(1) && !run.is_picked(0));
        run.pick(2);
        run.answer(run.words("own"));
        assert_eq!(run.first_given(), (vec![], Some("x, y, own".into())));
    }

    #[test]
    fn a_tick_goes_away_again() {
        let mut run = Run::new(vec![question("a", &["x", "y"], true)]);
        run.pick(0);
        run.pick(0);
        assert!(!run.is_picked(0) && !run.is_begun());
        assert_eq!(run.pick(9), None);
    }

    #[test]
    fn an_answer_from_before_stands_until_it_is_changed() {
        let mut run = Run::new(vec![
            question("a", &["x", "y"], false),
            question("b", &["x", "y"], true),
            question("c", &[], false),
        ]);
        assert!(!run.can_go_on("") && !run.can_go_on("typed"));
        run.pick(0);
        run.pick(1);
        // Back with a tick that wasn't sent: it is still there afterwards.
        assert_eq!(run.back(), Some(Step::Moved));
        assert!(run.was_asked() && run.is_picked(0) && run.can_go_on(""));
        assert_eq!(run.keep(), Some(Step::Moved));
        assert!(run.is_picked(1) && !run.was_asked() && !run.can_go_on(""));
        assert_eq!(run.keep(), None, "it was never answered");
        run.answer(vec!["y".into(), "own".into()]);
        run.back();
        assert_eq!(run.own_before(1), "own");
        assert!(run.is_picked(1) && run.can_go_on("own"));
        // All of it taken away: nothing to go on with.
        run.pick(1);
        assert!(!run.can_go_on("") && run.can_go_on("own"));
        assert_eq!(run.beside_a_message("own"), Vec::<String>::new());
        assert_eq!(run.beside_a_message("other"), ["other"]);
        run.skip();
        assert_eq!(run.answer(vec!["z".into()]), Some(Step::Done));
        assert_eq!(said(&run), [pair("a", "x"), pair("c", "z")]);
    }

    #[test]
    fn a_secret_is_kept_but_never_shown_again() {
        let secret = Question {
            secret: true,
            ..question("key", &[], false)
        };
        let mut run = Run::new(vec![secret, question("b", &[], false)]);
        run.answer(vec!["hunter2".into()]);
        run.back();
        assert_eq!(run.own_before(0), "");
        assert!(run.can_go_on(""));
        run.keep();
        run.answer(vec!["b".into()]);
        assert_eq!(said(&run), [pair("key", "hunter2"), pair("b", "b")]);
    }

    #[test]
    fn all_skipped_is_no_answer() {
        let mut run = Run::new(vec![
            question("a", &["x"], false),
            question("b", &[], false),
        ]);
        run.skip();
        assert_eq!(run.skip(), Some(Step::Done));
        assert!(run.reply().is_none());
        assert!(Run::new(vec![]).skip().is_none() && Run::new(vec![]).reply().is_none());
    }

    #[test]
    fn the_mark_of_what_is_recommended_is_a_tag() {
        for (label, shown) in [
            ("SQLite (Recommended)", "SQLite"),
            ("SQLite [recommended]", "SQLite"),
            (
                "(Recommended) Safe junk in ~/.cache",
                "Safe junk in ~/.cache",
            ),
        ] {
            assert_eq!(split_recommended(label), (shown, true));
        }
        for label in ["(Recommended)", "Postgres", "", "ééééééééééé"] {
            assert_eq!(split_recommended(label), (label, false));
        }
    }
}
