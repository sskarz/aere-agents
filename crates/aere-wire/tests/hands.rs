//! A device's pointer and keys on this computer's screen: nothing it says does harm, nothing stays held down,
//! and a slow line gets fewer moves instead of late ones.
//! Mirrors `RemoteHandsUnitTests.swift` in aere-browser.

use aere_wire::{
    ControlState, Desk, Hand, HandAct, HandsBudget, HandsHeld, HandsRule, HandsSender,
    ScreenButton, ScreenClip, ScreenModifiers, ScreenPoint, ScreenSize, ScreenWord, line, read,
};
use serde_json::json;

const SIZE: ScreenSize = ScreenSize::new(1_001, 501);

fn all(hands: impl IntoIterator<Item = Hand>, rule: &mut HandsRule) -> Vec<HandAct> {
    hands
        .into_iter()
        .flat_map(|hand| rule.heed(hand, SIZE))
        .collect()
}

#[test]
fn a_press_a_drag_and_a_key() {
    let mut rule = HandsRule::new();
    assert_eq!(
        all(
            [
                Hand::Move {
                    point: ScreenPoint::new(0.5, 0.5),
                },
                Hand::Button {
                    button: ScreenButton::Left,
                    is_down: true,
                    count: 2,
                    at: ScreenPoint::new(0.5, 0.5),
                },
                Hand::Move {
                    point: ScreenPoint::new(1.0, 1.0),
                },
                Hand::Button {
                    button: ScreenButton::Left,
                    is_down: false,
                    count: 2,
                    at: ScreenPoint::new(1.0, 1.0),
                },
                Hand::Move {
                    point: ScreenPoint::new(0.0, 0.0),
                },
            ],
            &mut rule
        ),
        vec![
            HandAct::Move {
                point: ScreenPoint::new(500.0, 250.0),
                held: None,
            },
            HandAct::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 2,
                at: ScreenPoint::new(500.0, 250.0),
            },
            HandAct::Move {
                point: ScreenPoint::new(1_000.0, 500.0),
                held: Some(ScreenButton::Left),
            },
            HandAct::Button {
                button: ScreenButton::Left,
                is_down: false,
                count: 2,
                at: ScreenPoint::new(1_000.0, 500.0),
            },
            HandAct::Move {
                point: ScreenPoint::new(0.0, 0.0),
                held: None,
            },
        ]
    );
    assert!(!rule.holds_something());
    assert_eq!(
        all(
            [
                Hand::Modifiers {
                    modifiers: ScreenModifiers::COMMAND,
                },
                Hand::Key {
                    code: 8,
                    is_down: true,
                },
                Hand::Key {
                    code: 8,
                    is_down: true,
                },
                Hand::Key {
                    code: 8,
                    is_down: false,
                },
                Hand::Modifiers {
                    modifiers: ScreenModifiers::NONE,
                },
                Hand::Letter { letter: "c".into() },
                Hand::Scroll { x: 0.0, y: -12.4 },
            ],
            &mut rule
        ),
        vec![
            HandAct::Modifiers(ScreenModifiers::COMMAND),
            HandAct::Key {
                code: 8,
                is_down: true,
            },
            HandAct::Key {
                code: 8,
                is_down: true,
            },
            HandAct::Key {
                code: 8,
                is_down: false,
            },
            HandAct::Modifiers(ScreenModifiers::NONE),
            HandAct::Letter("c".into()),
            HandAct::Scroll { x: 0, y: -12 },
        ]
    );
}

