//! Which sentence stands on the line at a moment, and when to look again: nothing has to tick in between. Times are milliseconds.

use crate::words::{Group, Words, several};

/// So long a sentence stays at least: quick steps don't flicker.
const HOLD: i64 = 800;
/// So long the last step's sentence stays after its end. A step that has no name yet isn't said for as long.
const REST: i64 = 1300;
/// From then on the seconds show.
const CLOCK_FROM: i64 = 3000;
/// So long the same playful words stay.
const PHRASE: i64 = 4000;

/// A step that runs now.
#[derive(Debug, Clone, PartialEq)]
pub struct Running {
    pub id: String,
    pub words: Words,
    pub began: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub verb: String,
    /// It goes where there is little room.
    pub link: &'static str,
    pub rest: String,
    /// So many other steps run beside it.
    pub more: usize,
    from: i64,
    /// Its step is over since.
    to: Option<i64>,
    /// How many of a kind it speaks of.
    count: usize,
    /// Playful words, in the pen's own hand: the agent thinks, or writes.
    pub is_by_hand: bool,
    /// It waits for the person: the pen rests, and no time is counted.
    pub is_still: bool,
}

impl Shown {
    fn of(words: Words, from: i64) -> Self {
        Self {
            verb: words.verb.into_owned(),
            link: words.link,
            rest: words.rest,
            more: 0,
            from,
            to: None,
            count: 1,
            is_by_hand: false,
            is_still: false,
        }
    }

    /// With the turn's own time.
    fn playful(words: &str, began: i64) -> Self {
        Self {
            verb: words.to_owned(),
            link: "",
            rest: String::new(),
            more: 0,
            from: began,
            to: None,
            count: 0,
            is_by_hand: true,
            is_still: false,
        }
    }

    /// How long it takes already. `None`: too short to say.
    pub fn clock(&self, now: i64) -> Option<i64> {
        let gone = self.to.unwrap_or(now).saturating_sub(self.from);
        (!self.is_still && gone >= CLOCK_FROM).then_some(gone)
    }

    /// "and 2 more steps", which stands after `rest` and is never cut.
    pub fn others(&self) -> Option<String> {
        match self.more {
            0 => None,
            1 => Some("and 1 more step".to_owned()),
            more => Some(format!("and {more} more steps")),
        }
    }

    fn says_the_same(&self, other: &Self) -> bool {
        self.verb == other.verb
            && self.link == other.link
            && self.rest == other.rest
            && self.more == other.more
    }
}

/// The line of one turn.
#[derive(Debug, Clone, Default)]
pub struct Line {
    shown: Option<Shown>,
    shown_at: i64,
    /// Since when the playful words on it stand there.
    phrase_at: Option<i64>,
    /// When it was looked at last.
    looked_at: i64,
    /// The step it is about: it stays named until it ends.
    step: String,
    /// The sentence of what ran last, and since when nothing runs.
    last: Option<Shown>,
    ended: Option<i64>,
    /// How many of one kind ran at once, at most, until only one did or another kind came.
    peak: usize,
    peak_group: Option<Group>,
    /// Since when only one of them runs.
    last_since: Option<i64>,
    /// When a step without a name was first seen.
    vague: Vec<(String, i64)>,
}

impl Line {
    pub fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    /// The agent waits for the person. That is said at once, and what comes after it too.
    pub fn waits(&mut self, now: i64, words: &str) {
        let still = Shown {
            is_by_hand: false,
            is_still: true,
            ..Shown::playful(words, now)
        };
        *self = Self {
            shown: Some(still),
            shown_at: now,
            looked_at: now,
            ..Self::default()
        };
    }

