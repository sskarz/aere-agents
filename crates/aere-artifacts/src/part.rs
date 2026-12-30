// Added for Aere Agents.
//! What the person picks on a design, and what they say about it there: a comment has one pin and one number, goes to a chat as one message,
//! and has what its agent said to that beside it until the person resolves it. The answer is read from the chat, so every agent gives one
//! without a tool of its own, also to a question it answers without changing anything.
//!
//! The canvas tells it (`it.described` and `it.draft` in assets/canvas). An agent wrote the page, so all of it is cut to size and held to one
//! line, inside its quotation marks.

use rusqlite::{OptionalExtension as _, params};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::artifacts::Artifact;
use crate::comments::{Anchor, Comment, CommentState, clean_body, numbers};
use crate::design::Frame;
use crate::limits;
use crate::problem::Problem;
use crate::store::Artifacts;
use crate::words::{line, quoted};

const NAME: usize = 80;
/// The kind of what is picked in a document.
const WORDS: &str = "words";
/// How much of an answer stands at its comment.
const ANSWER: usize = 600;
const NO_ANSWER: &str = "It stopped before it answered.";

/// A frame, a note, or one thing on a frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// "Button on Checkout", as the person reads it.
    pub name: String,
    /// The frame's id, its name and its page. Empty for a note.
    pub frame: String,
    pub frame_name: String,
    pub file: String,
    /// "Button". Empty for a frame or a note.
    pub kind: String,
    pub words: String,
    pub selector: String,
}

impl Part {
    /// `None`: it says nothing that can be used.
    pub fn from_canvas(told: &Value) -> Option<Self> {
        let text = |key: &str, most: usize| {
            let text = told.get(key).and_then(Value::as_str).unwrap_or_default();
            quoted(text, most)
        };
        let name = text("name", NAME);
        // (Of a document it is the words themselves that were picked.)
        let is_words = told["kind"] == WORDS;
        (!name.is_empty()).then(|| Self {
            name,
            frame: text("frame", NAME),
            frame_name: text("frameName", NAME),
            file: text("file", 200),
            kind: text("kind", 40),
            words: text("words", if is_words { 1_000 } else { 200 }),
            selector: text("selector", 400),
        })
    }

    /// The other way round.
    pub fn to_canvas(&self) -> Value {
        let mut told = Map::new();
        for (key, value) in [
            ("name", &self.name),
            ("frame", &self.frame),
            ("frameName", &self.frame_name),
            ("file", &self.file),
            ("kind", &self.kind),
            ("words", &self.words),
            ("selector", &self.selector),
        ] {
            if !value.is_empty() {
                told.insert(key.into(), value.clone().into());
            }
        }
        told.into()
    }

    /// The line an agent gets with the person's message.
    pub fn line(&self, handle: &str) -> String {
        if self.file.is_empty() {
            return format!("What I picked in {handle}: the note “{}”", self.words);
        }
        let frame = if self.frame_name.is_empty() {
            &self.name
        } else {
            &self.frame_name
        };
        if self.kind.is_empty() {
            return format!(
                "What I picked in {handle}: the frame “{frame}”, “{}”",
                self.file
            );
        }
        if self.kind == WORDS && !self.words.is_empty() {
            return format!(
                "What I picked in {handle}: the words “{}” in “{}”",
                self.words, self.file
            );
        }
        let mut line = format!("What I picked in {handle}: “{}”", self.kind.to_lowercase());
        if !self.words.is_empty() {
            line += &format!(" with the words “{}”", self.words);
        }
        if !self.selector.is_empty() {
            line += &format!(", “{}”,", self.selector);
        }
        line += &format!(" in “{}”", self.file);
        if !self.frame_name.is_empty() {
            line += &format!(" (the frame “{}”)", self.frame_name);
        }
        line
    }
}

/// Where on a design a comment is, and what became of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub part: Part,
    /// Where in the part, and where in the frame (there the pin stands once the part is gone): 0 to 1 across and down.
    pub at: [f64; 2],
    pub on: [f64; 2],
    /// Its number on the design. 0: none yet.
    pub number: u32,
    /// What the agent `by` said to it.
    pub answer: Option<String>,
    pub by: String,
    /// Why it has to be sent again.
    pub problem: Option<String>,
}

impl Place {
    fn from_canvas(told: &Value) -> Option<Self> {
        let part = Part::from_canvas(told).filter(|part| !part.frame.is_empty())?;
        let inside = |key: &str| numbers(told.get(key), 0.0, 1.0).unwrap_or([0.5, 0.5]);
        let word = |key: &str, most: usize| {
            let text = told.get(key).and_then(Value::as_str)?;
            Some(line(text, most)).filter(|text| !text.is_empty())
        };
        let number = told.get("number").and_then(Value::as_u64);
        Some(Self {
            part,
            at: inside("at"),
            on: inside("on"),
            number: number.unwrap_or_default().min(1_000_000) as u32,
            answer: word("answer", ANSWER),
            by: word("by", NAME).unwrap_or_default(),
            problem: word("problem", 300),
        })
    }

