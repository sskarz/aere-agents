use super::*;

const SEAT: Seat = Seat {
    x: 420.,
    edge: 300.,
    left: 0.,
    right: 500.,
    scale: 0.66,
    top: 0.,
    field: (0., 500.),
};

struct Chat {
    perch: Perch,
    news: News,
    now: f64,
}

impl Chat {
    fn new(job: Job) -> Self {
        let mut chat = Chat {
            perch: Perch::new(true),
            news: News {
                chat: "a".into(),
                job,
                ..News::default()
            },
            now: 100.,
        };
        chat.tell(|_| {});
        chat.perch.sit_at(Some(SEAT), false, chat.now);
        chat
    }

    fn tell(&mut self, change: impl FnOnce(&mut News)) {
        change(&mut self.news);
        self.perch.tell(&self.news, self.now);
    }

    fn ends(&mut self, id: &str, how: Ended, took: f32, job: Job) {
        self.tell(|news| {
            news.ended = Some((id.into(), how, took));
            news.job = job;
        });
    }

    /// Runs as the view does: only while he moves or loops, else to when he wants to be asked. Every act that began, and how many pictures.
    fn run(&mut self, seconds: f64) -> (Vec<Act>, u32) {
        let (until, mut acts, mut pictures) = (self.now + seconds, Vec::new(), 0);
        let mut last = self.perch.play.act();
        while self.now < until {
            let step = if self.perch.moves() {
                1. / 60.
            } else if self.perch.loops() {
                0.05
            } else {
                match self.perch.next() {
                    Some(next) if next < until => (next - self.now).max(0.001),
                    _ => {
                        self.now = until;
                        break;
                    }
                }
            };
            self.now += step;
            self.perch.step(step.min(0.05) as f32, self.now);
            pictures += 1;
            let act = self.perch.play.act();
            if act != last {
                acts.extend(act);
                last = act;
            }
        }
        (acts, pictures)
    }
}

const WRITES: Job = Job::Work {
    doing: Doing::Write,
    many: false,
};
const READS: Job = Job::Work {
    doing: Doing::Read,
    many: false,
};

#[test]
fn with_nothing_to_do_he_fidgets_once_and_sleeps_and_then_nothing_runs() {
    let mut chat = Chat::new(Job::Rest);
    let (acts, _) = chat.run(20.);
    assert!(
        matches!(acts[..], [Act::Fidgets(_), Act::Dozes]),
        "{acts:?}"
    );
    assert!(chat.perch.is_asleep());
    assert_eq!(chat.perch.next(), None);
    assert_eq!(chat.run(3600.), (vec![], 0), "nothing at rest, for an hour");
}

#[test]
fn a_word_or_the_pointer_wakes_him() {
    let mut chat = Chat::new(Job::Rest);
    chat.run(20.);
    chat.tell(|news| news.typed = 1);
    assert!(!chat.perch.is_asleep());
    chat.run(20.);
    assert!(chat.perch.is_asleep());
    chat.perch.pointer(Some(at(30., 40.)), chat.now);
    assert!(chat.perch.is_asleep(), "too far away");
    chat.perch.pointer(Some(at(400., 200.)), chat.now);
    assert!(!chat.perch.is_asleep());
}

#[test]
fn a_good_end_makes_him_happy_for_a_moment() {
    for (took, big) in [(5., false), (300., true)] {
        let mut chat = Chat::new(READS);
        chat.run(3.);
        chat.ends("t1", Ended::Well, took, Job::Rest);
        assert_eq!(chat.perch.play.act(), Some(Act::Finishes { big }));
        assert!(chat.perch.play.face().stamped);
        chat.run(4.);
        assert!(!chat.perch.play.face().stamped);
        // Told the same again, he does nothing.
        chat.tell(|news| news.typed = 3);
        assert!(!matches!(chat.perch.play.act(), Some(Act::Finishes { .. })));
    }
}

#[test]
fn an_end_from_before_the_chat_was_opened_is_no_news() {
    let mut chat = Chat::new(Job::Rest);
    chat.news.chat = "b".into();
    chat.ends("old", Ended::Well, 5., Job::Rest);
    assert_eq!(chat.perch.play.act(), None);
    assert!(!chat.perch.play.face().stamped);
}

#[test]
fn stopped_and_stuck_and_used_up() {
    let mut chat = Chat::new(READS);
    chat.ends("t1", Ended::Stopped, 5., Job::Rest);
    assert_eq!(chat.perch.play.act(), Some(Act::Stops));
    chat.run(3.);
    chat.tell(|news| news.job = READS);
    chat.run(3.);
    chat.ends("t2", Ended::Badly, 5., Job::Stuck);
    assert_eq!(chat.perch.play.act(), Some(Act::Fails));
    assert_eq!(chat.perch.play.face().eyes, Eyes::Sad);
    chat.run(3.);
    chat.tell(|news| news.job = Job::Spent);
    assert!(chat.perch.play.face().dry);
    chat.tell(|news| news.job = Job::Rest);
    assert_eq!(chat.perch.play.act(), Some(Act::Filled));
}

