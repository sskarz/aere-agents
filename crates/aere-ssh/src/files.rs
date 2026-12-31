//! The texts of the files `ssh` and `sshd` read. `None`: a path or an account that can't be written into one safely.

use crate::alias;

/// One that agents may be let on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    /// Its key, in base64.
    pub id: String,
    pub alias: String,
    pub user: String,
}

/// What `ssh -F` reads. Only these machines: any other is looked for nowhere, as the person's own `ssh` is the way there. `helper`: the
/// engine's program, which joins its input and output to the machine (`<helper> --home <home> machine '<id>'`).
pub fn client(machines: &[Machine], helper: &str, home: &str, key_file: &str) -> Option<String> {
    if ![helper, home, key_file].into_iter().all(is_plain) {
        return None;
    }
    let mut text = "# Aere writes this file.\n".to_owned();
    let mut known = Vec::new();
    for machine in machines {
        let is_fine = is_account(&machine.user) && is_key(&machine.id);
        if !is_fine || machine.alias != alias(&machine.alias) {
            continue;
        }
        let Machine { id, alias, user } = machine;
        known.push(alias.as_str());
        text += &format!(
            "\nHost {alias}\n  User {user}\n  ProxyCommand '{helper}' --home '{home}' machine '{id}'\n"
        );
    }
    let known = known.join(", ");
    // (An alias has only letters, digits and dashes. The sentence comes before its shell ends: `ssh` ends a ProxyCommand whose output is closed.)
    Some(format!(
        r#"{text}
Host *
  ProxyCommand /bin/sh -c "echo 'None of the machines Aere knows has that name. It knows: {known}.' >&2"
  IdentityFile "{key_file}"
  IdentitiesOnly yes
  IdentityAgent none
  PreferredAuthentications publickey
  BatchMode yes
  StrictHostKeyChecking no
  UserKnownHostsFile /dev/null
  GlobalKnownHostsFile /dev/null
  UpdateHostKeys no
  ClearAllForwardings yes
  ForwardAgent no
  ForwardX11 no
  ControlMaster no
  ControlPath none
  LogLevel ERROR
"#
    ))
}

/// The program agents run in place of `ssh`.
pub fn program(ssh: &str, config: &str) -> Option<String> {
    let is_safe = is_plain(ssh) && is_plain(config);
    is_safe.then(|| {
        format!("#!/bin/sh\n# Aere writes this file.\nexec '{ssh}' -F '{config}' \"$@\"\n")
    })
}

/// What `sshd -i -f` reads. `folder`: this connection's own, with the host's key in `host` and the one that may sign in in `key`.
/// (Each kind of forwarding is named too: `DisableForwarding` alone leaves the agent's and X11's on before OpenSSH 10, and so on a Mac.)
pub fn host(folder: &str) -> Option<String> {
    is_plain(folder).then_some(())?;
    Some(format!(
        "\
HostKey \"{folder}/host\"
AuthorizedKeysFile \"{folder}/key\"
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
DisableForwarding yes
AllowAgentForwarding no
AllowStreamLocalForwarding no
AllowTcpForwarding no
X11Forwarding no
PermitTunnel no
PermitUserRC no
PermitUserEnvironment no
PrintMotd no
PrintLastLog no
PidFile none
MaxSessions 1
LoginGraceTime 30
LogLevel QUIET
Subsystem sftp internal-sftp
"
    ))
}

/// A whole path without a quote, a line's end or a percent sign, which a config or a shell would read (`ssh` puts something in place of
/// `%h`).
fn is_plain(path: &str) -> bool {
    path.starts_with('/')
        && !path
            .chars()
            .any(|c| c.is_control() || "'\"\\%$`\u{2028}\u{2029}".contains(c))
}

fn is_key(id: &str) -> bool {
    let is_letter = |b: u8| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b);
    !id.is_empty() && id.len() <= 100 && !id.starts_with('-') && id.bytes().all(is_letter)
}

fn is_account(name: &str) -> bool {
    let is_letter = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    !name.is_empty() && name.len() <= 64 && !name.starts_with('-') && name.bytes().all(is_letter)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(alias: &str, user: &str) -> Machine {
        Machine {
            id: "a+b/c=".to_owned(),
            alias: alias.to_owned(),
            user: user.to_owned(),
        }
    }

    #[test]
    fn nothing_strange_gets_into_them() {
        let fine = machine("mac-mini", "sam");
        assert!(client(&[], "/a", "/h", "/k").is_some());
        for path in [
            "/a'b", "/%h", "/a\nb", "/a\"b", "/$a", "/a`b`", "/a\\", "a", "",
        ] {
            assert!(
                client(std::slice::from_ref(&fine), path, "/h", "/k").is_none(),
                "{path}"
            );
            assert!(client(&[], "/a", path, "/k").is_none(), "{path}");
            assert!(client(&[], "/a", "/h", path).is_none(), "{path}");
            assert!(program(path, "/c").is_none(), "{path}");
            assert!(program("/usr/bin/ssh", path).is_none(), "{path}");
            assert!(host(path).is_none(), "{path}");
        }
        assert!(host("/a b").unwrap().contains("HostKey \"/a b/host\"\n"));
        assert!(program("/usr/bin/ssh", "/Users/a b/c").is_some());
        for user in ["sam\n  ProxyCommand x", "-l", "", "a b", "a%h"] {
            let text = client(&[machine("mac-mini", user)], "/a", "/h", "/k").unwrap();
            assert!(!text.contains("Host mac-mini"), "{user}");
        }
        for id in ["", "-x", "a b", "a'b", "a\nb", "a%h"] {
            let mut one = fine.clone();
            one.id = id.to_owned();
            let text = client(&[one], "/a", "/h", "/k").unwrap();
            assert!(!text.contains("Host mac-mini"), "{id}");
        }
        for name in ["* evil", "evil\nHost x", "-evil", "evil*", "Evil"] {
            let text = client(&[machine(name, "sam")], "/a", "/h", "/k").unwrap();
            assert!(!text.to_lowercase().contains("evil"), "{name}");
        }
    }
}