#[test]
fn it_knows_what_stays_down() {
    let mut rule = HandsRule::new();
    assert!(rule.held().is_empty());
    let _ = all(
        [
            Hand::Modifiers {
                modifiers: ScreenModifiers::COMMAND,
            },
            Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.0, 0.0),
            },
            Hand::Key {
                code: 8,
                is_down: true,
            },
        ],
        &mut rule,
    );
    let expected = HandsHeld {
        buttons: vec![ScreenButton::Left],
        modifiers: ScreenModifiers::COMMAND,
        keys: vec![8],
    };
    assert_eq!(rule.held(), expected);
    assert_eq!(
        serde_json::from_slice::<HandsHeld>(&serde_json::to_vec(&expected).unwrap()).unwrap(),
        expected
    );
    let _ = rule.let_go();
    assert!(rule.held().is_empty());

    // Holding a modifier virtual key directly via Hand::Key is also persisted for crash recovery.
    let _ = rule.heed(
        Hand::Key {
            code: 0x37,
            is_down: true,
        },
        ScreenSize::new(1_000, 500),
    );
    assert_eq!(rule.held().keys, vec![0x37]);
    assert!(!rule.held().is_empty());
    let released = rule.let_go();
    assert!(released.contains(&HandAct::Key {
        code: 0x37,
        is_down: false,
    }));
    assert!(rule.held().is_empty());
}

#[test]
fn nonsense_does_nothing() {
    let mut rule = HandsRule::new();
    let bad = vec![
        Hand::Move {
            point: ScreenPoint::new(f64::NAN, 0.0),
        },
        Hand::Move {
            point: ScreenPoint::new(0.0, f64::INFINITY),
        },
        Hand::Button {
            button: ScreenButton::Left,
            is_down: false,
            count: 1,
            at: ScreenPoint::new(0.0, 0.0),
        },
        Hand::Button {
            button: ScreenButton::Left,
            is_down: true,
            count: 1,
            at: ScreenPoint::new(f64::NAN, f64::NAN),
        },
        Hand::Scroll {
            x: f64::NAN,
            y: 1.0,
        },
        Hand::Scroll { x: 0.2, y: 0.0 },
        Hand::Key {
            code: -1,
            is_down: true,
        },
        Hand::Key {
            code: 128,
            is_down: true,
        },
        Hand::Key {
            code: i64::MAX,
            is_down: true,
        },
        Hand::Key {
            code: 5,
            is_down: false,
        },
        Hand::Modifiers {
            modifiers: ScreenModifiers::NONE,
        },
        Hand::Modifiers {
            modifiers: ScreenModifiers(1_u64 << 40),
        },
        Hand::Text {
            text: String::new(),
        },
        Hand::Text {
            text: "\u{1B}\u{7F}".into(),
        },
        Hand::Letter {
            letter: String::new(),
        },
        Hand::Letter {
            letter: "ab".into(),
        },
        Hand::Letter {
            letter: "\u{3}".into(),
        },
    ];
    for hand in bad {
        assert_eq!(rule.heed(hand.clone(), SIZE), vec![], "{hand:?}");
    }
    assert!(!rule.holds_something());
    assert_eq!(
        rule.heed(
            Hand::Move {
                point: ScreenPoint::new(-4.0, 9e300),
            },
            SIZE
        ),
        vec![HandAct::Move {
            point: ScreenPoint::new(0.0, 500.0),
            held: None,
        }]
    );
    assert_eq!(
        rule.heed(
            Hand::Move {
                point: ScreenPoint::new(0.5, 0.5),
            },
            ScreenSize::new(0, 0)
        ),
        vec![]
    );
    assert_eq!(
        rule.heed(
            Hand::Scroll {
                x: 1e300,
                y: -1e300,
            },
            SIZE
        ),
        vec![HandAct::Scroll {
            x: 4_000,
            y: -4_000,
        }]
    );
    assert_eq!(
        rule.heed(
            Hand::Button {
                button: ScreenButton::Right,
                is_down: true,
                count: i64::MIN,
                at: ScreenPoint::new(0.0, 0.0),
            },
            SIZE
        ),
        vec![HandAct::Button {
            button: ScreenButton::Right,
            is_down: true,
            count: 1,
            at: ScreenPoint::new(0.0, 0.0),
        }]
    );
    assert_eq!(
        rule.heed(
            Hand::Text {
                text: "Grüße 👋🏽\u{1B}[31m\r\na\tb".into(),
            },
            SIZE
        ),
        vec![HandAct::Text("Grüße 👋🏽[31m\na\tb".into())]
    );
    assert_eq!(
        rule.heed(
            Hand::Text {
                text: "a".repeat(9_000),
            },
            SIZE
        ),
        vec![HandAct::Text("a".repeat(Hand::MAX_TEXT))]
    );
}

