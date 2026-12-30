//! An engine as small as one can be: it writes the inbox down, does what it says, and rings its alarm.

use std::collections::BTreeMap;
use std::time::Duration;

use aere_inbox::{
    About, Chance, Chat, Do, Event, Inbox, Notice, Origin, Outlook, Press, Reply, Reported,
    Settled, Shown, TurnEnd, Typed, Wants,
};
use aere_wire::{ArtifactCard, CardKind, Choice, Id, Question};
use uuid::Uuid;

/// Never the same twice, and the same in every run.
pub fn chance(from: u64) -> Chance {
    let mut count = u128::from(from) << 64;
    Box::new(move || {
        count += 1;
        count.to_be_bytes()
    })
}

pub fn id(number: u32) -> Id {
    Uuid::from_u128(0xAE0E_0000 + u128::from(number)).into()
}

/// The id of the request that a test calls `name`.
pub fn named(name: &str) -> Id {
    let mut bytes = [0; 16];
    bytes[..name.len()].copy_from_slice(name.as_bytes());
    Uuid::from_bytes(bytes).into()
}

fn name_of(request: Id) -> String {
    let bytes = Uuid::from(request).into_bytes();
    let name = String::from_utf8(bytes.to_vec()).expect("a test's own name");
    name.trim_end_matches('\0').to_owned()
}

pub fn about(number: u32, title: &str) -> About {
    About {
        number,
        title: title.into(),
        agent: "codex".into(),
        agent_name: "Codex".into(),
        origin: Origin::Coordinator,
    }
}

/// What the engine says of a question for a person who is away.
pub fn notice() -> Notice {
    Notice {
        title: "Codex needs your approval".into(),
        line: "It wants to run a command.".into(),
    }
}

pub fn choices(labels: &[&str]) -> Vec<Choice> {
    let choice = |label: &&str| Choice {
        label: (*label).into(),
        detail: None,
    };
    labels.iter().map(choice).collect()
}

pub fn artifact(number: u32, state: &str, version: i64) -> ArtifactCard {
    ArtifactCard {
        state: state.into(),
        artifact: Some(id(1_000 + number)),
        handle: format!("a{number}"),
        title: "Plan".into(),
        kind: Some("doc".into()),
        version,
        by: "somebody".into(),
        note: String::new(),
        is_from_thread: false,
        is_storage_full: false,
    }
}

pub struct Desk {
    pub inbox: Inbox,
    pub now: Duration,
    /// The coordinator's chat: its cards, each once.
    pub shown: Vec<Shown>,
    /// What the coordinator's agent was told.
    pub told: Vec<String>,
    /// For each of those: what the coordinator answers is folded. Then: what it wrote after it.
    pub folds: Vec<bool>,
    pub wrote: Vec<Vec<String>>,
    /// The lines of Aere's own in that chat, each once.
    pub said: BTreeMap<Id, String>,
    pub answers: Vec<(Chat, String, Reply)>,
    pub resolved: Vec<Id>,
    /// Title and body, by key.
    pub notices: BTreeMap<String, (String, String)>,
    /// The key of each, as often as the person was called.
    pub called: Vec<String>,
    /// What is on the disk.
    pub saved: Vec<u8>,
    pub done: u64,
}

impl Desk {
    /// Nobody wrote to the coordinator yet.
    pub fn empty() -> Self {
        let mut desk = Self {
            inbox: Inbox::new("Website", 0, chance(1)),
            now: Duration::from_secs(1_000),
            shown: Vec::new(),
            told: Vec::new(),
            folds: Vec::new(),
            wrote: Vec::new(),
            said: BTreeMap::new(),
            answers: Vec::new(),
            resolved: Vec::new(),
            notices: BTreeMap::new(),
            called: Vec::new(),
            saved: Vec::new(),
            done: 0,
        };
        desk.work();
        desk
    }

    /// The person wrote to the coordinator, and its turn about that is over.
    pub fn new() -> Self {
        let mut desk = Self::empty();
        desk.person_wrote();
        desk
    }

    /// With the threads t1, t2, … at work on something the coordinator asked for.
    pub fn with_threads(count: u32) -> Self {
        let mut desk = Self::new();
        for number in 1..=count {
            desk.start(number);
            desk.turn(number);
        }
        desk
    }

