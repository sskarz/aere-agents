//! How a computer's screen travels: pictures cut anywhere arrive whole, nonsense ends nothing but the stream,
//! and on a slow line there are fewer and coarser pictures instead of late ones.
//! Mirrors `RemoteScreenUnitTests.swift` in aere-browser.

use aere_wire::{
    DisplayInfo, MAX_DISPLAYS, MAX_SIDE, Picture, PictureReader, ScreenAway, ScreenOpening,
    ScreenPace, ScreenSightState, ScreenSize, ScreenWord,
};
use serde_json::{Value, json};

fn picture(size: usize, is_whole: bool) -> Picture {
    let mut slice = vec![if is_whole { 0x65 } else { 0x41 }];
    slice.extend((0..size).map(|i| (i & 0xff) as u8));
    let units = if is_whole {
        vec![vec![0x67, 1, 2], vec![0x68, 3], slice]
    } else {
        vec![slice]
    };
    Picture {
        is_whole,
        size: ScreenSize::new(1_920, 1_200),
        units,
    }
}

#[test]
fn pictures_arrive_however_they_were_cut() {
    let sent = vec![
        picture(40, true),
        picture(1, false),
        picture(9_000, false),
        picture(3, false),
    ];
    let mut line = Vec::new();
    for pic in &sent {
        line.extend(pic.encode().expect("encodes"));
    }
    for step in [1, 3, 8, 9, 10, 4_096, line.len()] {
        let mut reader = PictureReader::new();
        let mut got = Vec::new();
        for chunk in line.chunks(step) {
            got.extend(reader.take(chunk));
        }
        assert_eq!(got, sent, "step {step}");
        assert!(!reader.is_broken());
    }
    let (sps, pps) = sent[0].parameters().expect("has parameter sets");
    assert_eq!(sps, &[0x67, 1, 2]);
    assert_eq!(pps, &[0x68, 3]);
    assert!(sent[1].parameters().is_none());
    assert_eq!(
        Picture::units_of(&sent[0].slices()),
        Some(vec![sent[0].units[2].clone()])
    );
}

#[test]
fn nonsense_is_no_picture() {
    let good = picture(4, false).encode().expect("encodes");
    let bad_tails: &[&[u8]] = &[
        &[255, 255, 255, 255, 1, 0, 9, 0, 9],        // longer than any
        &[0, 0, 0, 0, 1, 0, 9, 0, 9],                // empty payload
        &[0, 0, 0, 5, 1, 0, 0, 0, 9, 0, 0, 0, 1, 7], // zero width
        &[0, 0, 0, 5, 1, 0, 9, 0, 9, 0, 0, 0, 9, 7], // unit longer than picture
        &[0, 0, 0, 5, 1, 0, 9, 0, 9, 0, 0, 0, 0, 7], // empty unit
        &[0, 0, 0, 5, 1, 255, 255, 0, 9, 0, 0, 0, 1, 7], // wider than any screen
    ];
    for tail in bad_tails {
        let mut reader = PictureReader::new();
        let mut bytes = good.clone();
        bytes.extend_from_slice(tail);
        assert_eq!(reader.take(&bytes), vec![picture(4, false)]);
        assert!(reader.is_broken(), "{tail:?}");
        assert!(reader.take(&good).is_empty());
    }
    // More units than any encoder makes is rejected by both encode and reader.
    let too_many_units = Picture {
        is_whole: true,
        size: ScreenSize::new(9, 9),
        units: vec![vec![1]; 5_000],
    };
    assert!(too_many_units.encode().is_none());
    let mut raw = Vec::new();
    let payload_len = (5_000_usize * 5) as u32;
    raw.extend_from_slice(&payload_len.to_be_bytes());
    raw.push(1);
    raw.extend_from_slice(&9_u16.to_be_bytes());
    raw.extend_from_slice(&9_u16.to_be_bytes());
    for _ in 0..5_000 {
        raw.extend_from_slice(&1_u32.to_be_bytes());
        raw.push(1);
    }
    let mut reader = PictureReader::new();
    assert!(reader.take(&raw).is_empty());
    assert!(reader.is_broken());

    // Encode rejects zero and oversized dimensions instead of clamping.
    for bad_size in [
        ScreenSize::new(0, 100),
        ScreenSize::new(100, 0),
        ScreenSize::new(MAX_SIDE + 1, 100),
        ScreenSize::new(100, MAX_SIDE + 1),
    ] {
        let pic = Picture {
            is_whole: true,
            size: bad_size,
            units: vec![vec![7, 1]],
        };
        assert!(pic.encode().is_none(), "{bad_size:?}");
    }

    // Deserializing more than MAX_DISPLAYS fails cleanly.
    let too_many_displays: Vec<DisplayInfo> = (0..=MAX_DISPLAYS)
        .map(|i| DisplayInfo {
            id: i as i64,
            name: format!("Display {i}"),
            size: ScreenSize::new(1_280, 720),
        })
        .collect();
    let wire = aere_wire::line(&ScreenWord::Displays {
        displays: too_many_displays,
        shown: Some(0),
    });
    assert!(aere_wire::read::<ScreenWord>(&wire).is_none());

    // PictureReader rejects an oversized garbage chunk before buffering it.
    let mut reader = PictureReader::new();
    let huge = vec![0xAA; Picture::MAX_BYTES + Picture::HEAD_BYTES + 16];
    assert!(reader.take(&huge).is_empty());
    assert!(reader.is_broken());
}