    /// What stands there now, with what runs (the oldest first). Answers when to look again if nothing happens before. `playful` is asked for
    /// words when there is no step to name, unless `instead`
    /// says what the agent does then.
    pub fn look(
        &mut self,
        now: i64,
        runs: &[Running],
        turn_began: i64,
        instead: impl FnOnce() -> Option<String>,
        playful: impl FnOnce() -> &'static str,
    ) -> i64 {
        // The clock was put back: nothing it remembers is of use.
        if now < self.looked_at {
            *self = Self::default();
        }
        self.looked_at = now;
        let mut again = now + 1000;
        let mut look_at = |at: i64| {
            if at > now {
                again = again.min(at);
            }
        };
        self.vague.retain(|(id, _)| {
            runs.iter()
                .any(|step| step.words.is_vague && step.id == *id)
        });
        for step in runs.iter().filter(|step| step.words.is_vague) {
            if !self.vague.iter().any(|(id, _)| *id == step.id) {
                self.vague.push((step.id.clone(), now));
            }
        }
        let is_named = |step: &&Running| {
            let since = self.vague.iter().find(|(id, _)| *id == step.id);
            since.is_none_or(|(_, since)| {
                look_at(since + REST);
                since + REST <= now
            })
        };
        let named: Vec<&Running> = runs.iter().filter(is_named).collect();
        let (mut is_asked, mut is_instead) = (false, false);
        let mut want = if let Some(first) = named.first() {
            let group = first.words.group;
            let is_one_kind = named.len() > 1 && named.iter().all(|s| s.words.group == group);
            let kind = is_one_kind.then_some(group);
            let before = if kind.is_some() && kind == self.peak_group {
                self.peak
            } else {
                0
            };
            (self.peak, self.peak_group) = (before.max(named.len()), kind);
            // Several often end within a blink of each other: the last one isn't named for that.
            let of_several = self
                .shown
                .clone()
                .filter(|s| named.len() == 1 && s.count > 1);
            self.last_since = (of_several.as_ref()).map(|_| self.last_since.unwrap_or(now));
            let until = self.last_since.map_or(now, |since| since + HOLD);
            look_at(until);
            let want = match of_several.filter(|_| until > now) {
                Some(several) => several,
                None => self.says(&named),
            };
            // (A helper works for minutes: when it is done, that is over. So is one that never had a name.)
            let stays = named
                .iter()
                .any(|s| s.words.group != Group::Helper && !s.words.is_vague);
            self.last = stays.then(|| want.clone());
            self.ended = None;
            want
        } else {
            let ended = *self.ended.get_or_insert(now);
            let last = self.last.clone().filter(|_| ended + REST > now);
            look_at(ended + REST);
            match last {
                Some(last) => Shown {
                    to: Some(ended),
                    ..last
                },
                None if let Some(words) = instead() => {
                    self.phrase_at = None;
                    is_instead = true;
                    Shown::playful(&words, turn_began)
                }
                None => {
                    let stay = (self.phrase_at).filter(|at| at + PHRASE > now);
                    let same = self.shown.as_ref().filter(|shown| shown.is_by_hand);
                    match (stay, same) {
                        (Some(_), Some(same)) => Shown::playful(&same.verb, turn_began),
                        _ => {
                            is_asked = true;
                            self.phrase_at = Some(now);
                            Shown::playful(playful(), turn_began)
                        }
                    }
                }
            }
        };
        match self.shown.take() {
            Some(shown) if shown.says_the_same(&want) => {}
            // (Playful words too: gone within a blink, they'd be a flicker.)
            // (But they give way at once to what says more.)
            Some(shown)
                if !shown.is_still
                    && now - self.shown_at < HOLD
                    && !(is_instead && shown.is_by_hand) =>
            {
                look_at(self.shown_at + HOLD);
                want = shown;
                if is_asked {
                    // Nobody saw the ones it asked for.
                    self.phrase_at = None;
                }
            }
            _ => self.shown_at = now,
        }
        match self.phrase_at {
            Some(at) if want.is_by_hand => look_at(at + PHRASE),
            // (The ones it asked for weren't seen.)
            _ => self.phrase_at = None,
        }
        if want.to.is_none() {
            // Its next whole second.
            let gone = now.saturating_sub(want.from).max(0);
            let next = (gone / 1000).saturating_mul(1000).saturating_add(1000);
            look_at(want.from.saturating_add(next.max(CLOCK_FROM)));
        }
        self.shown = Some(want);
        again
    }

    /// The one on show stays until it ends, then the one that has run longest is named.
    fn says(&mut self, named: &[&Running]) -> Shown {
        let oldest = named.iter().min_by_key(|step| step.began);
        let oldest = *oldest.expect("something runs");
        if let Some(kind) = self.peak_group {
            return Shown {
                count: self.peak,
                ..Shown::of(several(kind, self.peak), oldest.began)
            };
        }
        let one = named.iter().find(|step| step.id == self.step);
        let one = one.copied().unwrap_or(oldest);
        self.step.clone_from(&one.id);
        Shown {
            more: named.len() - 1,
            ..Shown::of(one.words.clone(), one.began)
        }
    }
}