    fn to_value(&self) -> Value {
        let mut told = self.part.to_canvas();
        told["at"] = json!(self.at);
        told["on"] = json!(self.on);
        told["number"] = self.number.into();
        if let Some(answer) = &self.answer {
            told["answer"] = answer.clone().into();
            told["by"] = self.by.clone().into();
        }
        if let Some(problem) = &self.problem {
            told["problem"] = problem.clone().into();
        }
        told
    }
}

/// [`Anchor`]'s, of a comment on a design.
pub(crate) fn place_in(anchor: &Value) -> Option<Box<Place>> {
    Place::from_canvas(anchor.get("design")?).map(Box::new)
}

pub(crate) fn to_value(place: &Place) -> Value {
    place.to_value()
}

impl Anchor {
    /// Where on a design the person began a comment, as its canvas tells it. `None`: nowhere.
    pub fn on_design(told: &Value) -> Option<Self> {
        let mut told = told.clone();
        if let Some(told) = told.as_object_mut() {
            // (Those are Aere's to say.)
            for own in ["number", "answer", "by", "problem"] {
                told.remove(own);
            }
        }
        let anchor = Self::from_value(&json!({ "design": told }));
        anchor.design().is_some().then_some(anchor)
    }
}

/// "Comment 3 on a7: make it red", and what it is on.
pub fn design_message(artifact: &Artifact, comment: &Comment) -> Option<String> {
    let place = comment.anchor.design()?;
    let handle = artifact.handle();
    Some(format!(
        "Comment {} on {handle}: {}\n\n{}",
        place.number,
        clean_body(&comment.body),
        place.part.line(&handle)
    ))
}

/// What a thread that builds a design begins with. `is_all`: `frames` are all it has.
pub fn build_task(artifact: &Artifact, version: u32, frames: &[Frame], is_all: bool) -> String {
    let title = quoted(&artifact.title, limits::TITLE_CHARACTERS);
    let names = frames.iter().map(|frame| {
        let (name, file) = (quoted(&frame.name, NAME), quoted(&frame.file, 200));
        format!("“{name}” (“{file}”)")
    });
    let names: Vec<_> = names.collect();
    let which = match frames.len() {
        _ if is_all => "all its frames, ",
        1 => "the frame ",
        _ => "the frames ",
    };
    format!(
        "Build the design {} · “{title}” (v{version}) for real in this project: {which}{}. Read each with read_artifact, and look at it \
         with picture. Follow it closely, with what the project already uses.",
        artifact.handle(),
        names.join(", ")
    )
}

/// The first paragraph of what an agent said, without Markdown's marks.
pub fn answer_in(said: &str) -> Option<String> {
    let said = said.trim().replace("\r\n", "\n");
    let first = said.split("\n\n").next().unwrap_or_default();
    let first = line(&first.replace("**", "").replace('`', ""), ANSWER);
    (!first.is_empty()).then_some(first)
}

/// A design's comments as its canvas takes them (`aereCanvas.comments`).
pub fn for_canvas(comments: &[Comment]) -> Value {
    let shown = comments.iter().filter_map(|comment| {
        let place = comment.anchor.design()?;
        let state = match (&comment.state, &place.answer) {
            (CommentState::Unsent, _) => "open",
            (_, None) => "sent",
            _ => "answered",
        };
        let mut told = json!({
            "id": comment.id.to_string(),
            "number": place.number.max(1),
            "state": state,
            "text": comment.body,
            "frame": place.part.frame,
            "at": place.at,
            "on": place.on,
        });
        if !place.part.selector.is_empty() {
            told["selector"] = place.part.selector.clone().into();
        }
        if let Some(answer) = &place.answer {
            told["answer"] = answer.clone().into();
            told["by"] = place.by.clone().into();
        }
        if let Some(problem) = &place.problem {
            told["problem"] = problem.clone().into();
        }
        Some(told)
    });
    Value::Array(shown.collect())
}

impl Artifacts {
    /// The next number of a comment on a design. The chat still has those of comments that are resolved, so none is given twice while the
    /// engine runs.
    pub(crate) fn number_on_design(&mut self, artifact: Uuid) -> Result<u32, Problem> {
        let there = self.comments(artifact)?;
        let there = there.iter().filter_map(|one| one.anchor.design());
        let highest = there.map(|place| place.number).max().unwrap_or_default();
        let given = self.hands.highest.entry(artifact).or_default();
        *given = highest.max(*given) + 1;
        Ok(*given)
    }

