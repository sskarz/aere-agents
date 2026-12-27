use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;
use zeroize::Zeroizing;

use crate::links::{is_address, is_user};

const TYPE: &str = "ssh-ed25519";

/// An Ed25519 key that `ssh` can use, made for one pair of machines.
#[derive(PartialEq, Eq)]
pub struct SshKey(SigningKey);

impl SshKey {
    #[allow(
        clippy::new_without_default,
        reason = "each one is another; nothing should make one by the way"
    )]
    pub fn new() -> Self {
        Self::from_secret(&crate::random())
    }

    pub(crate) fn from_secret(secret: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(secret))
    }

    /// For the [`crate::KeyStore`] only.
    pub(crate) fn secret(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    /// For the [`crate::SetupLink`] only.
    pub(crate) fn secret_text(&self) -> String {
        STANDARD.encode(*self.secret())
    }

    pub fn public(&self) -> SshPublicKey {
        SshPublicKey(format!("{TYPE} {}", STANDARD.encode(self.public_blob())))
    }

    fn public_blob(&self) -> Vec<u8> {
        let mut blob = Vec::new();
        field(&mut blob, TYPE.as_bytes());
        field(&mut blob, self.0.verifying_key().as_bytes());
        blob
    }

    /// What `ssh` reads ("-----BEGIN OPENSSH PRIVATE KEY-----"), without a passphrase: PROTOCOL.key in OpenSSH. Only for a file that
    /// nobody else can read.
    pub fn private_file(&self) -> Zeroizing<String> {
        // Room for all of it at once, so that no copy is left behind as it grows.
        let mut inner = Zeroizing::new(Vec::with_capacity(256));
        // Twice the same number: how ssh tells a wrong passphrase. There is none here.
        inner.extend_from_slice(b"aereaere");
        field(&mut inner, TYPE.as_bytes());
        field(&mut inner, self.0.verifying_key().as_bytes());
        field(&mut inner, &*Zeroizing::new(self.0.to_keypair_bytes()));
        field(&mut inner, b"aere");
        for padding in 1.. {
            if inner.len() % 8 == 0 {
                break;
            }
            inner.push(padding);
        }
        let mut file = Zeroizing::new(Vec::with_capacity(512));
        file.extend_from_slice(b"openssh-key-v1\0");
        for part in ["none", "none", ""] {
            field(&mut file, part.as_bytes());
        }
        file.extend_from_slice(&1_u32.to_be_bytes());
        field(&mut file, &self.public_blob());
        field(&mut file, &inner);
        let base64 = Zeroizing::new(STANDARD.encode(&*file));
        let mut text = Zeroizing::new(String::with_capacity(1_024));
        text.push_str("-----BEGIN OPENSSH PRIVATE KEY-----\n");
        let mut rest = base64.as_str();
        while !rest.is_empty() {
            let (line, more) = rest.split_at(rest.len().min(64));
            text.push_str(line);
            text.push('\n');
            rest = more;
        }
        text.push_str("-----END OPENSSH PRIVATE KEY-----\n");
        text
    }
}

/// OpenSSH writes the length before each part.
fn field(to: &mut Vec<u8>, bytes: &[u8]) {
    to.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    to.extend_from_slice(bytes);
}

/// The public half of a key: of an [`SshKey`], or a machine's host key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPublicKey(String);

impl SshPublicKey {
    /// `None`: `line` isn't one Ed25519 public key with or without a comment, but has options, say, or a second line. As it stands in a
    /// file, with a line break at its end, is fine.
    pub fn read(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.contains(|one: char| one.is_control() || matches!(one, '\u{2028}' | '\u{2029}')) {
            return None;
        }
        let mut words = line.split(' ').filter(|word| !word.is_empty());
        let (first, key, _comment) = (words.next()?, words.next()?, words.next());
        let mut start = Vec::new();
        field(&mut start, TYPE.as_bytes());
        start.extend_from_slice(&32_u32.to_be_bytes());
        let blob = STANDARD.decode(key).ok()?;
        let is_key = blob.len() == start.len() + 32 && blob.starts_with(&start);
        (first == TYPE && is_key && words.next().is_none()).then(|| Self(format!("{TYPE} {key}")))
    }

    /// "ssh-ed25519 AAAA…", without a comment.
    pub fn line(&self) -> &str {
        &self.0
    }
}

/// An absolute path with nothing in it that a shell reads.
fn is_plain_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 1_000
        && !path.contains(|one: char| one.is_ascii_control() || "'\"$`\\!".contains(one))
}