#[test]
fn a_clipboard_goes_in_parts() {
    let text = "Grüße 👋🏽\n".repeat(3_000);
    let mut rule = HandsRule::new();
    let mut parts = ScreenClip::parts(&text).expect("splits");
    assert!(parts.len() > 5);
    assert!(parts.iter().all(|p| p.len() <= 4_000));
    let last = parts.pop().expect("last");
    assert!(
        all(
            parts.into_iter().map(|part| Hand::Paste {
                part,
                is_last: false,
                yields: false,
            }),
            &mut rule
        )
        .is_empty()
    );
    assert_eq!(
        rule.heed(
            Hand::Paste {
                part: last,
                is_last: true,
                yields: false,
            },
            SIZE
        ),
        vec![HandAct::Paste {
            text,
            yields: false,
        }]
    );
    assert_eq!(
        rule.heed(
            Hand::Paste {
                part: String::new(),
                is_last: true,
                yields: false,
            },
            SIZE
        ),
        vec![]
    );
    assert!(ScreenClip::parts("").is_none());
    assert!(ScreenClip::parts(&"a".repeat(ScreenClip::MOST + 1)).is_none());

    // More than ScreenClip::MOST drops the whole paste and resets for the next one.
    for _ in 0..60 {
        assert_eq!(
            rule.heed(
                Hand::Paste {
                    part: "a".repeat(4_000),
                    is_last: false,
                    yields: false,
                },
                SIZE
            ),
            vec![]
        );
    }
    assert_eq!(
        rule.heed(
            Hand::Paste {
                part: "b".into(),
                is_last: true,
                yields: false,
            },
            SIZE
        ),
        vec![]
    );
    assert_eq!(
        rule.heed(
            Hand::Paste {
                part: "c".into(),
                is_last: true,
                yields: false,
            },
            SIZE
        ),
        vec![HandAct::Paste {
            text: "c".into(),
            yields: false,
        }]
    );
    let _ = rule.heed(
        Hand::Paste {
            part: "half".into(),
            is_last: false,
            yields: false,
        },
        SIZE,
    );
    let _ = rule.let_go();
    assert_eq!(
        rule.heed(
            Hand::Paste {
                part: "d".into(),
                is_last: true,
                yields: false,
            },
            SIZE
        ),
        vec![HandAct::Paste {
            text: "d".into(),
            yields: false,
        }]
    );
}

#[test]
fn nobody_is_as_fast_as_a_program() {
    let mut budget = HandsBudget::new();
    let letter = Hand::Letter {
        letter: "ß".into()
    };
    let taken = (0..5_000).filter(|_| budget.takes(&letter, 10.0)).count();
    assert!(taken < 601, "taken={taken}");
    assert!(!budget.takes(&Hand::Letter { letter: "a".into() }, 10.0));
    assert!(budget.takes(&Hand::Letter { letter: "a".into() }, 10.5));

    let mut budget = HandsBudget::new();
    for step in 0..1_200 {
        assert!(budget.takes(
            &Hand::Move {
                point: ScreenPoint::new(0.0, 0.0),
            },
            20.0 + step as f64 / 120.0
        ));
    }
    for text in Hand::texts(&"a".repeat(9_000)) {
        assert!(budget.takes(&text, 31.0));
    }
    for part in ScreenClip::parts(&"a".repeat(ScreenClip::MOST)).unwrap() {
        assert!(budget.takes(
            &Hand::Paste {
                part,
                is_last: false,
                yields: false,
            },
            33.0
        ));
    }
}

