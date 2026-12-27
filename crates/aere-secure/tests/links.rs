//! Links people paste, and what of them reaches ssh. More of them, as today's app reads them, are in `recorded/pasted.jsonl`.

use aere_secure::{
    Identity, Invite, LinkProblem, OwnKeyRoute, SetupLink, SshKey, SshPublicKey, authorized_keys,
    clean_route, sign_of,
};
use aere_wire::Route;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

const HELPER: &str = "/Applications/Aere Browser.app/Contents/Helpers/aere";

fn link() -> SetupLink {
    SetupLink {
        name: "Sam's Mac".into(),
        host: Identity::new().id().into(),
        user: "sam".into(),
        addresses: vec!["mini.local".into()],
        host_key: SshKey::new().public(),
        key: SshKey::new(),
        expires: 1_000.0,
    }
}

/// `link` with something else in it.
fn changed(link: &SetupLink, change: impl FnOnce(&mut Value)) -> String {
    let text = link.text();
    let (scheme, base64) = text.split_once(':').unwrap();
    let mut json = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(base64).unwrap()).unwrap();
    change(&mut json);
    format!("{scheme}:{}", URL_SAFE_NO_PAD.encode(json.to_string()))
}

#[test]
fn a_link_comes_back_as_it_was() {
    let link = link();
    assert!(SetupLink::read(&link.text(), 1_000.0).ok() == Some(link));
}

#[test]
fn a_link_works_for_its_ten_minutes_and_a_little() {
    let text = link().text();
    assert!(SetupLink::read(&text, 1_059.0).is_ok());
    let late = SetupLink::read(&text, 1_060.0);
    assert_eq!(late.err(), Some(LinkProblem::Expired));
}

/// Whoever made the link may be somebody else.
#[test]
fn nothing_in_a_link_reaches_ssh_as_an_option_or_a_second_line() {
    let link = link();
    let key = link.host_key.line();
    let bad = [
        ("a", json!([])),
        ("a", json!(["-oProxyCommand=touch"])),
        (
            "a",
            json!([
                "a b", "sam@mini", "mini:22", "a\nb", "a/b", "a'b", "a$b", ""
            ]),
        ),
        ("a", json!(["a".repeat(254)])),
        ("u", json!("-l")),
        ("u", json!("")),
        ("u", json!("sam@mini")),
        ("u", json!("sam\nx")),
        ("u", json!("s am")),
        ("k", json!(format!("{key}\n{key}"))),
        ("k", json!(format!("{key}\u{2028}{key}"))),
        ("k", json!(format!("@cert-authority * {key}"))),
        ("k", json!("ssh-ed25519 AAAA")),
        ("k", json!(key.replacen("ssh-ed25519", "ssh-rsa", 1))),
        ("h", json!("aG9zdA==")),
        ("s", json!("AAEC")),
        ("s", json!(null)),
        ("v", json!(0)),
        ("v", json!("1")),
    ];
    for (field, value) in bad {
        let text = changed(&link, |json| json[field] = value.clone());
        let read = SetupLink::read(&text, 0.0).err();
        assert_eq!(read, Some(LinkProblem::Unreadable), "{field}: {value}");
    }
    let newer = changed(&link, |json| json["v"] = json!(2));
    let read = SetupLink::read(&newer, 0.0).err();
    assert_eq!(read, Some(LinkProblem::Newer));
}

/// Spaces don't count, wherever a chat app or a mail put them.
#[test]
fn a_paste_may_have_many_spaces_and_not_endlessly_many() {
    let link = link().text().to_string();
    let (scheme, rest) = link.split_at(5);
    assert!(SetupLink::read(&format!("{scheme}\n{rest}"), 0.0).is_ok());
    assert!(SetupLink::read(&format!("{}{link}", " ".repeat(90_000)), 0.0).is_ok());
    let read = SetupLink::read(&format!("{}{link}", " ".repeat(100_000)), 0.0);
    assert_eq!(read.err(), Some(LinkProblem::Unreadable));
    let route = Route {
        addresses: vec!["mini".into()],
        port: 47_371,
    };
    let sign = sign_of(Identity::new().id());
    let invite = Invite::new("Mini".into(), "mac".into(), sign, route).text();
    let long = |length: usize| Invite::read(&format!("{invite} {}", "x".repeat(length)));
    assert!(long(8_000 - invite.len() - 1).is_some());
    assert_eq!(long(8_000 - invite.len()), None);
}