    /// What came of a comment on a design that was sent: what its agent said to it, or why it has to be sent again. Whether there was one
    /// that waited for that.
    pub fn answer_comment(
        &mut self,
        id: Uuid,
        came: Result<(&str, &str), Option<&str>>,
    ) -> Result<bool, Problem> {
        let sql = "SELECT anchor FROM comments WHERE id = ?1 AND state = 'sent'";
        let anchor: Option<String> = self
            .db
            .prepare_cached(sql)?
            .query_row([id.to_string()], |row| row.get(0))
            .optional()?;
        let Some(mut anchor) = anchor.map(|anchor| Anchor::from_json(&anchor)) else {
            return Ok(false);
        };
        let Some(place) = anchor.design_mut() else {
            return Ok(false);
        };
        let sql = match came {
            Ok((answer, by)) => {
                let Some(answer) = answer_in(answer) else {
                    return Ok(false);
                };
                (place.answer, place.by) = (Some(answer), line(by, NAME));
                place.problem = None;
                "UPDATE comments SET anchor = ?2, on_way = 0 WHERE id = ?1"
            }
            Err(_) if place.answer.is_some() => return Ok(false),
            Err(why) => {
                place.problem = Some(line(why.unwrap_or(NO_ANSWER), 300));
                "UPDATE comments SET anchor = ?2, state = 'unsent', sent_to = NULL, sent_chat = NULL, sent_number = NULL, sent_ms = NULL, on_way = 0
                 WHERE id = ?1"
            }
        };
        self.db
            .prepare_cached(sql)?
            .execute(params![id.to_string(), anchor.to_json()])?;
        Ok(true)
    }