#[test]
fn nothing_stays_held_down() {
    let mut rule = HandsRule::new();
    let _ = all(
        [
            Hand::Modifiers {
                modifiers: ScreenModifiers::COMMAND.union(ScreenModifiers::SHIFT),
            },
            Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.0, 1.0),
            },
            Hand::Key {
                code: 12,
                is_down: true,
            },
            Hand::Key {
                code: 12,
                is_down: true,
            },
        ],
        &mut rule,
    );
    assert!(rule.holds_something());
    assert_eq!(
        rule.let_go(),
        vec![
            HandAct::Button {
                button: ScreenButton::Left,
                is_down: false,
                count: 1,
                at: ScreenPoint::new(0.0, 500.0),
            },
            HandAct::Key {
                code: 12,
                is_down: false,
            },
            HandAct::Modifiers(ScreenModifiers::NONE),
        ]
    );
    assert!(!rule.holds_something());
    assert!(rule.let_go().is_empty());
    assert!(
        rule.heed(
            Hand::Key {
                code: 12,
                is_down: false,
            },
            SIZE
        )
        .is_empty()
    );
}

#[test]
fn a_slow_line_gets_fewer_moves() {
    let mut sender = HandsSender::new();
    let mut said = Vec::new();
    for step in 0..100 {
        said.extend(sender.push(Hand::Move {
            point: ScreenPoint::new(step as f64 / 100.0, 0.0),
        }));
    }
    assert_eq!(said.len(), 3);
    said.extend(sender.push(Hand::Button {
        button: ScreenButton::Left,
        is_down: true,
        count: 1,
        at: ScreenPoint::new(0.99, 0.0),
    }));
    for step in 0..50 {
        said.extend(sender.push(Hand::Move {
            point: ScreenPoint::new(0.5, step as f64 / 100.0),
        }));
    }
    said.extend(sender.push(Hand::Button {
        button: ScreenButton::Left,
        is_down: false,
        count: 1,
        at: ScreenPoint::new(0.5, 0.5),
    }));
    for _ in 0..10 {
        said.extend(sender.push(Hand::Scroll { x: 0.0, y: 3.0 }));
    }
    said.extend(sender.push(Hand::Text {
        text: "hello".into(),
    }));
    assert_eq!(said.len(), 3);
    said.extend(sender.took());
    assert_eq!(
        said.last().unwrap(),
        &vec![
            Hand::Move {
                point: ScreenPoint::new(0.99, 0.0),
            },
            Hand::Button {
                button: ScreenButton::Left,
                is_down: true,
                count: 1,
                at: ScreenPoint::new(0.99, 0.0),
            },
            Hand::Move {
                point: ScreenPoint::new(0.5, 0.49),
            },
            Hand::Button {
                button: ScreenButton::Left,
                is_down: false,
                count: 1,
                at: ScreenPoint::new(0.5, 0.5),
            },
            Hand::Scroll { x: 0.0, y: 30.0 },
            Hand::Text {
                text: "hello".into(),
            },
        ]
    );

    sender.start_over();
    let mut batches = Vec::new();
    for _ in 0..20 {
        batches.extend(sender.push(Hand::Text {
            text: "ä".repeat(2_000),
        }));
    }
    for _ in 0..20 {
        batches.extend(sender.took());
    }
    assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), 20);
    assert!(batches.iter().all(|batch| {
        let word = ScreenWord::Hands {
            hands: batch.clone(),
        };
        line(&word).len() < Desk::MAX_WORD
    }));
}

#[test]
fn it_travels_and_never_logs_typed_secrets() {
    let word = ScreenWord::Hands {
        hands: vec![
            Hand::Move {
                point: ScreenPoint::new(0.25, 1.0),
            },
            Hand::Button {
                button: ScreenButton::Middle,
                is_down: true,
                count: 3,
                at: ScreenPoint::new(0.0, 0.0),
            },
            Hand::Modifiers {
                modifiers: ScreenModifiers::COMMAND.union(ScreenModifiers::OPTION),
            },
            Hand::Key {
                code: 36,
                is_down: true,
            },
            Hand::Letter { letter: "c".into() },
            Hand::Text {
                text: "hunter2".into(),
            },
        ],
    };
    let encoded = line(&word);
    assert_eq!(read::<ScreenWord>(&encoded), Some(word.clone()));
    assert!(!format!("{word:?}").contains("hunter2"));
    assert_eq!(
        serde_json::from_value::<ControlState>(json!("later")).unwrap(),
        ControlState::Off
    );
}