#[test]
fn an_invite_comes_back_as_it_was() {
    let route = Route {
        addresses: vec!["mini.local".into(), "fe80::1".into()],
        port: 47_371,
    };
    let sign = sign_of(Identity::new().id());
    let invite = Invite::new("Mini".into(), "macmini".into(), sign, route);
    assert_eq!(Invite::read(&invite.text()), Some(Ok(invite)));
}

#[test]
fn a_route_from_another_machine_is_read_with_care() {
    let route = |addresses: &[&str], port| Route {
        addresses: addresses.iter().map(|one| one.to_string()).collect(),
        port,
    };
    let odd = [
        "-x",
        "a b",
        "mini",
        "mini",
        "mini:22",
        "fe80::1%en0",
        "müller.local",
    ];
    let clean = route(&["mini", "fe80::1%en0", "müller.local"], 1_024);
    assert_eq!(clean_route(&route(&odd, 1_024)), Some(clean));
    assert_eq!(clean_route(&route(&["mini"], 1_023)), None);
    assert_eq!(clean_route(&route(&["-x"], 47_371)), None);
    let many: Vec<String> = (0..20).map(|n| format!("10.0.0.{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(
        clean_route(&route(&many, 47_371)),
        Some(route(&many[..8], 47_371))
    );
}

#[test]
fn authorized_keys_lines_come_and_go_and_the_rest_stays() {
    // Not all of it is text, and not every line ends alike.
    let mine =
        b"# mine \xff\r\nssh-rsa AAAAB3 me@mac\n\nrestrict ssh-ed25519 AAAAC3 aere-setup-notes\n\
        ssh-ed25519 AAAAC3 aere-setup";
    let key = SshKey::new().public();
    let setup = authorized_keys::setup_line(&key, HELPER, 1_800_000_000).unwrap();
    let start = "restrict,expiry-time=\"20270115080000Z\",command=";
    let line = key.line();
    assert_eq!(
        setup,
        format!("{start}\"'{HELPER}' attach\" {line} aere-setup")
    );
    let one = authorized_keys::device_line(&key, "/a/aere", "one").unwrap();
    let two = authorized_keys::device_line(&key, "/a/aere", "two").unwrap();
    assert!(!one.contains("expiry-time"));
    let mut file = mine.to_vec();
    for line in [&setup, &one, &two] {
        file = authorized_keys::with(&file, line);
    }
    let lines = |lines: &[&[u8]]| [&lines.join(&b'\n')[..], b"\n"].concat();
    let file = authorized_keys::without_setup(&file);
    assert_eq!(file, lines(&[mine, one.as_bytes(), two.as_bytes()]));
    let file = authorized_keys::without_device(&file, "one");
    assert_eq!(file, lines(&[mine, two.as_bytes()]));
    assert_eq!(authorized_keys::with(b"", "x"), b"x\n");
}

#[test]
fn nothing_gets_out_of_its_place_in_an_authorized_keys_line() {
    let key = SshKey::new().public();
    for path in [
        "/a\" ssh-rsa/aere",
        "/a'b/aere",
        "/a\nb",
        "/a\rb",
        "/a\0b",
        "/a\u{7f}b",
        "/a$b",
        "/a`b",
        "/a\\b",
        "/a!b",
        "aere",
        "",
    ] {
        assert_eq!(
            authorized_keys::device_line(&key, path, "one"),
            None,
            "{path}"
        );
        assert_eq!(authorized_keys::setup_line(&key, path, 0), None, "{path}");
    }
    for never in [i64::MAX, i64::MIN, -1, 253_402_300_800] {
        assert_eq!(authorized_keys::setup_line(&key, "/a/aere", never), None);
    }
}

#[test]
fn ssh_is_started_only_with_what_is_safe() {
    let route = |user: &str| OwnKeyRoute {
        user: user.into(),
        host_key: SshKey::new().public(),
    };
    let arguments = |user: &str, address: &str, key: &str, hosts: &str| {
        route(user).arguments(address, key, hosts)
    };
    assert!(arguments("sam", "mini.local", "/a b/key", "/a b/hosts").is_some());
    assert!(arguments("sam", "-x", "/a/key", "/a/hosts").is_none());
    assert!(arguments("-x", "mini", "/a/key", "/a/hosts").is_none());
    assert!(arguments("sam", "mini", "key", "/a/hosts").is_none());
    assert!(arguments("sam", "mini", "/%h/key", "/a/hosts").is_none());
    assert!(arguments("sam", "mini", "/a/key", "/a\"/hosts").is_none());
    // On Windows.
    let there = arguments("sam", "mini", r"C:\Users\sam x\key", "c:/hosts").unwrap();
    assert!(there.contains(&r#"IdentityFile="C:/Users/sam x/key""#.to_owned()));
    assert!(there.contains(&r#"UserKnownHostsFile="c:/hosts""#.to_owned()));
    for path in [
        "C:key",
        "CC:/key",
        "1:/key",
        r"\\server\key",
        "C:/a\"b",
        "C:/%h",
        r"/a\key",
    ] {
        assert!(
            arguments("sam", "mini", path, "/a/hosts").is_none(),
            "{path}"
        );
    }
}

#[test]
fn a_mark_is_sixteen_hexadecimal_digits() {
    use aere_secure::clean_sign;
    let sign = "0123456789abcdef";
    for good in [sign, "0123456789ABCDEF"] {
        assert_eq!(clean_sign(good).as_deref(), Some(sign));
    }
    for bad in [
        "",
        "0123456789abcde",
        "0123456789abcdef0",
        "0123456789abcdeg",
        "0123456789abcdé",
    ] {
        assert_eq!(clean_sign(bad), None, "{bad}");
    }
    let route = Route {
        addresses: vec!["192.0.2.7".into()],
        port: 47_370,
    };
    let invite = Invite::new("Mini".into(), "macMini".into(), sign.to_uppercase(), route);
    let read = Invite::read(&invite.text()).expect("an invite");
    assert!(read.is_ok_and(|invite| invite.sign == sign));
}

/// With the neutral point as key and as half of the signature the sum is right for every message.
#[test]
fn a_key_whose_signature_fits_everything_proves_nothing() {
    use base64::engine::general_purpose::STANDARD;
    let mut key = [0; 32];
    key[0] = 1;
    let mut signature = [0; 64];
    signature[0] = 1;
    let (id, proof) = (STANDARD.encode(key), STANDARD.encode(signature));
    assert!(!aere_secure::is_presence(&proof, &id, "any line"));
}

#[test]
fn a_setup_link_isnt_endless() {
    // What a newer Aere adds is skipped, up to a limit.
    let with = |length: usize| {
        let text = changed(&link(), |json| json["more"] = "x".repeat(length).into());
        (text.len(), SetupLink::read(&text, 0.0).err())
    };
    let (length, problem) = with(5_000);
    assert!((6_000..8_000).contains(&length), "{length}");
    assert_eq!(problem, None);
    let (length, problem) = with(6_500);
    assert!((8_100..10_000).contains(&length), "{length}");
    assert_eq!(problem, Some(LinkProblem::Unreadable));
    assert_eq!(aere_secure::LINK_LIFETIME.as_secs(), 600);
}

#[test]
fn what_an_invite_says_hides_nothing() {
    let route = Route {
        addresses: vec!["mini".into()],
        port: 47_371,
    };
    let sign = sign_of(Identity::new().id());
    let invite = Invite::new("a\u{202E}b\n".into(), "li\u{1b}nux\n".into(), sign, route);
    let read = Invite::read(&invite.text()).unwrap().unwrap();
    assert_eq!((&*read.name, &*read.kind), ("ab", "linux"));
    let route = Route {
        addresses: vec!["mini".into()],
        port: 47_371,
    };
    let sign = sign_of(Identity::new().id());
    let invite = Invite::new("a".into(), "x".repeat(1_000), sign, route);
    let read = Invite::read(&invite.text()).unwrap().unwrap();
    assert_eq!(read.kind, "x".repeat(20));
}

#[test]
fn what_an_address_and_an_account_may_be() {
    let reads = |field: &str, value: Value| {
        let text = changed(&link(), |json| json[field] = value);
        SetupLink::read(&text, 0.0).is_ok()
    };
    assert!(reads("a", json!(["a".repeat(253)])));
    assert!(reads("u", json!("sam+x_1.y-z")));
    for bad in [
        "sam:x",
        "fe80::1",
        "sam%x",
        "sam\u{663}",
        "s\u{3164}m",
        "sám",
    ] {
        assert!(!reads("u", json!(bad)), "{bad}");
    }
    assert!(!reads("a", json!(["mini+x"])));
}

#[test]
fn only_one_ed25519_key_is_a_key() {
    use base64::engine::general_purpose::STANDARD;
    let key = SshKey::new().public();
    let line = key.line();
    // As it stands in the file of a machine's host key.
    for fine in [
        line.into(),
        format!("{line} root@mini\n"),
        format!("{line}\r\n"),
    ] {
        assert_eq!(SshPublicKey::read(&fine).as_ref(), Some(&key), "{fine:?}");
    }
    let blob = STANDARD.decode(line.split_once(' ').unwrap().1).unwrap();
    let longer = [&blob[..], b"x"].concat();
    let mut other = blob.clone();
    other[5] ^= 1;
    for blob in [&longer, &other, &blob[..50].to_vec()] {
        let line = format!("ssh-ed25519 {}", STANDARD.encode(blob));
        assert_eq!(SshPublicKey::read(&line), None);
    }
    for end in ['\n', '\r', '\0', '\u{2028}', '\u{2029}'] {
        let line = format!("{line} me{end}more");
        assert_eq!(SshPublicKey::read(&line), None, "{end:?}");
    }
    for bad in [
        "nonsense",
        &format!("command=\"x\" {line}"),
        &format!("{line} me@mac more"),
    ] {
        assert_eq!(SshPublicKey::read(bad), None);
    }
}

#[test]
fn the_helpers_path_isnt_endless() {
    let key = SshKey::new().public();
    let line = |length: usize| {
        let path = format!("/{}", "a".repeat(length - 1));
        authorized_keys::device_line(&key, &path, "one")
    };
    assert!(line(1_000).is_some());
    assert_eq!(line(1_001), None);
}

#[test]
fn only_aeres_own_lines_go() {
    let key = SshKey::new().public();
    let setup = authorized_keys::setup_line(&key, HELPER, 1_800_000_000).unwrap();
    // An editor may have changed it since, and the last line needn't have an end: the key would go on working.
    for changed in [
        setup.clone(),
        format!("{setup}\r\n"),
        format!("{setup} \t\n"),
        format!("  from=\"10.0.0.0/8\",{setup}\n"),
    ] {
        let left = authorized_keys::without_setup(changed.as_bytes());
        assert_eq!(left, b"", "{changed:?}");
    }
    let key = key.line();
    let mine =
        format!("restrict,pty {key} not-aere-setup\nrestrict,pty {key} aere-setup of mine\n");
    assert_eq!(
        authorized_keys::without_setup(mine.as_bytes()),
        mine.as_bytes()
    );
}

/// OpenSSH itself reads the private key and finds the same public one in it.
#[cfg(unix)]
#[test]
fn openssh_reads_the_key() {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::process::Command;

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("key");
    let key = SshKey::new();
    let mut options = std::fs::OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(0o600).open(&path);
    file.as_mut()
        .unwrap()
        .write_all(key.private_file().as_bytes())
        .unwrap();
    let said = Command::new("ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(&path)
        .output();
    // Every Mac and GitHub's machines have it; a small container may not.
    let said = match said {
        Err(_) => return,
        said => said.unwrap(),
    };
    assert!(said.status.success());
    let line = String::from_utf8(said.stdout).unwrap();
    assert!(line.starts_with(key.public().line()));
    assert!(key.private_file().lines().all(|line| line.len() <= 64));
}

#[test]
fn addresses_have_plain_digits_and_a_paste_may_be_in_any_language() {
    let route = |address: &str| Route {
        addresses: vec![address.into()],
        port: 47_371,
    };
    assert_eq!(clean_route(&route("10.0.0.\u{663}")), None);
    let route = route("mini");
    let sign = sign_of(Identity::new().id());
    let invite = Invite::new("Mini".into(), "mac".into(), sign, route).text();
    // Characters count, not bytes.
    assert!(matches!(
        Invite::read(&format!("{} {invite}", "\u{8a9e}".repeat(5_000))),
        Some(Ok(_))
    ));
}

#[test]
fn the_years_that_can_be_written() {
    let key = SshKey::new().public();
    for fine in [0, 253_402_300_799] {
        assert!(
            authorized_keys::setup_line(&key, "/a/aere", fine).is_some(),
            "{fine}"
        );
    }
}
