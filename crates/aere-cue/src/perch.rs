//! Cue in a chat: he looks over the edge of the message box, or of the card that stands on it, and shows what the agent does.
//!
//! Time is handed in (seconds of any clock that only goes forward). [`Perch::next`] says when he wants to be asked again, so nothing runs while
//! nothing happens.

use crate::body::{Body, Eyes, Face, Feel, Mark, Point, Spring, at};
use crate::play::{Act, Play, Seat, State, Touch};
use std::f32::consts::TAU;

/// What the agent does while it works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Doing {
    Think,
    Read,
    Write,
    #[default]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Job {
    #[default]
    Rest,
    /// `many`: several tools run at once.
    Work {
        doing: Doing,
        many: bool,
    },
    Ask,
    /// Its agent can't go on.
    Stuck,
    /// Its plan is used up.
    Spent,
    /// It is on a computer that isn't there.
    Away,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Well,
    /// By the person.
    Stopped,
    Badly,
}

/// What goes on in the chat he is in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct News {
    pub chat: String,
    /// Nothing was said in it yet.
    pub is_new: bool,
    pub job: Job,
    /// How the last turn ended, which one it was, and how long it took (seconds).
    pub ended: Option<(String, Ended, f32)>,
    /// What he asks stands under him, not in the chat above him.
    pub below: bool,
    /// The last question the person answered, and whether it was a yes.
    pub answer: Option<(String, bool)>,
    /// How much is typed in its box.
    pub typed: usize,
}

/// What of him is on the screen, for the picture.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Seen {
    /// His eyes go so far from where they look.
    pub eyes: Point,
    /// Open is 1.
    pub lids: f32,
    /// How much of what he writes is written.
    pub written: f32,
    /// He leans so much more (degrees).
    pub lean: f32,
    /// How high each dot in his cloud hops (0 to 1).
    pub dots: [f32; 3],
}

impl Seen {
    pub(crate) const STILL: Seen = Seen {
        eyes: at(0., 0.),
        lids: 1.,
        written: 1.,
        lean: 0.,
        dots: [0.; 3],
    };
}

/// One of the smaller ones beside him.
#[derive(Debug)]
pub struct Mate {
    pub(crate) body: Body,
    pub(crate) up: Spring,
    /// From him, in the icon's units.
    pub(crate) x: f32,
}

pub(crate) const MATE_SIZE: f32 = 0.8;
/// He sits on the left: they are to his right.
const MATES: [(f32, f32); 2] = [(84., 3.), (158., -4.)];

const HAPPY: f64 = 2.4;
const JOY: f64 = 3.7;
/// After a job this long he jumps for joy.
const BIG_JOB: f32 = 120.;
const FIDGETS: f64 = 4.2;
const SLEEPS: f64 = 9.5;
const KNOCKS: [f64; 2] = [5., 7.];
/// So long after the pointer moved, somebody may still be about to answer.
const THINKS: f64 = 4.;
/// He writes his card full in this time, waits a little and turns it over.
const WRITES: f32 = 4.;
const PAGE: f64 = 5.2;
/// What he does at work he does at least this long: tools come and go many times a second.
const DOES: f64 = 1.2;
const BLINKS: f32 = 4.2;

#[derive(Debug)]
pub struct Perch {
    pub play: Play,
    news: News,
    /// What he shows of it.
    job: Job,
    job_since: f64,
    asleep: bool,
    fidgeted: bool,
    fidget: u8,
    last_stir: f64,
    happy_until: Option<f64>,
    knocks: Option<(f64, usize)>,
    page: f64,
    /// Words of the chat are behind him.
    aside: bool,
    said_hello: bool,
    /// He was told of another chat, and hasn't come up in it yet.
    arrives: bool,
    last_down: f64,
    typed_most: usize,
    pointer: Option<Point>,
    caret: Option<Point>,
    pub(crate) mates: [Mate; 2],
}

impl Perch {
    /// `said_hello`: he looks round and waves only in the first new chat after a start.
    pub fn new(said_hello: bool) -> Self {
        Perch {
            play: Play::default(),
            news: News::default(),
            job: Job::Rest,
            job_since: 0.,
            asleep: false,
            fidgeted: false,
            fidget: 0,
            last_stir: 0.,
            happy_until: None,
            knocks: None,
            page: 0.,
            aside: false,
            said_hello,
            arrives: false,
            last_down: 0.,
            typed_most: 0,
            pointer: None,
            caret: None,
            mates: MATES.map(|(x, tilt)| {
                let mut body = Body::default();
                body.set(crate::body::Part::Tilt, tilt);
                Mate {
                    body,
                    up: Spring::new(-30., Feel::Hop),
                    x,
                }
            }),
        }
    }

