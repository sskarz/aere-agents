//! The encrypted line, and every way to break it.

use aere_secure::{Channel, Frame, FrameKind, Problem, SecureLine, Side};
use aere_wire::{MAX_LINE_BYTES, MAX_STRANGER_BYTES};

fn pair() -> (SecureLine, SecureLine) {
    let mut dials = SecureLine::new(Side::Dials);
    let mut listens = SecureLine::new(Side::Listens);
    let answer = listens.take(dials.opening()).unwrap().unwrap().to_vec();
    assert_eq!(dials.take(&answer), Ok(None));
    (dials, listens)
}

fn line(payload: impl Into<Vec<u8>>) -> Frame {
    on(Channel::Asks, payload)
}

fn on(channel: Channel, payload: impl Into<Vec<u8>>) -> Frame {
    Frame {
        channel,
        kind: FrameKind::Line,
        payload: payload.into(),
    }
}

fn seal(line: &mut SecureLine, frame: &Frame) -> Vec<u8> {
    line.seal(frame.channel, frame.kind, &frame.payload)
        .unwrap()
}

/// All that `bytes` bring, or what is wrong with them.
fn read(line: &mut SecureLine, bytes: &[u8]) -> Result<Vec<Frame>, Problem> {
    line.take(bytes)?;
    let mut frames = Vec::new();
    while let Some(frame) = line.next_frame()? {
        frames.push(frame);
    }
    Ok(frames)
}

#[test]
fn both_directions_and_every_channel() {
    let (mut a, mut b) = pair();
    assert!(a.is_open() && b.is_open());
    assert!(a.binding().is_some());
    assert_eq!(a.binding(), b.binding());
    let end = Frame {
        channel: Channel::Asks,
        kind: FrameKind::End,
        payload: Vec::new(),
    };
    let frames = [
        line("hello"),
        on(Channel::Back, "the other way"),
        end,
        line(""),
        on(Channel::Word, "who"),
    ];
    let bytes: Vec<u8> = frames.iter().flat_map(|one| seal(&mut a, one)).collect();
    assert_eq!(read(&mut b, &bytes), Ok(frames.to_vec()));
    let back = seal(&mut b, &line("back"));
    assert_eq!(read(&mut a, &back), Ok(vec![line("back")]));
    assert!(
        !bytes.windows(5).any(|part| part == b"hello"),
        "it can be read on the way"
    );
    assert_ne!(
        pair().0.binding(),
        a.binding(),
        "each line has keys of its own"
    );
}

#[test]
fn bytes_come_in_any_pieces() {
    let mut a = SecureLine::new(Side::Dials);
    let mut b = SecureLine::new(Side::Listens);
    let mut answer = Vec::new();
    for byte in a.opening().to_vec() {
        answer.extend(b.take(&[byte]).unwrap().unwrap_or_default());
    }
    for byte in answer {
        a.take(&[byte]).unwrap();
    }
    let bytes = [seal(&mut a, &line("one")), seal(&mut a, &line("two"))].concat();
    let mut got = Vec::new();
    for byte in bytes {
        got.extend(read(&mut b, &[byte]).unwrap());
    }
    assert_eq!(got, [line("one"), line("two")]);

    // The answer to the opening and the first frame in one piece.
    let mut c = SecureLine::new(Side::Dials);
    let mut d = SecureLine::new(Side::Listens);
    let mut first = d.take(c.opening()).unwrap().unwrap().to_vec();
    first.extend(seal(&mut d, &line("early")));
    assert_eq!(read(&mut c, &first), Ok(vec![line("early")]));
}