#[test]
fn stream_bytes_waiting_excludes_queued_word_sizes() {
    let mut sender = aere_wire::Desk::default();
    let opening = ScreenOpening {
        room: ScreenSize::new(1_280, 720),
        display: None,
    };
    let stream = sender.open(aere_wire::BytesKind::Screen, &opening);
    // Fill the stream window so subsequent payloads and words queue in `end.queue`.
    let big = vec![0x42_u8; aere_wire::BytesKind::Screen.window()];
    sender.send(stream, &big);
    let queued_bytes = 1_500_usize;
    sender.send(stream, &vec![0x43_u8; queued_bytes]);
    sender.say(
        stream,
        &ScreenWord::Copied {
            part: "x".repeat(4_000),
            is_last: true,
        },
    );
    assert_eq!(sender.stream_bytes_waiting(stream), queued_bytes);
    assert!(sender.stream_waiting(stream) > queued_bytes);
}

#[test]
fn word_auto_acks_stay_wire_compatible_with_swift_peers() {
    let mut sender = aere_wire::Desk::default();
    let mut receiver = aere_wire::Desk::default();
    let opening = ScreenOpening {
        room: ScreenSize::new(1_280, 720),
        display: None,
    };
    let stream = sender.open(aere_wire::BytesKind::Screen, &opening);
    for (id, msg) in sender.said() {
        receiver.hear_opener(id, msg, |_| true);
    }
    let _ = receiver.heard();

    let word = ScreenWord::Copied {
        part: "x".repeat(4_000),
        is_last: true,
    };
    let word_len = aere_wire::line(&word).len();
    sender.say(stream, &word);
    assert_eq!(sender.stream_under_way(stream), word_len);

    // Existing iPhone/Mac Swift peers (`RemoteBytes.swift`) expect an immediate `Took(word_len)`
    // back for every received `Word` so their `under_way` window never stalls.
    for (id, msg) in sender.said() {
        receiver.hear(id, msg);
    }
    assert!(matches!(
        receiver.heard().as_slice(),
        [(s, aere_wire::Heard::Word(_))] if *s == stream
    ));
    let acks = receiver.said();
    assert_eq!(
        acks,
        vec![(
            stream,
            aere_wire::BytesMessage::Took {
                count: word_len as i64,
            }
        )]
    );
    for (id, msg) in acks {
        sender.hear(id, msg);
    }
    assert_eq!(sender.stream_under_way(stream), 0);
}

#[test]
fn it_fits_the_room() {
    assert_eq!(
        ScreenSize::new(2_880, 1_800).fitted(ScreenSize::new(1_170, 2_532)),
        ScreenSize::new(1_170, 732)
    );
    assert_eq!(
        ScreenSize::new(1_280, 800).fitted(ScreenSize::new(5_000, 5_000)),
        ScreenSize::new(1_280, 800),
        "never blown up"
    );
    assert_eq!(
        ScreenSize::new(-4, 0).fitted(ScreenSize::new(100, 100)),
        ScreenSize::new(2, 2)
    );
    assert_eq!(
        ScreenSize::new(i64::MAX, i64::MIN).bounded(),
        ScreenSize::new(5_120, 160)
    );
}

struct Line {
    bits: f64,
    way: f64,
    free_at: f64,
}

impl Line {
    fn arrives(&mut self, bytes: usize, now: f64) -> f64 {
        self.free_at = self.free_at.max(now) + bytes as f64 * 8.0 / self.bits;
        self.free_at + self.way
    }
}

fn watch(bits: f64, way: f64, seconds: f64, most: usize, shakes: f64) -> (f64, f64, f64) {
    let mut pace = ScreenPace::new(1_920 * 1_200);
    let mut line = Line {
        bits,
        way,
        free_at: 0.0,
    };
    let mut acks: Vec<(f64, usize)> = Vec::new();
    let mut dice: u64 = 7;
    let mut under_way = 0usize;
    let mut count = 0usize;
    let mut late = 0.0_f64;
    let mut now = 0.0_f64;
    while now < seconds {
        while let Some(&(at, bytes)) = acks.first() {
            if at > now {
                break;
            }
            acks.remove(0);
            under_way -= bytes;
            let _ = pace.took(under_way, at);
        }
        if pace.may_go() {
            let bytes = most.min(((pace.rate() / 8.0 / 60.0) as usize).max(400));
            let there = line.arrives(bytes, now);
            pace.send(bytes, now);
            under_way += bytes;
            dice = (dice.wrapping_mul(1_103_515_245).wrapping_add(12_345)) & 0x7FFF_FFFF;
            let jitter = shakes * (dice % 1_000) as f64 / 1_000.0;
            let ack_at = acks
                .last()
                .map_or(0.0, |(t, _)| *t)
                .max(there + way + jitter);
            acks.push((ack_at, bytes));
            if now > seconds / 2.0 {
                count += 1;
                late = late.max(there - now);
            }
        }
        now += 1.0 / 60.0;
    }
    (count as f64 / (seconds / 2.0), late, pace.rate())
}