#[test]
fn he_knocks_twice_when_an_answer_is_waited_for_and_then_waits_still() {
    let mut chat = Chat::new(Job::Ask);
    let (acts, _) = chat.run(30.);
    assert_eq!(acts, [Act::Knocks, Act::Knocks]);
    assert_eq!(chat.run(3600.), (vec![], 0));
    assert_eq!(chat.perch.play.face().mark, Some(Mark::Bang));
}

#[test]
fn he_knocks_when_the_pointer_was_left_lying_but_not_while_it_moves() {
    let mut chat = Chat::new(Job::Ask);
    let mut knocked = vec![];
    for x in 0..20 {
        chat.perch
            .pointer(Some(at(300. + x as f32, 100.)), chat.now);
        knocked.extend(chat.run(0.5).0);
    }
    assert_eq!(knocked, []);
    assert_eq!(chat.run(30.).0, [Act::Knocks, Act::Knocks]);
}

#[test]
fn he_does_not_knock_in_another_chat() {
    let mut chat = Chat::new(Job::Ask);
    chat.tell(|news| (news.chat, news.job) = ("b".into(), Job::Rest));
    let (acts, _) = chat.run(30.);
    assert!(!acts.contains(&Act::Knocks), "{acts:?}");
}

#[test]
fn he_says_hello_in_the_first_new_chat_also_after_another() {
    let mut chat = Chat::new(Job::Rest);
    chat.perch.said_hello = false;
    let mut greets = |name: &str, is_new| {
        chat.tell(|news| (news.chat, news.is_new) = (name.into(), is_new));
        let (seat, now) = (chat.perch.play.seat().copied(), chat.now);
        chat.perch.sit_at(seat, false, now);
        let act = chat.perch.play.act();
        chat.run(5.);
        act == Some(Act::Hello)
    };
    assert_eq!(
        [greets("b", false), greets("c", true), greets("d", true)],
        [false, true, false]
    );
}

#[test]
fn taps_far_apart_are_each_the_first() {
    let mut chat = Chat::new(Job::Rest);
    let mut tap = |wait: f64| {
        chat.run(wait);
        let foot = chat.perch.play.foot();
        let on = at(foot.x, chat.perch.play.seat().unwrap().edge - 15.);
        chat.perch.down(on, chat.now);
        chat.perch.up(chat.now);
        chat.perch.play.act()
    };
    assert_eq!(tap(1.), Some(Act::Tapped(1)));
    assert_eq!(tap(0.9), Some(Act::Tapped(2)));
    assert_eq!(tap(3.), Some(Act::Tapped(1)));
}

/// The question can be a card under him, or one in the chat above him.
#[test]
fn he_looks_where_the_question_is() {
    for below in [false, true] {
        let mut chat = Chat::new(Job::Rest);
        chat.tell(|news| (news.job, news.below) = (Job::Ask, below));
        chat.run(3.);
        let look = chat.perch.play.body.get(crate::body::Part::LookY);
        assert_eq!(look > 0., below, "{look}");
    }
}

/// Which answer it is, is the person's to say.
#[test]
fn he_leans_to_a_yes_as_much_as_to_a_no() {
    let lean = |x: f32, y: f32| {
        let mut chat = Chat::new(Job::Ask);
        chat.run(2.);
        chat.perch.pointer(Some(at(x, y)), chat.now);
        chat.run(2.);
        (
            chat.perch.play.body.get(crate::body::Part::Tilt) - 3.,
            chat.perch.play.act(),
        )
    };
    for y in [340., 40.] {
        let ((yes, a), (no, b)) = (lean(300., y), lean(540., y));
        assert!(yes < -3. && (yes + no).abs() < 0.05, "{yes} {no}");
        assert_eq!((a, b), (None, None));
    }
}

#[test]
fn an_answer_is_nodded_to_or_shaken_off_once() {
    for (yes, act) in [(true, Act::Agrees), (false, Act::Refuses)] {
        let mut chat = Chat::new(Job::Ask);
        chat.tell(|news| {
            news.job = READS;
            news.answer = Some(("q1".into(), yes));
        });
        assert_eq!(chat.perch.play.act(), Some(act));
        chat.run(3.);
        chat.tell(|news| news.typed = 1);
        assert_eq!(chat.perch.play.act(), None);
    }
    // One given before the chat was opened is no news.
    let mut chat = Chat::new(Job::Rest);
    chat.tell(|news| {
        news.chat = "b".into();
        news.answer = Some(("q1".into(), true));
    });
    assert_eq!(chat.perch.play.act(), None);
}

#[test]
fn he_keeps_at_what_he_does_for_a_moment() {
    let mut chat = Chat::new(READS);
    chat.now += 0.2;
    chat.tell(|news| news.job = WRITES);
    assert_eq!(
        chat.perch.job(),
        READS,
        "tools come and go many times a second"
    );
    chat.run(1.5);
    assert_eq!(chat.perch.job(), WRITES);
}