#[test]
fn nothing_is_said_to_whoever_isnt_aere() {
    let opening = SecureLine::new(Side::Dials).opening().to_vec();
    for other in [
        "GET / HTTP/1.1\r\n\r\n",
        "SSH-2.0-OpenSSH_9.9\r\n",
        "\u{16}\u{3}\u{1}",
        "AEREDIREKT",
        "a",
    ] {
        let mut line = SecureLine::new(Side::Listens);
        assert_eq!(line.take(other.as_bytes()), Err(Problem::NotAere));
        assert_eq!(line.take(&opening), Err(Problem::NotAere), "over is over");
        assert_eq!(line.next_frame(), Err(Problem::NotAere));
        assert!(!line.is_open());
    }
    let mut newer = opening.clone();
    newer[10] = 2;
    let mut line = SecureLine::new(Side::Listens);
    assert_eq!(line.take(&newer), Err(Problem::OtherVersion(2)));

    // Half of it: it waits, and seals nothing yet.
    let mut half = SecureLine::new(Side::Listens);
    assert_eq!(half.take(&opening[..42]), Ok(None));
    assert_eq!(half.next_frame(), Ok(None));
    assert!(!half.is_open() && half.binding().is_none());
    assert_eq!(half.seal(Channel::Asks, FrameKind::Line, b"early"), None);
}

/// With these the secret both sides agree on would be all zeros, whoever they are.
#[test]
fn a_key_that_is_no_key_is_refused() {
    // The points of small order (RFC 7748, section 6.1), as cr.yp.to/ecdh.html lists them.
    let order_8 = "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800";
    let mut one = [0; 32];
    one[0] = 1;
    let mut most = [0xff; 32];
    most[31] = 0x7f;
    let [mut minus_one, mut same_as_0, mut same_as_1] = [most; 3];
    minus_one[0] = 0xec;
    same_as_0[0] = 0xed;
    same_as_1[0] = 0xee;
    let order_8 =
        std::array::from_fn(|at| u8::from_str_radix(&order_8[2 * at..][..2], 16).unwrap());
    for key in [[0; 32], one, order_8, minus_one, same_as_0, same_as_1] {
        for side in [Side::Dials, Side::Listens] {
            let mut line = SecureLine::new(side);
            let mut opening = SecureLine::new(Side::Dials).opening().to_vec();
            opening[11..].copy_from_slice(&key);
            assert_eq!(line.take(&opening), Err(Problem::Broken), "{key:?}");
            assert!(!line.is_open() && line.binding().is_none());
        }
    }
}

#[test]
fn a_changed_byte_anywhere_ends_the_line() {
    let length = seal(&mut pair().0, &line("pay attention")).len();
    for index in 0..length {
        for bit in 0..8 {
            let (mut a, mut b) = pair();
            let mut bytes = seal(&mut a, &line("pay attention"));
            bytes[index] ^= 1 << bit;
            // A length that grew waits for more, and then doesn't open either.
            let got = read(&mut b, &bytes);
            if got == Ok(Vec::new()) {
                assert!(index < 4, "byte {index} was passed over");
                let more = vec![0; MAX_STRANGER_BYTES + 64];
                assert!(read(&mut b, &more).is_err(), "byte {index}");
            } else {
                assert!(got.is_err(), "byte {index}");
            }
            assert!(!b.is_open());
            assert!(read(&mut b, &seal(&mut a, &line("more"))).is_err());
            assert_eq!(b.seal(Channel::Asks, FrameKind::Line, b"no"), None);
        }
    }
}

#[test]
fn repeated_left_out_or_moved_frames_dont_open() {
    type Moved = fn(Vec<u8>, Vec<u8>) -> Vec<u8>;
    let moves: [(Moved, bool); 5] = [
        (|one, two| [one, two].concat(), true),
        (|_, two| two, false),
        (|one, _| [one.clone(), one].concat(), false),
        (|one, two| [two, one].concat(), false),
        (|one, two| [one, two.clone(), two].concat(), false),
    ];
    for (index, (moved, is_fine)) in moves.into_iter().enumerate() {
        let (mut a, mut b) = pair();
        let (one, two) = (seal(&mut a, &line("1")), seal(&mut a, &line("2")));
        let got = read(&mut b, &moved(one, two));
        if is_fine {
            assert_eq!(got, Ok(vec![line("1"), line("2")]));
        } else {
            assert_eq!(got, Err(Problem::Broken), "{index}");
        }
    }
    // Its own words sent back to it, and those of another line.
    let (mut a, _) = pair();
    let own = seal(&mut a, &line("1"));
    assert_eq!(read(&mut a, &own), Err(Problem::Broken));
    let (_, mut other) = pair();
    assert_eq!(read(&mut other, &own), Err(Problem::Broken));
}