#[test]
fn a_fast_line_is_used() {
    let near = watch(300_000_000.0, 0.002, 30.0, usize::MAX, 0.0);
    assert!(near.0 > 55.0, "per_second={}", near.0);
    assert!(near.1 < 0.02, "late={}", near.1);
    assert!(near.2 > 10_000_000.0, "rate={}", near.2);

    let far = watch(100_000_000.0, 0.045, 30.0, usize::MAX, 0.0);
    assert!(far.0 > 50.0, "per_second={}", far.0);
    assert!(far.1 < 0.08, "late={}", far.1);
}

#[test]
fn small_pictures_dont_make_it_coarse() {
    for (way, shakes) in [(0.0025, 0.008), (0.01, 0.02)] {
        for most in [600, 3_000] {
            let result = watch(50_000_000.0, way, 30.0, most, shakes);
            assert!(result.2 > 5_000_000.0, "{way} {most}: rate={}", result.2);
        }
    }
}

#[test]
fn a_slow_line_is_not_filled_up() {
    for (bits, way) in [(2_000_000.0, 0.03), (5_000_000.0, 0.02), (900_000.0, 0.06)] {
        let slow = watch(bits, way, 30.0, usize::MAX, 0.0);
        assert!(slow.1 < 0.35, "{bits}: late={}", slow.1);
        assert!(slow.0 > 8.0, "{bits}: per_second={}", slow.0);
        assert!(slow.2 < bits * 2.5, "{bits}: rate={}", slow.2);
    }
}

#[test]
fn the_line_comes_back_after_it_was_slow() {
    let mut pace = ScreenPace::new(1_920 * 1_200);
    let mut now = 0.0;
    let mut go = |pace: &mut ScreenPace, took: f64, times: usize| {
        for _ in 0..times {
            pace.send(1_000, now);
            now += took;
            let _ = pace.took(0, now);
        }
    };
    go(&mut pace, 0.02, 50);
    let good = pace.rate();
    go(&mut pace, 0.6, 10);
    assert!(pace.rate() < good / 2.0);
    go(&mut pace, 0.02, 600);
    assert!(pace.rate() >= good);
}

#[test]
fn screen_words_match_mac_wire_format() {
    fn both_ways<
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    >(
        value: T,
        expected: Value,
    ) {
        assert_eq!(serde_json::to_value(&value).unwrap(), expected);
        assert_eq!(serde_json::from_value::<T>(expected).unwrap(), value);
    }

    let size = ScreenSize::new(800, 600);
    both_ways(
        ScreenOpening {
            room: size,
            display: Some(7),
        },
        json!({"room": {"width": 800, "height": 600}, "display": 7}),
    );
    both_ways(
        ScreenWord::Room { size },
        json!({"room": {"_0": {"width": 800, "height": 600}}}),
    );
    both_ways(ScreenWord::Show { display: 7 }, json!({"show": {"_0": 7}}));
    both_ways(ScreenWord::Again {}, json!({"again": {}}));
    both_ways(
        ScreenWord::Away {
            why: Some(ScreenAway::Locked),
        },
        json!({"away": {"_0": "locked"}}),
    );
    both_ways(ScreenWord::Away { why: None }, json!({"away": {}}));
    both_ways(ScreenWord::Stopped {}, json!({"stopped": {}}));
    both_ways(
        ScreenWord::Copied {
            part: "hi".into(),
            is_last: true,
        },
        json!({"copied": {"_0": "hi", "isLast": true}}),
    );
    let one = DisplayInfo {
        id: 3,
        name: "Studio Display".into(),
        size: ScreenSize::new(2_560, 1_440),
    };
    both_ways(
        ScreenWord::Displays {
            displays: vec![one.clone()],
            shown: Some(3),
        },
        json!({"displays": {"_0": [{"id": 3, "name": "Studio Display", "size": {"width": 2560, "height": 1440}}], "shown": 3}}),
    );
    assert_eq!(DisplayInfo::bounded_list(vec![one.clone(), one]).len(), 1);
    assert_eq!(
        serde_json::from_str::<ScreenAway>(r#""unknownReason""#).unwrap(),
        ScreenAway::Broken
    );
    assert_eq!(
        ScreenSightState::Away(ScreenAway::Locked).says("Mac mini", false),
        ("Mac mini is locked.".to_owned(), None, false)
    );
    assert_eq!(
        ScreenSightState::Stopped.says("mini", true).0,
        "It was just stopped on mini. Wait a moment."
    );
}