    pub fn hear(&mut self, event: Event) {
        self.inbox.hear(self.now, event);
        self.work();
    }

    /// Writes down, then does.
    pub fn work(&mut self) {
        loop {
            if let Some(bytes) = self.inbox.to_save() {
                self.saved = bytes;
            }
            let Some(step) = self.inbox.next().cloned() else {
                return;
            };
            assert!(step.number > self.done, "{step:?} was done before");
            self.done = step.number;
            match step.what {
                Do::Show(card) => match self.shown.iter_mut().find(|one| one.id() == card.id()) {
                    Some(shown) => *shown = card,
                    None => self.shown.push(card),
                },
                Do::Tell { text, folds } => {
                    self.told.push(text);
                    self.folds.push(folds);
                    self.wrote.push(Vec::new());
                }
                Do::Unfold => {
                    let mut notes = self.folds.iter().zip(&self.wrote);
                    let words = notes.rposition(|(folds, wrote)| *folds && !wrote.is_empty());
                    self.folds[words.expect("something is folded")..].fill(false);
                }
                Do::Say { id, text } => {
                    self.said.insert(id, text);
                }
                Do::Answer {
                    chat,
                    request,
                    reply,
                } => self.answers.push((chat, name_of(request), reply)),
                Do::Resolve(thread) => self.resolved.push(thread),
                Do::Notify { key, title, body } => {
                    self.called.push(key.clone());
                    self.notices.insert(key, (title, body));
                }
                Do::Unnotify(key) => {
                    self.notices.remove(&key);
                }
            }
            self.inbox.done(self.now, step.number);
        }
    }

    /// Time goes by, and the alarm rings whenever the inbox asked for it.
    pub fn after(&mut self, seconds: u64) {
        let end = self.now + Duration::from_secs(seconds);
        while let Some(at) = self.inbox.wakes_at().filter(|at| *at <= end) {
            self.now = self.now.max(at);
            self.hear(Event::Time);
            let next = self.inbox.wakes_at();
            assert!(next.is_none_or(|next| next > self.now), "it rings for ever");
        }
        self.now = end;
        self.hear(Event::Time);
    }

    /// The engine was killed and starts again. The computer may have been off for long, and the clock begins anew.
    pub fn restart(&mut self) {
        self.restart_with(&[]);
    }

    /// `again`: threads that are given their last message again.
    pub fn restart_with(&mut self, again: &[Id]) {
        self.now = Duration::from_secs(1);
        let from = self.done + 1_000_000;
        self.inbox = Inbox::open(self.now, &self.saved, self.done, again, chance(from))
            .expect("the engine wrote it itself");
        self.work();
    }

    // MARK: Events

    /// To the coordinator, whose turn about it is over at once.
    pub fn person_wrote(&mut self) {
        self.hear(Event::PersonWrote(Chat::Coordinator));
        self.hear(Event::CoordinatorFree);
    }

    pub fn start(&mut self, number: u32) {
        self.hear(Event::ThreadStarted {
            thread: id(number),
            about: about(number, &format!("Task {number}")),
        });
    }

    pub fn turn(&mut self, number: u32) {
        self.hear(Event::TurnStarted {
            thread: id(number),
            for_person: false,
        });
    }

    /// A question that the agent asked with `ask_person`: it doesn't wait for the answer.
    pub fn ask_person(&mut self, chat: Chat, request: &str) {
        self.hear(Event::Asked {
            chat,
            request: named(request),
            wants: Wants::Question(Question::new("Which?", vec![])),
            notice: notice(),
            holds_turn: false,
        });
    }

    pub fn say(&mut self, number: u32, words: &str) {
        self.hear(Event::Said {
            thread: id(number),
            words: words.into(),
        });
    }

    pub fn end(&mut self, number: u32, how: TurnEnd) {
        self.hear(Event::TurnEnded {
            thread: id(number),
            how,
            is_quiet: false,
        });
    }

    pub fn background(&mut self, number: u32, tasks: u32, in_turn: bool) {
        self.hear(Event::Background {
            thread: id(number),
            tasks,
            in_turn,
        });
    }

    pub fn report(&mut self, number: u32, text: &str) -> Reported {
        self.report_done(number, text, false)
    }