#[test]
fn he_writes_his_card_full_and_turns_it_over() {
    let mut chat = Chat::new(WRITES);
    let written = |chat: &Chat| chat.perch.seen(chat.now, 0).written;
    chat.run(1.);
    let first = written(&chat);
    chat.run(2.);
    assert!(first < written(&chat) && written(&chat) < 1.);
    let (acts, _) = chat.run(9.);
    assert_eq!(acts, [Act::TurnsPage, Act::TurnsPage]);
}

#[test]
fn turns_page_settles_briskly_at_ambient_cadence() {
    for step in [1. / 60., 1. / 12.] {
        let mut chat = Chat::new(WRITES);
        chat.run(2.);
        assert!(!chat.perch.moves(), "settled before page turn");

        // Advance right onto the PAGE trigger (5.2s after becoming WRITES).
        chat.now = 100. + PAGE;
        chat.perch.step(step as f32, chat.now);
        assert_eq!(chat.perch.play.act(), Some(Act::TurnsPage));
        assert!(chat.perch.moves());

        let started = chat.now;
        let mut elapsed = 0.;
        while chat.perch.moves() && elapsed < 2. {
            chat.now += step;
            elapsed = chat.now - started;
            chat.perch.step(step as f32, chat.now);
        }
        assert!(
            !chat.perch.moves(),
            "TurnsPage must settle cleanly (step={step})"
        );
        assert!(
            elapsed <= 0.72,
            "TurnsPage took {elapsed:.3}s at step={step:.4}s, expected <= 0.72s"
        );
    }
}

/// At most twenty pictures a second while an agent works, and none of them for less motion.
#[test]
fn work_runs_on_the_slow_clock() {
    let mut chat = Chat::new(READS);
    chat.run(3.);
    let (acts, pictures) = chat.run(60.);
    assert!(acts.is_empty());
    assert!(pictures <= 1201, "{pictures}");
    chat.perch.play.reduce(true);
    assert!(!chat.perch.loops());
}

#[test]
fn two_more_come_when_several_tools_run_and_there_is_room() {
    let many = Job::Work {
        doing: Doing::Other,
        many: true,
    };
    // (On the left, as he sits in a chat: they are to his right.)
    let left = Seat { x: 54., ..SEAT };
    let mut chat = Chat::new(many);
    chat.perch.sit_at(Some(left), false, chat.now);
    chat.run(2.);
    assert!(chat.perch.mates.iter().all(|mate| mate.up.value > 0.));
    chat.tell(|news| news.job = Job::Rest);
    chat.run(2.);
    assert!(chat.perch.mates.iter().all(|mate| mate.up.value < 0.));
    let mut chat = Chat::new(many);
    let narrow = Seat {
        right: 180.,
        ..left
    };
    chat.perch.sit_at(Some(narrow), false, chat.now);
    chat.run(2.);
    assert!(chat.perch.mates.iter().all(|mate| mate.up.value < 0.));
}

#[test]
fn where_words_are_he_stays_down_and_takes_no_press() {
    let mut chat = Chat::new(Job::Rest);
    chat.run(2.);
    let on = at(420., 285.);
    assert!(chat.perch.takes(on));
    chat.perch.sit_at(Some(SEAT), true, chat.now);
    assert!(!chat.perch.takes(on));
    chat.run(2.);
    assert!(chat.perch.play.is_gone());
    assert_eq!(chat.run(3600.), (vec![], 0));
    chat.perch.sit_at(Some(SEAT), false, chat.now);
    chat.run(1.);
    assert!(!chat.perch.play.is_gone());
}

#[test]
fn words_deleted_again_puzzle_him_and_words_sent_do_not() {
    let mut chat = Chat::new(Job::Rest);
    chat.tell(|news| news.typed = 20);
    chat.tell(|news| news.typed = 0);
    assert_eq!(chat.perch.play.act(), Some(Act::Wonders));
    chat.run(3.);
    chat.tell(|news| news.typed = 20);
    chat.perch.sent(chat.now);
    chat.tell(|news| news.typed = 0);
    assert_eq!(chat.perch.play.act(), Some(Act::Sees));
}

#[test]
fn he_says_hello_once() {
    let mut perch = Perch::new(false);
    let news = News {
        chat: "a".into(),
        is_new: true,
        ..News::default()
    };
    perch.tell(&news, 1.);
    perch.sit_at(Some(SEAT), false, 1.);
    assert_eq!(perch.play.act(), Some(Act::Hello));
    let mut other = Perch::new(perch.said_hello());
    other.tell(&news, 1.);
    other.sit_at(Some(SEAT), false, 1.);
    assert_eq!(other.play.act(), None);
}

#[test]
fn his_joy_stays_in_the_chat_it_was_for() {
    let mut chat = Chat::new(Job::Rest);
    chat.ends("turn", Ended::Well, 600., Job::Rest);
    assert_eq!(chat.perch.play.act(), Some(Act::Finishes { big: true }));
    assert!(chat.perch.play.face().stamped);
    chat.tell(|news| (news.chat, news.ended) = ("b".into(), None));
    assert_eq!(chat.perch.play.act(), None);
    assert!(!chat.perch.play.face().stamped);
}