    pub fn said_hello(&self) -> bool {
        self.said_hello
    }

    pub fn job(&self) -> Job {
        self.job
    }

    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    /// True when a rapid work-to-work status change is waiting on the `DOES` debounce.
    pub fn has_pending_job(&self) -> bool {
        self.job != self.news.job
    }

    /// Snaps to the current static status pose (including any debounced work
    /// status) without advancing acts or clocks.
    pub fn snap_static(&mut self, now: f64) {
        if self.job != self.news.job {
            self.apply_job(self.news.job, now);
        }
        self.pose();
        self.play.snap_static();
        for mate in &mut self.mates {
            mate.up.set(mate.up.target);
        }
    }

    // What the app says.

    /// Where he stands. `aside`: words of the chat are where he would be, and he stays down.
    pub fn sit_at(&mut self, seat: Option<Seat>, aside: bool, now: f64) {
        let came = self.play.seat().is_none() && seat.is_some();
        self.play.sit_at(seat);
        if came || self.aside != aside {
            self.aside = aside;
            if came {
                self.play.hide();
                self.last_stir = now;
            }
            self.pose();
        }
        let arrives = seat.is_some() && std::mem::take(&mut self.arrives);
        if (came || arrives) && self.news.is_new && !aside {
            // (Once: after that he just comes up.)
            if !std::mem::replace(&mut self.said_hello, true) {
                self.play.perform(Act::Hello);
            }
        }
    }

    pub fn tell(&mut self, news: &News, now: f64) {
        if self.news == *news {
            return;
        }
        let old = std::mem::replace(&mut self.news, news.clone());
        if old.chat != news.chat {
            // Another chat: he comes up in it.
            self.play.recall();
            self.play.hide();
            (self.happy_until, self.typed_most) = (None, news.typed);
            (self.job, self.knocks, self.arrives) = (Job::Rest, None, true);
            self.become_(news.job, now);
            self.stir(now);
            self.pose();
            return;
        }
        // (There may be another question at once: then he waits for that one.)
        let answer = news.answer.clone().filter(|_| old.answer != news.answer);
        if old.typed != news.typed {
            self.typed_most = self.typed_most.max(news.typed);
            self.stir(now);
            if news.typed == 0 {
                // (Deleted, not sent.)
                let most = std::mem::take(&mut self.typed_most);
                let same = old.job == news.job && old.is_new == news.is_new;
                if most > 12 && same && news.job == Job::Rest {
                    self.act(Act::Wonders);
                }
            }
        }
        if let (Some((id, how, took)), true) = (&news.ended, news.ended != old.ended)
            && old.ended.as_ref().is_none_or(|(old, ..)| old != id)
        {
            self.end(*how, *took, news.job, now);
        } else if news.job != old.job || self.job != news.job {
            let was = self.job;
            self.become_(news.job, now);
            match (was, self.job) {
                (Job::Spent, Job::Rest) => self.act(Act::Filled),
                (Job::Away, Job::Rest | Job::Work { .. }) => self.act(Act::Back),
                (Job::Stuck, Job::Stuck) => {}
                (_, Job::Stuck) => self.act(Act::Fails),
                _ => {}
            }
        }
        if let Some((_, yes)) = answer {
            self.act(if yes { Act::Agrees } else { Act::Refuses });
        }
    }

    fn end(&mut self, how: Ended, took: f32, job: Job, now: f64) {
        self.become_(job, now);
        match how {
            Ended::Well if job == Job::Rest => {
                let big = took >= BIG_JOB;
                self.happy_until = Some(now + if big { JOY } else { HAPPY });
                self.pose();
                self.act(Act::Finishes { big });
            }
            Ended::Well => {}
            Ended::Stopped => self.act(Act::Stops),
            Ended::Badly if job == Job::Stuck => self.act(Act::Fails),
            Ended::Badly => {}
        }
    }