    pub fn report_done(&mut self, number: u32, text: &str, is_done: bool) -> Reported {
        self.report_as(
            number,
            text,
            if is_done {
                Outlook::Done
            } else {
                Outlook::GoesOn
            },
        )
    }

    pub fn report_as(&mut self, number: u32, text: &str, outlook: Outlook) -> Reported {
        let reported = self.inbox.report(self.now, id(number), text, outlook, 0);
        self.work();
        reported
    }

    /// The coordinator writes `words` to the note it got (none: nothing), and its turn is over.
    pub fn answers(&mut self, words: &str) {
        self.writes(words);
        self.hear(Event::CoordinatorFree);
    }

    pub fn writes(&mut self, words: &str) {
        if !words.is_empty() {
            let notes = self.wrote.last_mut().expect("it was told something");
            notes.push(words.into());
            self.hear(Event::CoordinatorSaid(words.into()));
        }
    }

    pub fn ask(&mut self, chat: Chat, request: &str, question: Question) {
        self.hear(Event::Asked {
            chat,
            request: named(request),
            wants: Wants::Question(question),
            notice: notice(),
            holds_turn: true,
        });
    }

    pub fn ask_leave(&mut self, number: u32, request: &str, kind: &str) {
        self.ask_leave_in(Chat::Thread(id(number)), request, kind);
    }

    pub fn ask_leave_in(&mut self, chat: Chat, request: &str, kind: &str) {
        self.hear(Event::Asked {
            chat,
            request: named(request),
            wants: Wants::Permission {
                tool: "Run rm -r build".into(),
                kind: kind.into(),
                offers_always: true,
                no_always: None,
            },
            notice: notice(),
            holds_turn: true,
        });
    }

    /// The first `questions` of thread `number` go with its turn.
    pub fn turn_takes(&mut self, number: u32, questions: u32) {
        for nth in 0..questions {
            let chat = Chat::Thread(id(number));
            self.settled(chat, &format!("q{nth}"), Settled::TurnEnded);
        }
    }

    pub fn settled(&mut self, chat: Chat, request: &str, how: Settled) {
        self.hear(Event::Settled {
            chat,
            request: named(request),
            how,
        });
    }

    pub fn typed(&mut self, at: Chat, under: Option<(Chat, &str)>, words: &str) -> Typed {
        let typed = self.inbox.typed(
            self.now,
            at,
            under.map(|(chat, name)| (chat, named(name))),
            words,
        );
        self.work();
        typed
    }

    /// On the card in the coordinator's chat.
    pub fn press(&mut self, chat: Chat, request: &str, press: Press<'_>) -> bool {
        self.press_in(Chat::Coordinator, chat, request, press)
    }

    pub fn press_in(&mut self, at: Chat, chat: Chat, request: &str, press: Press<'_>) -> bool {
        let of = (chat, named(request));
        let is_sent = self.inbox.pressed(self.now, at, of, press);
        self.work();
        is_sent
    }

    // MARK: What came of it

    pub fn cards(&self) -> Vec<&CardKind> {
        self.shown
            .iter()
            .filter_map(|shown| match shown {
                Shown::Card(card) => Some(&card.kind),
                Shown::Away { .. } => None,
            })
            .collect()
    }

    /// "Finished: its last words" for each card about an end.
    pub fn ends(&self) -> Vec<String> {
        let mut ends = Vec::new();
        for card in self.cards() {
            if let CardKind::Ended { how, text, .. } = card {
                ends.push(format!("{how}: {text}"));
            }
        }
        ends
    }

    /// What the card of a thread's question says about its answer.
    pub fn answer_on_card(&self, of: &str) -> Option<String> {
        let of = named(of).to_string();
        self.cards().into_iter().find_map(|card| match card {
            CardKind::Question {
                request, answer, ..
            }
            | CardKind::Permission {
                request, answer, ..
            } if *request == of => answer.clone(),
            _ => None,
        })
    }

    pub fn last_told(&self) -> &str {
        self.told.last().map_or("", String::as_str)
    }
}

/// The lines about threads in a message to the coordinator.
pub fn lines(told: &str) -> Vec<&str> {
    told.lines().filter(|line| line.starts_with("- ")).collect()
}
