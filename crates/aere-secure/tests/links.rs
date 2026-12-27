//! Links people paste, and what of them reaches ssh. More of them, as today's app reads them, are in `recorded/pasted.jsonl`.

use aere_secure::{
    Identity, Invite, LinkProblem, OwnKeyRoute, SetupLink, SshKey, authorized_keys, clean_route,
    sign_of,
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
        host_key: SshKey::new().public_line(),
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
    let key = &link.host_key;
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

#[test]
fn an_endless_paste_isnt_read() {
    let link = link().text().to_string();
    assert!(SetupLink::read(&format!("{}{link}", " ".repeat(1_000)), 0.0).is_ok());
    for much in [8_000, 40_000_000] {
        let paste = format!("{}{link}", " ".repeat(much));
        let read = SetupLink::read(&paste, 0.0).err();
        assert_eq!(read, Some(LinkProblem::Unreadable));
    }
    assert_eq!(
        Invite::read(&format!("aere-mac:{}", "A".repeat(40_000_000))),
        None
    );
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
    let key = SshKey::new().public_line();
    let setup = authorized_keys::setup_line(&key, HELPER, 1_800_000_000).unwrap();
    let start = "restrict,expiry-time=\"20270115080000Z\",command=";
    assert_eq!(
        setup,
        format!("{start}\"'{HELPER}' attach\" {key} aere-setup")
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
    let key = SshKey::new().public_line();
    for path in [
        "/a\" ssh-rsa/aere",
        "/a'b/aere",
        "/a\nb",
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
    for key in [
        "nonsense",
        &format!("command=\"x\" {key}"),
        &format!("{key}\n{key}"),
    ] {
        assert_eq!(authorized_keys::device_line(key, "/a/aere", "one"), None);
    }
    for never in [i64::MAX, i64::MIN, -1, 253_402_300_800] {
        assert_eq!(authorized_keys::setup_line(&key, "/a/aere", never), None);
    }
    // A comment goes, and nothing else may follow.
    let commented = authorized_keys::device_line(&format!("{key} me@mac"), "/a/aere", "one");
    assert_eq!(
        commented,
        authorized_keys::device_line(&key, "/a/aere", "one")
    );
    let two = format!("{key} me@mac more");
    assert_eq!(authorized_keys::device_line(&two, "/a/aere", "one"), None);
}

#[test]
fn ssh_is_started_only_with_what_is_safe() {
    let route = |user: &str| OwnKeyRoute {
        user: user.into(),
        host_key: SshKey::new().public_line(),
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
    let mut nonsense = route("sam");
    nonsense.host_key.push_str("\nmini ssh-rsa AAAA");
    assert_eq!(nonsense.known_hosts(), None);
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        said => said.unwrap(),
    };
    assert!(said.status.success());
    let line = String::from_utf8(said.stdout).unwrap();
    assert!(line.starts_with(&key.public_line()));
    assert!(key.private_file().lines().all(|line| line.len() <= 64));
}