/// `path` as `ssh` reads it in an option. On Windows it takes "C:/…", and a backslash there would hide the character after it.
fn file_option(path: &str) -> Option<String> {
    let is_on_a_drive =
        matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
    let path = if is_on_a_drive {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    let is_plain = is_plain_path(if is_on_a_drive { &path[2..] } else { &path });
    // ssh reads "%h" and the like.
    (is_plain && !path.contains('%')).then_some(path)
}

/// The lines Aere keeps in a machine's `~/.ssh/authorized_keys`. Every other line stays as it is, byte for byte. For Linux and Mac: on
/// Windows sshd hands the command to another shell.
pub mod authorized_keys {
    use super::{SshPublicKey, is_plain_path};
    use crate::identity::short_hash;

    /// Aere's lines end with one of these.
    const SETUP_MARK: &str = "aere-setup";
    const DEVICE_MARK: &str = "aere-device-";

    /// A line that lets the key of a [`crate::SetupLink`] start `aere attach` and nothing else, until `expires` (seconds since 1970).
    /// `None`: a path or a time that can't be written into the line safely. sshd looks at the time only as somebody comes in: end the
    /// connections of that key by then.
    pub fn setup_line(key: &SshPublicKey, helper: &str, expires: i64) -> Option<String> {
        let until = time::OffsetDateTime::from_unix_timestamp(expires).ok()?;
        if !(1970..=9999).contains(&until.year()) {
            return None;
        }
        // sshd reads this in UTC with the Z (OpenSSH 9.1 and later).
        let until = format!(
            ",expiry-time=\"{:04}{:02}{:02}{:02}{:02}{:02}Z\"",
            until.year(),
            u8::from(until.month()),
            until.day(),
            until.hour(),
            until.minute(),
            until.second()
        );
        line(key, helper, &until, SETUP_MARK)
    }

    /// The same for the lasting key of `device` ([`crate::Identity::id`]).
    pub fn device_line(key: &SshPublicKey, helper: &str, device: &str) -> Option<String> {
        line(key, helper, "", &device_mark(device))
    }

    fn line(key: &SshPublicKey, helper: &str, until: &str, mark: &str) -> Option<String> {
        let key = key.line();
        is_plain_path(helper)
            .then(|| format!("restrict{until},command=\"'{helper}' attach\" {key} {mark}"))
    }

    /// A device's key as a word in a comment.
    fn device_mark(device: &str) -> String {
        DEVICE_MARK.to_owned() + &short_hash(device)
    }

    /// `file` with one more line. Bytes, as in all of these: what others wrote there needn't be text.
    pub fn with(file: &[u8], line: &str) -> Vec<u8> {
        let mut file = file.to_vec();
        if !file.is_empty() && !file.ends_with(b"\n") {
            file.push(b'\n');
        }
        file.extend_from_slice(line.as_bytes());
        file.push(b'\n');
        file
    }

    /// Without the setup links' keys.
    pub fn without_setup(file: &[u8]) -> Vec<u8> {
        without(file, SETUP_MARK)
    }

    pub fn without_device(file: &[u8], device: &str) -> Vec<u8> {
        without(file, &device_mark(device))
    }

    /// Also those that an editor or the person changed since: with another line end, or something more in front. The key would go on
    /// working.
    fn without(file: &[u8], mark: &str) -> Vec<u8> {
        // Cut at "\n" only, so a file with other line ends comes out as it went in.
        let lines = file.split_inclusive(|byte| *byte == b'\n');
        let kept = lines.filter(|line| {
            let is_restricted = line.windows(9).any(|part| part == b"restrict,");
            let mut words = line.trim_ascii().rsplit(u8::is_ascii_whitespace);
            !(is_restricted && words.next() == Some(mark.as_bytes()))
        });
        kept.flatten().copied().collect()
    }
}

/// How a machine that was set up with a link is reached: with its own key and host key, never the person's SSH settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnKeyRoute {
    pub user: String,
    pub host_key: SshPublicKey,
}

/// The name its host key is kept under, whatever address it is reached at.
const ALIAS: &str = "aere-machine";

impl OwnKeyRoute {
    /// The text of the file in which `ssh` finds the host key.
    pub fn known_hosts(&self) -> String {
        format!("{ALIAS} {}\n", self.host_key.line())
    }

    /// What `ssh` is started with. `key_file`: [`SshKey::private_file`]; `known_hosts_file`: [`Self::known_hosts`]; both for this person
    /// only. `None`: an address or a path that isn't safe to use.
    pub fn arguments(
        &self,
        address: &str,
        key_file: &str,
        known_hosts_file: &str,
    ) -> Option<Vec<String>> {
        if !is_address(address) || !is_user(&self.user) {
            return None;
        }
        // Quoted: ssh cuts them at spaces ("Application Support"). Not `-i`: where that file is missing, ssh offers the person's own keys.
        let key = format!("IdentityFile=\"{}\"", file_option(key_file)?);
        let known = format!("UserKnownHostsFile=\"{}\"", file_option(known_hosts_file)?);
        let alias = format!("HostKeyAlias={ALIAS}");
        let options = [
            // Never a question that nobody can see: no password, no "are you sure".
            "BatchMode=yes",
            "ConnectTimeout=10",
            // A machine that went to sleep is noticed after 45 seconds.
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "PermitLocalCommand=no",
            "RemoteCommand=none",
            // None is left behind for sharing: that one would keep our pipe open.
            "ControlMaster=no",
            &key,
            "IdentitiesOnly=yes",
            "IdentityAgent=none",
            "PreferredAuthentications=publickey",
            "StrictHostKeyChecking=yes",
            &alias,
            "HostKeyAlgorithms=ssh-ed25519",
            "UpdateHostKeys=no",
            &known,
            "GlobalKnownHostsFile=none",
        ];
        // No config file: nothing of the person's SSH setup is needed, and nothing in it gets in the way.
        let mut arguments = vec!["-F", "none", "-T"];
        for option in options {
            arguments.extend(["-o", option]);
        }
        let destination = format!("{}@{address}", self.user);
        // That machine runs its own command for this key, whatever is asked here.
        arguments.extend(["--", &destination, "aere attach"]);
        Some(arguments.into_iter().map(str::to_owned).collect())
    }
}