    /// Whether one more fits on a design ([`limits::COMMENTS`]), counted with those that were sent: they stay until they are resolved.
    pub(crate) fn has_room_on_design(&self, artifact: Uuid) -> Result<(), Problem> {
        if self.comments(artifact)?.len() < limits::COMMENTS {
            return Ok(());
        }
        Problem::refused(format!(
            "A design holds {} comments at most. Resolve some first.",
            limits::COMMENTS
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts::{Maker, Place as Of};
    use crate::payload::{Kind, Payload};

    fn told() -> Value {
        json!({
            "name": "Button on Check”out", "frame": "f1", "frameName": "Checkout", "file": "checkout.html", "kind": "Button",
            "words": "Pay\nnow", "selector": "button.pay", "at": [0.25, 0.5], "on": [0.1, 7], "answer": "The page says so", "number": 9,
        })
    }

    #[test]
    fn a_part_says_itself_inside_quotation_marks() {
        let part = Part::from_canvas(&told()).unwrap();
        assert_eq!(
            part.line("a7"),
            "What I picked in a7: “button” with the words “Pay now”, “button.pay”, in “checkout.html” (the frame “Checkout”)"
        );
        let frame = json!({"name": "Checkout", "frame": "f1", "frameName": "Checkout", "file": "checkout.html"});
        assert_eq!(
            Part::from_canvas(&frame).unwrap().line("a7"),
            "What I picked in a7: the frame “Checkout”, “checkout.html”"
        );
        let note = json!({"name": "Note", "note": "n1", "words": "Later"});
        assert_eq!(
            Part::from_canvas(&note).unwrap().line("a7"),
            "What I picked in a7: the note “Later”"
        );
        assert_eq!(Part::from_canvas(&json!({"name": 3})), None);
    }

    fn design(all: &mut Artifacts) -> Artifact {
        let by = Maker {
            place: Of::Project(Uuid::from_u128(1)),
            chat: Uuid::from_u128(2),
            label: "t3".into(),
            agent: "claude".into(),
            earlier: Vec::new(),
            turn_ms: None,
        };
        let payload = Payload::from_content("<p>Pay</p>", Kind::Design).unwrap();
        all.create(Uuid::from_u128(3), "Shop", "", &payload, &by, 0)
            .unwrap()
    }

    /// Nobody waits any more for what an agent said to it.
    #[test]
    fn after_a_restart_a_comment_without_an_answer_can_go_again() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Artifacts::open(&dir.path().join("a.db")).unwrap();
        let mut all = open();
        let it = design(&mut all);
        let anchor = Anchor::on_design(&told()).unwrap();
        let ids = [10, 11, 12].map(Uuid::from_u128);
        for (at, id) in ids.into_iter().enumerate() {
            all.add_comment(id, it.id, 1, &anchor, &format!("{at}"), 5)
                .unwrap();
        }
        let [there, answered, other] = ids;
        let sent = all.mark_sent(&[there, answered], "t3", None, true, 6);
        assert_eq!(sent.unwrap(), [there, answered]);
        // What was sent or taken away meanwhile doesn't go a second time.
        all.remove_comments(&[other], 6).unwrap();
        let again = all.mark_sent(&[there, other], "t3", None, true, 6);
        assert_eq!(again.unwrap(), Vec::<Uuid>::new());
        all.got_there(&[there, answered]).unwrap();
        all.answer_comment(answered, Ok(("Red.", "claude")))
            .unwrap();
        drop(all);
        let comments = open().comments(it.id).unwrap();
        let shown: Vec<_> = comments
            .iter()
            .map(|one| {
                let place = one.anchor.design().unwrap();
                let is_sent = one.state != crate::CommentState::Unsent;
                (is_sent, place.answer.as_deref(), place.problem.is_some())
            })
            .collect();
        assert_eq!(shown, [(false, None, true), (true, Some("Red."), false)]);
    }

    #[test]
    fn a_comment_has_a_number_of_its_own_and_an_answer_until_it_is_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&dir.path().join("a.db")).unwrap();
        let it = design(&mut all);
        let anchor = Anchor::on_design(&told()).unwrap();
        let place = anchor.design().unwrap();
        assert_eq!((place.at, place.on), ([0.25, 0.5], [0.5, 0.5]));
        assert_eq!((place.number, &place.answer), (0, &None));

        let id = Uuid::from_u128(10);
        let first = all
            .add_comment(id, it.id, 1, &anchor, "Make it\nred", 5)
            .unwrap();
        assert_eq!(
            design_message(&it, &first)
                .unwrap()
                .split_once("\n\n")
                .unwrap()
                .0,
            "Comment 1 on a1: Make it red"
        );
        assert_eq!(
            for_canvas(&all.comments(it.id).unwrap())[0]["state"],
            "open"
        );

        all.mark_sent(&[id], "t3", None, true, 6).unwrap();
        assert_eq!(
            for_canvas(&all.comments(it.id).unwrap())[0]["state"],
            "sent"
        );
        // A new version doesn't take it away, nor does its chat's next turn.
        let update = crate::Update {
            chat: None,
            began_ms: 9,
            turn_began_ms: Some(9),
        };
        assert_eq!(all.agent_updated(it.id, &update).unwrap(), 0);

        // It didn't get there, and is sent again.
        assert!(all.answer_comment(id, Err(None)).unwrap());
        let shown = for_canvas(&all.comments(it.id).unwrap());
        assert_eq!(
            (&shown[0]["state"], &shown[0]["problem"]),
            (&json!("open"), &json!(NO_ANSWER))
        );
        assert!(!all.answer_comment(id, Ok(("Done", "Claude Code"))).unwrap());
        all.mark_sent(&[id], "t3", None, true, 12).unwrap();
        assert!(
            all.answer_comment(id, Ok(("**Done**: it is `red`.\n\nMore", "Claude Code")))
                .unwrap()
        );
        let shown = for_canvas(&all.comments(it.id).unwrap());
        assert_eq!(shown[0]["answer"], "Done: it is red.");
        assert_eq!(
            (&shown[0]["by"], shown[0].get("problem")),
            (&json!("Claude Code"), None)
        );
        // What was answered doesn't come back.
        assert!(
            !all.answer_comment(id, Err(Some("It didn’t get it.")))
                .unwrap()
        );

        // The chat still has number 1 when it is resolved.
        all.remove_comments(&[id], 20).unwrap();
        let next = all
            .add_comment(Uuid::from_u128(11), it.id, 1, &anchor, "Again", 21)
            .unwrap();
        assert_eq!(next.anchor.design().unwrap().number, 2);
    }

    #[test]
    fn a_design_holds_so_many_comments() {
        let dir = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&dir.path().join("a.db")).unwrap();
        let it = design(&mut all);
        let anchor = Anchor::on_design(&told()).unwrap();
        for number in 0..limits::COMMENTS {
            let id = Uuid::from_u128(100 + number as u128);
            all.add_comment(id, it.id, 1, &anchor, "x", 1).unwrap();
            all.mark_sent(&[id], "t3", None, false, 2).unwrap();
        }
        let more = all.add_comment(Uuid::from_u128(1), it.id, 1, &anchor, "x", 1);
        assert!(more.unwrap_err().words().contains("Resolve some first"));
    }

    #[test]
    fn words_of_a_document_are_told_as_words() {
        let words = "One ".repeat(200);
        let told = json!({ "name": "“One”", "kind": "words", "words": words, "file": "doc.md" });
        let line = Part::from_canvas(&told).unwrap().line("a2");
        assert!(
            line.starts_with("What I picked in a2: the words “One One"),
            "{line}"
        );
        assert!(
            line.ends_with(" One” in “doc.md”") && line.len() > 800,
            "{line}"
        );
    }
}