    /// He shows this from now on; what an agent does, only once he did the last thing for a moment.
    fn become_(&mut self, job: Job, now: f64) {
        if self.job == job {
            return;
        }
        let works = |job| matches!(job, Job::Work { .. });
        if works(job) && works(self.job) && now - self.job_since < DOES {
            return;
        }
        self.apply_job(job, now);
    }

    fn apply_job(&mut self, job: Job, now: f64) {
        (self.job, self.job_since, self.page) = (job, now, now + PAGE);
        self.knocks = (job == Job::Ask).then_some((now + KNOCKS[0], 0));
        if job != Job::Rest {
            self.happy_until = None;
        }
        self.stir(now);
        self.pose();
    }

    /// He does it where he can be seen.
    fn act(&mut self, act: Act) {
        if !self.aside {
            self.play.perform(act);
        }
    }

    /// A message went off.
    pub fn sent(&mut self, now: f64) {
        self.typed_most = 0;
        self.stir(now);
        self.act(Act::Sees);
    }

    /// Files were dropped on the chat.
    pub fn swallowed(&mut self, now: f64) {
        self.stir(now);
        self.act(Act::Swallows);
    }

    /// Something is going on by him: he is awake, for a while.
    fn stir(&mut self, now: f64) {
        (self.last_stir, self.fidgeted) = (now, false);
        if std::mem::take(&mut self.asleep) {
            self.pose();
        }
    }

    // The pointer.

    /// Where the caret is, in a box with words in it.
    pub fn caret(&mut self, caret: Option<Point>) {
        if self.caret != caret {
            self.caret = caret;
            self.pose();
        }
    }

    /// None: it is gone.
    pub fn pointer(&mut self, point: Option<Point>, now: f64) {
        self.pointer = point;
        if self.aside || self.play.seat().is_none() {
            return;
        }
        if point.is_some_and(|p| self.is_near(p)) {
            self.stir(now);
        }
        self.play.pointer(point, now);
        self.pose();
    }

    /// Whether a move of the pointer to here can change him.
    pub fn is_near(&self, point: Point) -> bool {
        let Some(seat) = self.play.seat() else {
            return false;
        };
        let far = (point.x - self.play.foot().x).hypot(point.y - seat.edge);
        // (To an answer, wherever it stands.)
        let asked = self.job == Job::Ask;
        far < if self.news.is_new { 420. } else { 190. } || asked
    }

    /// Whether a press here is his.
    pub fn takes(&self, point: Point) -> bool {
        !self.aside && self.play.is_on(point)
    }

    pub fn down(&mut self, point: Point, now: f64) {
        self.pointer = Some(point);
        // (His own clock stands while he does.)
        if now - std::mem::replace(&mut self.last_down, now) > 1.5 {
            self.play.forget_taps();
        }
        self.play.down(point);
        self.stir(now);
    }

    pub fn moved(&mut self, point: Point) {
        self.pointer = Some(point);
        self.play.moved(point);
    }

    pub fn up(&mut self, now: f64) {
        self.play.up();
        self.stir(now);
    }

    // The clock.

    /// Goes on to `now`, `seconds` after the last picture.
    pub fn step(&mut self, seconds: f32, now: f64) {
        if self.play.seat().is_none() {
            return;
        }
        self.happy_until = self.happy_until.filter(|until| {
            let still = now < *until;
            if !still {
                (self.last_stir, self.fidgeted) = (now, false);
            }
            still
        });
        if self.job != self.news.job {
            self.become_(self.news.job, now);
        }
        if let Some((due, count)) = self.knocks
            && now >= due
        {
            // (Not while someone is about to answer.)
            let still = self.last_stir + THINKS;
            if now < still {
                self.knocks = Some((still, count));
            } else {
                self.knocks = KNOCKS.get(count + 1).map(|wait| (now + wait, count + 1));
                self.act(Act::Knocks);
            }
        }
        if self.writes() && now >= self.page {
            self.page = now + PAGE;
            self.act(Act::TurnsPage);
        }
        self.rest(now);
        self.pose();
        self.play.step(seconds);
        for mate in &mut self.mates {
            mate.up.step(seconds);
        }
        if self.play.take_touched() {
            self.stir(now);
        }
    }

