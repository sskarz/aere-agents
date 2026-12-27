//! What today's Swift code said, sealed and signed, with the keys and random bytes it had: `recorded/` (made up, by
//! `tools/record-lines`). Here because nothing outside this crate may hand in a key. All else is tested in `tests/`.

use std::path::Path;
use std::sync::Arc;

use aere_wire::{DeviceKind, Greeting, Id, Refusal};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use x25519_dalek::StaticSecret;

use crate::handshake::{HostHandshake, HostStep};
use crate::*;

fn recorded<T: DeserializeOwned>(name: &str, count: usize) -> Vec<T> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../recorded")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<T> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), count, "{name}");
    lines
}

fn bytes(base64: &str) -> Vec<u8> {
    STANDARD.decode(base64).unwrap()
}

fn secret(base64: &str) -> [u8; 32] {
    bytes(base64).try_into().unwrap()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedLine {
    dials_secret: String,
    listens_secret: String,
    dials_opening: String,
    listens_opening: String,
    binding: String,
    frames: Vec<RecordedFrame>,
}

#[derive(Deserialize)]
struct RecordedFrame {
    from: String,
    number: usize,
    channel: u8,
    kind: u8,
    payload: String,
    bytes: String,
}

/// Each side sealed 300 frames, the same six over and over; those around the counter's first byte are recorded.
#[test]
fn lines_are_sealed_and_opened_as_in_swift() {
    for line in recorded::<RecordedLine>("secure-lines.jsonl", 2) {
        let side = |side, own: &str| SecureLine::with_secret(side, StaticSecret::from(secret(own)));
        let mut dials = side(Side::Dials, &line.dials_secret);
        let mut listens = side(Side::Listens, &line.listens_secret);
        assert_eq!(dials.opening(), bytes(&line.dials_opening));
        let answer = listens.take(&bytes(&line.dials_opening)).unwrap().unwrap();
        assert_eq!(answer, bytes(&line.listens_opening));
        assert_eq!(dials.take(&bytes(&line.listens_opening)), Ok(None));
        assert_eq!(dials.binding(), Some(&*line.binding));
        assert_eq!(listens.binding(), Some(&*line.binding));

        let (mut from, mut to) = (dials, listens);
        for name in ["dials", "listens"] {
            let frames: Vec<_> = line.frames.iter().filter(|one| one.from == name).collect();
            assert_eq!(frames.len(), 11);
            for number in 0..300 {
                let said = frames[number % 6];
                assert_eq!(said.number, number % 6);
                let frame = Frame {
                    channel: [Channel::Asks, Channel::Back, Channel::Word]
                        [usize::from(said.channel)],
                    kind: [FrameKind::Line, FrameKind::End, FrameKind::Begin]
                        [usize::from(said.kind)],
                    payload: bytes(&said.payload),
                };
                let sealed = from
                    .seal(frame.channel, frame.kind, &frame.payload)
                    .unwrap();
                if let Some(there) = frames.iter().find(|one| one.number == number) {
                    assert_eq!(sealed, bytes(&there.bytes), "{name} {number}");
                }
                assert_eq!(to.take(&sealed), Ok(None));
                assert_eq!(to.next_frame(), Ok(Some(frame)), "{name} {number}");
            }
            std::mem::swap(&mut from, &mut to);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedHandshake {
    name: String,
    device_secret: String,
    host_secret: String,
    device_name: String,
    host_name: String,
    kind: Option<String>,
    binding: Option<String>,
    device_nonce: String,
    host_nonce: String,
    greetings: [Greeting; 3],
    code: String,
}

/// Ed25519 signs the same bytes the same way every time, so every signature is the very one.
#[test]
fn both_sides_of_the_greeting_say_what_swift_says() {
    for said in recorded::<RecordedHandshake>("handshakes.jsonl", 5) {
        let name = &said.name;
        let [hello, challenge, prove] = &said.greetings;
        let host_identity = Identity::from_secret(&secret(&said.host_secret));
        let device_identity = Identity::from_secret(&secret(&said.device_secret));
        let (host_id, device_id) = (
            host_identity.id().to_owned(),
            device_identity.id().to_owned(),
        );

        let binding = said.binding.clone();
        let mut host = HostHandshake::new(&said.host_name, binding, said.host_nonce.clone());
        let Ok(HostStep::Send(answer)) = host.receive(hello, &host_identity) else {
            panic!("{name}: the hello is refused")
        };
        assert_eq!(answer, *challenge, "{name}");
        let Ok(HostStep::Proved { device, code }) = host.receive(prove, &host_identity) else {
            panic!("{name}: the proof is refused")
        };
        assert_eq!(device.id, device_id, "{name}");
        assert_eq!(device.name, clean_name(&said.device_name), "{name}");
        assert_eq!(code, said.code, "{name}");
        let kind = DeviceKind::from_said(said.kind.as_deref());
        assert_eq!(device.kind, kind, "{name}");

        let mut device = DeviceHandshake::with_nonce(
            Arc::new(device_identity),
            &said.device_name,
            kind,
            Some(host_id),
            said.binding.clone(),
            said.device_nonce.clone(),
        );
        // This one speaks version 2. Where the host answers in version 1, the rest is the same.
        if said.kind.is_some() {
            assert_eq!(device.hello(), *hello, "{name}");
        }
        assert_eq!(
            device.receive(challenge),
            DeviceStep::Send(prove.clone()),
            "{name}"
        );
        let waiting = Greeting::Waiting {
            code: "000 000".into(),
        };
        assert_eq!(
            device.receive(&waiting),
            DeviceStep::ShowCode(said.code.clone()),
            "{name}: its own digits, not the ones it is told"
        );
    }
}

/// A word that was changed on the way, or a line that isn't the one that was signed for.
#[test]
fn a_changed_greeting_is_refused() {
    let said = &recorded::<RecordedHandshake>("handshakes.jsonl", 5)[1];
    let [hello, challenge, prove] = &said.greetings;
    let identity = Identity::from_secret(&secret(&said.host_secret));
    let host = |hello: &Greeting, binding: Option<String>| {
        let mut host = HostHandshake::new(&said.host_name, binding, said.host_nonce.clone());
        let Ok(HostStep::Send(_)) = host.receive(hello, &identity) else {
            return Err(Refusal::NotOpen);
        };
        host.receive(prove, &identity).map(|_| ())
    };
    assert_eq!(host(hello, said.binding.clone()), Ok(()));
    let other = STANDARD.encode([1; 32]);
    assert_eq!(host(hello, None), Err(Refusal::WrongProof));
    assert_eq!(host(hello, Some(other.clone())), Err(Refusal::WrongProof));
    let changes: [(&str, Value); 6] = [
        ("version", 1.into()),
        ("device", other.clone().into()),
        ("name", "Sam's MacBook".into()),
        ("sealed", other.clone().into()),
        ("kind", "phone".into()),
        ("kind", "tablet".into()),
    ];
    for (key, value) in changes {
        let mut hello = serde_json::to_value(hello).unwrap();
        hello["hello"][key] = value;
        let hello = serde_json::from_value(hello).unwrap();
        let answer = host(&hello, said.binding.clone());
        assert_eq!(answer, Err(Refusal::WrongProof), "{key}");
    }

    let device = |challenge: &Greeting, binding: Option<String>| {
        let mut device = DeviceHandshake::with_nonce(
            Arc::new(Identity::from_secret(&secret(&said.device_secret))),
            &said.device_name,
            DeviceKind::Mac,
            None,
            binding,
            said.device_nonce.clone(),
        );
        device.receive(challenge)
    };
    let wrong = DeviceStep::Refused(Refusal::WrongProof);
    assert_eq!(device(challenge, None), wrong);
    assert_eq!(device(challenge, Some(other.clone())), wrong);
    let changes: [(&str, Value); 5] = [
        ("version", 1.into()),
        ("host", other.clone().into()),
        ("name", "Mac Mini".into()),
        ("nonce", other.into()),
        ("signature", STANDARD.encode([1; 64]).into()),
    ];
    for (key, value) in changes {
        let mut challenge = serde_json::to_value(challenge).unwrap();
        challenge["challenge"][key] = value;
        let challenge = serde_json::from_value(challenge).unwrap();
        let answer = device(&challenge, said.binding.clone());
        assert_eq!(answer, wrong, "{key}");
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedProofs {
    secret: String,
    id: String,
    sign: String,
    device: String,
    mac_voucher: String,
    phone_voucher: String,
    binding: String,
    presence: String,
}

#[test]
fn what_a_machine_signs_is_the_same() {
    for said in recorded::<RecordedProofs>("proofs.jsonl", 1) {
        let identity = Identity::from_secret(&secret(&said.secret));
        assert_eq!(identity.id(), said.id);
        assert_eq!(sign_of(&said.id), said.sign);
        assert_eq!(identity.presence(&said.binding), said.presence);
        for (kind, voucher) in [
            (DeviceKind::Mac, &said.mac_voucher),
            (DeviceKind::Phone, &said.phone_voucher),
        ] {
            assert_eq!(identity.voucher(&said.device, kind), *voucher);
            assert!(identity.has_vouched(&said.device, kind, voucher));
        }
        assert!(!identity.has_vouched(&said.device, DeviceKind::Mac, &said.phone_voucher));
        assert!(!identity.has_vouched(&said.id, DeviceKind::Mac, &said.mac_voucher));
        assert!(is_presence(&said.presence, &said.id, &said.binding));
        assert!(!is_presence(&said.presence, &said.device, &said.binding));
        assert!(!is_presence(&said.presence, &said.id, &said.id));
        // "phone …" isn't a key, though what would be signed for it as a Mac is what is signed for a phone.
        let phone = format!("phone {}", said.device);
        assert!(!identity.has_vouched(&phone, DeviceKind::Mac, &said.phone_voucher));
    }
}

#[test]
fn names_are_cleaned_as_in_swift() {
    #[derive(Deserialize)]
    struct Name {
        said: String,
        cleaned: String,
    }
    for name in recorded::<Name>("names.jsonl", 17) {
        assert_eq!(clean_name(&name.said), name.cleaned, "{:?}", name.said);
    }
}

/// The JSON in a link. Two links are the same when these are: the order in it is each side's own.
fn json_in(link: &str) -> Value {
    let (_, text) = link.split_once(':').unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text).unwrap()).unwrap()
}

#[test]
fn links_are_read_and_written_as_in_swift() {
    #[derive(Deserialize)]
    struct Link {
        text: String,
        json: String,
    }
    for link in recorded::<Link>("links.jsonl", 2) {
        let written = match Invite::read(&link.text) {
            Some(invite) => invite.unwrap().text(),
            None => SetupLink::read(&link.text, 0.0)
                .unwrap_or_else(|problem| panic!("{problem}"))
                .text()
                .to_string(),
        };
        let json: Value = serde_json::from_str(&link.json).unwrap();
        assert_eq!(json_in(&written), json);
        // Swift sorts the keys, and so does this.
        assert_eq!(written, link.text);
    }
}

#[test]
fn what_people_paste_is_read_as_in_swift() {
    #[derive(Deserialize)]
    struct Pasted {
        name: String,
        pasted: String,
        now: Option<f64>,
        json: Option<String>,
        problem: Option<String>,
    }
    for one in recorded::<Pasted>("pasted.jsonl", 33) {
        let read = match one.now {
            Some(now) => {
                Some(SetupLink::read(&one.pasted, now).map(|link| link.text().to_string()))
            }
            None => Invite::read(&one.pasted).map(|read| read.map(|invite| invite.text())),
        };
        let problem = one.problem.map(|problem| match &*problem {
            "unreadable" => LinkProblem::Unreadable,
            "expired" => LinkProblem::Expired,
            "newer" => LinkProblem::Newer,
            other => panic!("{other}"),
        });
        let json = one.json.map(|json| serde_json::from_str::<Value>(&json));
        let expected = match (json, problem) {
            (Some(json), None) => Some(Ok(json.unwrap())),
            (None, Some(problem)) => Some(Err(problem)),
            _ => None,
        };
        let read = read.map(|read| read.map(|text| json_in(&text)));
        assert_eq!(read, expected, "{}", one.name);
    }
}

#[test]
fn what_ssh_gets_is_the_same() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Ssh {
        secret: String,
        public_line: String,
        /// So that nothing in `recorded/` looks like a real one to whoever searches for them.
        private_file_hash: String,
        setup_line: String,
        device_line: String,
        device: String,
        known_hosts: String,
        arguments: Vec<String>,
    }
    for said in recorded::<Ssh>("ssh.jsonl", 1) {
        let key = SshKey::from_secret(&secret(&said.secret));
        let line = key.public_line();
        assert_eq!(line, said.public_line);
        let hash = Sha256::digest(&*key.private_file());
        assert_eq!(STANDARD.encode(hash), said.private_file_hash);
        let helper = "/Applications/Aere Browser.app/Contents/Helpers/aere";
        let setup = authorized_keys::setup_line(&line, helper, 1_798_300_800);
        assert_eq!(setup, Some(said.setup_line));
        let device = authorized_keys::device_line(&line, helper, &said.device);
        assert_eq!(device, Some(said.device_line));
        let host_key = said.known_hosts.trim_end().split_once(' ').unwrap().1;
        let route = OwnKeyRoute {
            user: "sam".into(),
            host_key: host_key.into(),
        };
        assert_eq!(route.known_hosts(), Some(said.known_hosts.clone()));
        let arguments = route.arguments("box.local", "/a b/key", "/a b/hosts");
        assert_eq!(arguments, Some(said.arguments));
    }
}

/// The same key after it was in a file: nothing outside can read one, so this is here.
#[test]
fn a_key_comes_back_from_its_file() {
    let folder = tempfile::tempdir().unwrap();
    let store = KeyStore::open(folder.path().join("keys")).unwrap();
    let made = store.identity().unwrap();
    let again = KeyStore::open(folder.path().join("keys")).unwrap();
    assert!(again.identity().unwrap().secret() == made.secret());
    let key = SshKey::new();
    store.save_ssh_key(Id::NO_PROJECT, &key).unwrap();
    assert!(again.ssh_key(Id::NO_PROJECT).unwrap() == Some(key));
}