#[test]
fn a_stranger_cant_make_it_keep_much() {
    // Two bytes for the channel and the kind.
    let most = MAX_STRANGER_BYTES - 2;
    let (mut a, mut b) = pair();
    let fits = seal(&mut a, &line(vec![0; most]));
    assert_eq!(read(&mut b, &fits).unwrap()[0].payload.len(), most);
    let long = seal(&mut a, &line(vec![0; most + 1]));
    // It doesn't wait for the rest of it.
    assert_eq!(read(&mut b, &long[..4]), Err(Problem::TooLong));

    let (mut a, mut b) = pair();
    b.trust();
    let whole = seal(&mut a, &line(vec![0; MAX_LINE_BYTES]));
    let got = read(&mut b, &whole).unwrap();
    assert_eq!(got[0].payload.len(), MAX_LINE_BYTES);
    let longer = vec![0; MAX_LINE_BYTES + 1];
    assert_eq!(a.seal(Channel::Asks, FrameKind::Line, &longer), None);
    assert_eq!(read(&mut b, &[0xff; 4]), Err(Problem::TooLong), "endless");
}

/// Too short to hold what every frame has.
#[test]
fn a_frame_with_nothing_in_it_is_refused() {
    for length in 0..18_u8 {
        let (_, mut b) = pair();
        let mut bytes = vec![0; 64];
        bytes[3] = length;
        assert_eq!(read(&mut b, &bytes), Err(Problem::Broken), "{length}");
    }
}

/// "Welcome" and a long list right after it come in one piece.
#[test]
fn a_frame_can_make_the_line_trusted_for_the_next() {
    let (mut a, mut b) = pair();
    let long = line(vec![0; MAX_STRANGER_BYTES * 2]);
    let bytes = [
        seal(&mut a, &line("welcome")),
        seal(&mut a, &long),
        seal(&mut a, &line("after")),
    ]
    .concat();
    b.take(&bytes).unwrap();
    assert_eq!(b.next_frame(), Ok(Some(line("welcome"))));
    b.trust();
    assert_eq!(b.next_frame(), Ok(Some(long)));
    assert_eq!(b.next_frame(), Ok(Some(line("after"))));
    assert_eq!(b.next_frame(), Ok(None));
}

/// A log or a test that fails must not tell what was said.
#[test]
fn a_frame_doesnt_print_what_it_carries() {
    let shown = format!("{:?}", line("between us"));
    assert_eq!(shown, "Asks Line, 10 bytes");
}

/// As every long one does.
#[test]
fn a_long_frame_comes_in_pieces() {
    let (mut a, mut b) = pair();
    b.trust();
    let long = line(vec![7; MAX_STRANGER_BYTES * 4]);
    let mut got = Vec::new();
    for piece in seal(&mut a, &long).chunks(MAX_STRANGER_BYTES) {
        got.extend(read(&mut b, piece).unwrap());
    }
    assert_eq!(got, [long]);
    let longest = u32::try_from(MAX_LINE_BYTES + 2 + 16).unwrap();
    assert_eq!(read(&mut b, &longest.to_be_bytes()), Ok(Vec::new()));
    let (_, mut b) = pair();
    b.trust();
    let longer = (longest + 1).to_be_bytes();
    assert_eq!(read(&mut b, &longer), Err(Problem::TooLong));
}

#[test]
fn an_older_version_is_another_one_too() {
    let mut opening = SecureLine::new(Side::Dials).opening().to_vec();
    opening[10] = 0;
    let mut line = SecureLine::new(Side::Listens);
    assert_eq!(line.take(&opening), Err(Problem::OtherVersion(0)));
}