    /// Nothing to do: one small thing by himself, then he sleeps, and nothing moves any more.
    fn rest(&mut self, now: f64) {
        if self.job != Job::Rest || self.happy_until.is_some() || self.asleep || self.aside {
            return;
        }
        let quiet = now - self.last_stir;
        if quiet >= SLEEPS {
            self.asleep = true;
            if !self.news.is_new {
                self.pose();
                self.act(Act::Dozes);
            }
        } else if quiet >= FIDGETS && !self.fidgeted {
            self.fidgeted = true;
            if self.play.is_still() {
                self.fidget = self.fidget.wrapping_add(1);
                self.act(Act::Fidgets(self.fidget));
            }
        }
    }

    /// When he does something next by himself. None: only when something happens.
    pub fn next(&self) -> Option<f64> {
        if self.play.seat().is_none() || self.aside {
            return None;
        }
        let mut due = [None; 4];
        due[0] = self.happy_until;
        due[1] = self.knocks.map(|(due, _)| due);
        if self.job == Job::Rest && !self.asleep && self.happy_until.is_none() {
            due[2] = Some(self.last_stir + if self.fidgeted { SLEEPS } else { FIDGETS });
        }
        if self.job != self.news.job {
            due[3] = Some(self.job_since + DOES);
        }
        due.into_iter().flatten().min_by(f64::total_cmp)
    }

    /// Something of him moves until it is at rest.
    pub fn moves(&self) -> bool {
        self.play.seat().is_some()
            && (!self.play.is_still() || self.mates.iter().any(|mate| !mate.up.is_still()))
    }

    /// Something goes on for as long as the agent works: a slow clock will do.
    pub fn loops(&self) -> bool {
        matches!(self.job, Job::Work { .. })
            && self.play.seat().is_some()
            && !self.aside
            && !self.play.body.snaps
    }

    fn writes(&self) -> bool {
        self.loops()
            && matches!(
                self.job,
                Job::Work {
                    doing: Doing::Write,
                    ..
                }
            )
    }

    // What he shows.

    fn face(&self) -> Face {
        let face = Face::default();
        if self.happy_until.is_some() {
            return Face {
                eyes: Eyes::Happy,
                tilt: -4.,
                stamped: true,
                ..face
            };
        }
        match self.job {
            // (In a new chat only the pointer or a word would wake him: there he stays up.)
            Job::Rest if self.asleep && !self.news.is_new => Face {
                eyes: Eyes::Shut,
                tilt: -11.,
                bend: 0.14,
                ..face
            },
            Job::Rest => face,
            Job::Work { doing, .. } => match doing {
                Doing::Think => Face {
                    tilt: -5.,
                    thinks: true,
                    ..face
                },
                Doing::Write => Face {
                    tilt: -2.,
                    words: true,
                    ..face
                },
                Doing::Read | Doing::Other => Face { tilt: -1., ..face },
            },
            Job::Ask => Face {
                tilt: 3.,
                mark: Some(Mark::Bang),
                ..face
            },
            Job::Stuck => Face {
                eyes: Eyes::Sad,
                tilt: -3.,
                bend: 0.38,
                mark: Some(Mark::Question),
                ..face
            },
            Job::Spent => Face {
                eyes: Eyes::Tired,
                tilt: -9.,
                bend: 0.12,
                dry: true,
                ..face
            },
            Job::Away => Face {
                eyes: Eyes::Shut,
                tilt: -9.,
                pale: true,
                ..face
            },
        }
    }

    /// How much of him shows over the edge, in the icon's units.
    fn height(&self) -> f32 {
        if self.happy_until.is_some() {
            return 83.;
        }
        match self.job {
            Job::Rest if self.news.is_new => 65.,
            Job::Rest if self.asleep => 55.,
            Job::Rest => 60.,
            // (What he writes is low on his card.)
            Job::Work {
                doing: Doing::Write,
                ..
            } => 90.,
            Job::Work {
                doing: Doing::Think,
                ..
            } => 63.,
            Job::Work { .. } => 68.,
            Job::Ask if self.news.below => 87.,
            // (It ends right above him.)
            Job::Ask => 76.,
            Job::Stuck => 73.,
            Job::Spent | Job::Away => 55.,
        }
    }

    fn pose(&mut self) {
        let Some(seat) = self.play.seat().copied() else {
            return;
        };
        self.play.touch = match self.job {
            Job::Rest if self.asleep => Touch::Sleeps,
            Job::Rest => Touch::Rests,
            Job::Work { .. } => Touch::Works,
            Job::Ask => Touch::Asks,
            Job::Stuck | Job::Spent => Touch::Stuck,
            Job::Away => Touch::Away,
        };
        let height = self.height() * seat.scale;
        self.play.rise((!self.aside).then_some(height));
        self.play.show(self.face());
        let (look, lean) = self.watch();
        self.play.look(look, lean);

        let snaps = self.play.body.snaps;
        let many = matches!(self.job, Job::Work { doing, many: true } if doing != Doing::Think);
        let scale = seat.scale;
        let room = self.play.rests_at() + (MATES[1].0 + 45.) * scale < seat.right;
        let shows = many && room && !self.aside && self.play.state() == State::Sits;
        for mate in &mut self.mates {
            let to = if shows { 68. * scale * MATE_SIZE } else { -30. };
            mate.up.feel = if shows { Feel::Hop } else { Feel::Quiet };
            if snaps {
                mate.up.set(to);
            } else {
                mate.up.target = to;
            }
        }
    }

    /// Where he looks, and how far he leans over to it.
    fn watch(&self) -> (Point, f32) {
        let still = (at(0., 0.), 0.);
        match self.job {
            Job::Work { doing, .. } => (
                match doing {
                    Doing::Think => at(-0.4, -0.85),
                    Doing::Read => at(0., -0.5),
                    Doing::Write => at(0., 0.95),
                    // The working line is over there.
                    Doing::Other => at(-0.85, -0.25),
                },
                0.,
            ),
            // At the answer under the pointer, else at the question. He leans to one answer as much as to another: which it is, is the
            // person's to say.
            Job::Ask => match self.pointer {
                Some(point) => (
                    self.play.toward(point),
                    ((point.x - self.play.foot().x) / 30.).clamp(-7., 7.),
                ),
                None if self.news.below => (at(-0.35, 0.9), 0.),
                None => (at(-0.35, -0.6), 0.),
            },
            Job::Rest if self.happy_until.is_some() => still,
            Job::Rest if !self.asleep || self.news.is_new => {
                let near = self.pointer.filter(|p| self.is_near(*p));
                match self.caret.or(near) {
                    Some(point) => (self.play.toward(point), 0.),
                    None => still,
                }
            }
            _ => still,
        }
    }

    /// What goes on by itself while the agent works. `which`: himself (0) or one of those beside him.
    pub fn seen(&self, now: f64, which: usize) -> Seen {
        let still = Seen::STILL;
        let Job::Work { doing, .. } = self.job else {
            return still;
        };
        if !self.loops() || self.play.state() != State::Sits || self.play.act().is_some() {
            return still;
        }
        let time = (now - self.job_since) as f32 + which as f32 * 0.43;
        let blink = (time + 1.) % BLINKS;
        let lids = if blink < 0.12 { 0. } else { 1. };
        let seen = Seen { lids, ..still };
        let doing = match which {
            0 => doing,
            1 => Doing::Read,
            _ => Doing::Other,
        };
        match doing {
            // Three lines, five words each.
            Doing::Read => {
                let word = (time / 0.27) as u32 % 15;
                let (row, word) = ((word / 5) as f32, (word % 5) as f32);
                Seen {
                    eyes: at(-0.95 + 0.475 * word, -0.35 + 0.35 * row),
                    ..seen
                }
            }
            Doing::Think => {
                let eyes = match (time / 1.5) as u32 % 4 {
                    1 => at(-0.45, 0.05),
                    2 => at(0.9, 0.05),
                    _ => at(-0.4, -0.1),
                };
                Seen {
                    eyes,
                    dots: [0., 0.9, 1.8].map(|late| (time * TAU / 1.2 - late).sin().max(0.)),
                    ..seen
                }
            }
            Doing::Write => {
                let page = (PAGE as f32 - (self.page - now) as f32).max(0.);
                let written = (page / WRITES).min(1.);
                let word = ((page / WRITES * 12.) as u32 % 6) as f32;
                Seen {
                    eyes: at(if written < 1. { -0.8 + 0.32 * word } else { 0. }, 0.),
                    written,
                    lean: if written < 1. {
                        1.6 * (time * 9.).sin()
                    } else {
                        0.
                    },
                    ..seen
                }
            }
            Doing::Other => seen,
        }
    }
}

#[cfg(test)]
#[path = "perch_tests.rs"]
mod tests;
