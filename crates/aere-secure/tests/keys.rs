//! Keys in files: only the person can read them, and nothing makes one disappear.

use std::fs;
use std::path::Path;
use std::thread;

use aere_secure::{KeyProblem, KeyStore, SshKey};
use aere_wire::Id;

const MACHINE: Id = Id::NO_PROJECT;

fn folder() -> (tempfile::TempDir, std::path::PathBuf) {
    let outer = tempfile::tempdir().unwrap();
    let folder = outer.path().join("Aere").join("keys");
    (outer, folder)
}

fn id(store: &KeyStore) -> String {
    store.identity().unwrap().id().to_owned()
}

fn names(folder: &Path) -> Vec<String> {
    let files = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = files
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_machine_keeps_its_key() {
    let (_outer, folder) = folder();
    let first = id(&KeyStore::open(&folder).unwrap());
    let store = KeyStore::open(&folder).unwrap();
    assert_eq!(id(&store), first);
    // Its other keys come and go without it.
    assert!(store.ssh_key(MACHINE).unwrap().is_none());
    let (one, two) = (SshKey::new(), SshKey::new());
    store.save_ssh_key(MACHINE, &one).unwrap();
    store.save_ssh_key(MACHINE, &two).unwrap();
    assert!(store.ssh_key(MACHINE).unwrap() == Some(two));
    store.remove_ssh_key(MACHINE).unwrap();
    store.remove_ssh_key(MACHINE).unwrap();
    assert!(store.ssh_key(MACHINE).unwrap().is_none());
    assert_eq!(id(&store), first);
    assert_eq!(names(&folder), ["identity", "lock"]);
}

/// Two programs of Aere's start for the first time at once: both have to end up with the same key.
#[test]
fn whoever_comes_first_makes_the_key() {
    let (_outer, folder) = folder();
    let ids = thread::scope(|scope| {
        let start = || id(&KeyStore::open(&folder).unwrap());
        let all: Vec<_> = (0..8).map(|_| scope.spawn(start)).collect();
        all.into_iter()
            .map(|one| one.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(ids.iter().all(|one| *one == ids[0]), "{ids:?}");
}

/// The person's other machines know this one by it. A new one in its place would lock them out without a word.
#[test]
fn a_key_that_cant_be_read_is_never_replaced() {
    for bytes in [&b""[..], &[7; 31], &[7; 33], &[7; 100_000]] {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        id(&store);
        // Written in place, so that who may read it stays.
        fs::write(folder.join("identity"), bytes).unwrap();
        let problem = store.identity().err();
        assert!(matches!(problem, Some(KeyProblem::NotAKey(_))));
        assert_eq!(fs::read(folder.join("identity")).unwrap(), bytes);
    }
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    fs::create_dir(folder.join("identity")).unwrap();
    assert!(store.identity().is_err());
    assert!(folder.join("identity").is_dir());
}

/// Aere ended, or the machine did, before the new file took its place.
#[test]
fn what_a_crash_left_is_no_key_and_in_nobodys_way() {
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    fs::write(folder.join("identity.new"), [7; 5]).unwrap();
    let first = id(&store);
    fs::write(folder.join("identity.new"), [7; 32]).unwrap();
    assert_eq!(id(&store), first);
    fs::write(
        folder.join(format!("ssh-{MACHINE}.new").to_lowercase()),
        [7; 32],
    )
    .unwrap();
    store.remove_ssh_key(MACHINE).unwrap();
    assert_eq!(names(&folder), ["identity", "identity.new", "lock"]);
}

/// A name on the way to a log or the screen has no key in it.
#[test]
fn a_problem_says_which_file_and_not_what_is_in_it() {
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    id(&store);
    fs::write(folder.join("identity"), "between us").unwrap();
    let problem = store.identity().err().unwrap();
    let said = format!("{problem} {problem:?}");
    assert!(said.contains("identity") && !said.contains("between us"));
}

#[test]
fn each_machine_has_a_key_of_its_own() {
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    let (one, two): (Id, Id) = (
        serde_json::from_str("\"AAAAAAAA-0000-4000-8000-000000000001\"").unwrap(),
        serde_json::from_str("\"AAAAAAAA-0000-4000-8000-000000000002\"").unwrap(),
    );
    store.save_ssh_key(one, &SshKey::new()).unwrap();
    assert!(store.ssh_key(two).unwrap().is_none());
    assert_eq!(
        names(&folder),
        ["lock", "ssh-aaaaaaaa-0000-4000-8000-000000000001"]
    );
}

/// The new one never got as far as taking the old one's place. For every user and system: root may write in any folder.
#[test]
fn a_key_that_cant_be_written_leaves_the_old_one() {
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    let old = SshKey::new();
    store.save_ssh_key(MACHINE, &old).unwrap();
    let name = format!("ssh-{MACHINE}").to_lowercase();
    let new = folder.join(format!("{name}.new"));
    fs::create_dir(&new).unwrap();
    assert!(store.save_ssh_key(MACHINE, &SshKey::new()).is_err());
    assert!(store.ssh_key(MACHINE).unwrap() == Some(old));
    assert!(store.remove_ssh_key(MACHINE).is_err());
    fs::remove_dir(&new).unwrap();
    // Nor is the new one left lying about.
    let _ = fs::remove_file(folder.join(&name));
    fs::create_dir_all(folder.join(&name).join("full")).unwrap();
    assert!(store.save_ssh_key(MACHINE, &SshKey::new()).is_err());
    assert_eq!(names(&folder), ["lock".to_owned(), name]);
}

#[test]
fn several_programs_save_at_once() {
    let (_outer, folder) = folder();
    KeyStore::open(&folder).unwrap();
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let store = KeyStore::open(&folder).unwrap();
                for _ in 0..10 {
                    store.save_ssh_key(MACHINE, &SshKey::new()).unwrap();
                }
            });
        }
    });
}

#[cfg(unix)]
mod on_unix {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn only_the_person_can_read_them() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        id(&store);
        store.save_ssh_key(MACHINE, &SshKey::new()).unwrap();
        assert_eq!(mode(&folder), 0o700);
        for name in names(&folder) {
            assert_eq!(mode(&folder.join(&name)), 0o600, "{name}");
        }
    }

    #[test]
    fn a_folder_that_was_opened_to_others_is_closed_again() {
        let (_outer, folder) = folder();
        KeyStore::open(&folder).unwrap();
        for open in [0o755, 0o750, 0o701, 0o777] {
            set_mode(&folder, open);
            KeyStore::open(&folder).unwrap();
            assert_eq!(mode(&folder), 0o700);
        }
    }

    /// Somebody may have read it already, so it isn't used as if nothing had happened.
    #[test]
    fn a_key_others_could_read_is_refused() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        let first = id(&store);
        for open in [0o640, 0o604, 0o660, 0o601] {
            set_mode(&folder.join("identity"), open);
            let problem = store.identity().err();
            assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
        }
        set_mode(&folder.join("identity"), 0o600);
        assert_eq!(id(&store), first);
    }

    #[test]
    fn a_link_is_never_followed() {
        let (outer, folder) = folder();
        let elsewhere = outer.path().join("elsewhere");
        KeyStore::open(&elsewhere).unwrap().identity().unwrap();
        // For a key.
        let store = KeyStore::open(&folder).unwrap();
        symlink(elsewhere.join("identity"), folder.join("identity")).unwrap();
        assert!(store.identity().is_err());
        // Where a new one is written: the link goes, what it points to stays.
        let kept = fs::read(elsewhere.join("identity")).unwrap();
        let name = format!("ssh-{MACHINE}.new").to_lowercase();
        symlink(elsewhere.join("identity"), folder.join(name)).unwrap();
        store.save_ssh_key(MACHINE, &SshKey::new()).unwrap();
        assert_eq!(fs::read(elsewhere.join("identity")).unwrap(), kept);
        // For the folder.
        let link = outer.path().join("link");
        symlink(&elsewhere, &link).unwrap();
        for link in [link.clone(), link.join("")] {
            let problem = KeyStore::open(&link).err();
            assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
        }
    }

    /// Opening one to read would wait until somebody writes into it.
    #[test]
    fn a_pipe_isnt_waited_for() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        let path = folder.join("identity");
        let made = std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&path)
            .status();
        assert!(made.unwrap().success());
        // On another thread: a test that waits for ever says nothing.
        let (say, heard) = std::sync::mpsc::channel();
        thread::spawn(move || say.send(store.identity().err()));
        let problem = heard.recv_timeout(std::time::Duration::from_secs(60));
        let problem = problem.expect("it waits for the pipe");
        assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
    }

    /// Whoever could write here once may have put it there, and holds it for as long as they like.
    #[test]
    fn a_lock_of_somebody_elses_isnt_waited_for() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        fs::write(folder.join("lock"), "").unwrap();
        set_mode(&folder.join("lock"), 0o666);
        let problem = store.identity().err();
        assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
    }

    /// Beside the mode, which doesn't show it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_macs_access_lists_count_too() {
        let chmod = |rule: &str, path: &Path| {
            let done = std::process::Command::new("/bin/chmod")
                .args(["+a", rule])
                .arg(path)
                .status();
            assert!(done.unwrap().success());
        };
        let (outer, folder) = folder();
        // What is made in there would let everyone read it.
        fs::create_dir(folder.parent().unwrap()).unwrap();
        let rule = "everyone allow read,list,search,readattr,file_inherit,directory_inherit";
        chmod(rule, folder.parent().unwrap());
        let store = KeyStore::open(&folder).unwrap();
        let first = id(&store);
        assert_eq!(id(&store), first);
        chmod("everyone deny write", &folder.join("identity"));
        assert_eq!(id(&store), first, "that lets nobody in");
        // Given to the folder since: a new file has it, until there is something in it.
        chmod(rule, &folder);
        store.save_ssh_key(MACHINE, &SshKey::new()).unwrap();
        assert!(store.ssh_key(MACHINE).unwrap().is_some());
        chmod("everyone allow read", &folder.join("identity"));
        assert_eq!(mode(&folder.join("identity")), 0o600);
        let problem = store.identity().err();
        assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
        drop(outer);
    }
}

/// `icacls` is Windows' own program for this.
#[cfg(windows)]
mod on_windows {
    use std::process::Command;

    use super::*;

    fn icacls(path: &Path, arguments: &[&str]) -> String {
        let done = Command::new("icacls").arg(path).args(arguments).output();
        let done = done.unwrap();
        assert!(done.status.success(), "{arguments:?}");
        String::from_utf8_lossy(&done.stdout).into_owned()
    }

    /// Everybody's SID, in any language of Windows.
    const EVERYONE: &str = "*S-1-1-0";

    #[test]
    fn only_the_person_can_read_them() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        id(&store);
        for path in [folder.clone(), folder.join("identity")] {
            // One line for each entry: "<path> <account>:(…)". Then an empty one and a count.
            let said = icacls(&path, &[]);
            assert_eq!(said.matches(":(").count(), 1, "{said}");
        }
    }

    #[test]
    fn a_key_others_could_read_is_refused() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        let first = id(&store);
        let path = folder.join("identity");
        icacls(&path, &["/grant", &format!("{EVERYONE}:(R)")]);
        let problem = store.identity().err();
        assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
        icacls(&path, &["/remove", EVERYONE]);
        assert_eq!(id(&store), first);
    }

    #[test]
    fn a_folder_that_is_open_to_others_is_refused() {
        let (_outer, folder) = folder();
        KeyStore::open(&folder).unwrap();
        icacls(&folder, &["/grant", &format!("{EVERYONE}:(OI)(CI)(R)")]);
        let problem = KeyStore::open(&folder).err();
        assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
    }

    /// A junction is a link that anybody may make.
    #[test]
    fn a_link_is_never_followed() {
        let (outer, folder) = folder();
        KeyStore::open(&folder).unwrap();
        let link = outer.path().join("link");
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&link, &folder])
            .output();
        assert!(made.unwrap().status.success());
        for link in [link.clone(), link.join("")] {
            let problem = KeyStore::open(&link).err();
            assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
        }
    }

    /// Opened to others after the store was: nothing is written that they could read.
    #[test]
    fn no_key_is_written_where_others_can_read_it() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        icacls(&folder, &["/grant", &format!("{EVERYONE}:(OI)(CI)(R)")]);
        assert!(store.save_ssh_key(MACHINE, &SshKey::new()).is_err());
        assert!(names(&folder).iter().all(|name| name == "lock"));
    }

    /// The same with a lock that stays closed: now it is the new file that is looked at.
    #[test]
    fn a_new_file_that_others_could_read_gets_no_key() {
        let (_outer, folder) = folder();
        let store = KeyStore::open(&folder).unwrap();
        id(&store);
        icacls(&folder.join("lock"), &["/inheritance:d"]);
        icacls(&folder, &["/grant", &format!("{EVERYONE}:(OI)(CI)(R)")]);
        assert!(store.save_ssh_key(MACHINE, &SshKey::new()).is_err());
        assert_eq!(names(&folder), ["identity", "lock"]);
    }
}

#[cfg(unix)]
#[test]
fn every_way_to_write_looks_at_the_lock() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    store.save_ssh_key(MACHINE, &SshKey::new()).unwrap();
    fs::set_permissions(folder.join("lock"), fs::Permissions::from_mode(0o666)).unwrap();
    assert!(store.save_ssh_key(MACHINE, &SshKey::new()).is_err());
    assert!(store.remove_ssh_key(MACHINE).is_err());
    assert!(store.ssh_key(MACHINE).unwrap().is_some());
}

/// Only root can give a file away, so elsewhere this says nothing.
#[cfg(unix)]
#[test]
fn what_is_somebody_elses_is_refused() {
    use std::os::unix::fs::chown;
    let (_outer, folder) = folder();
    let store = KeyStore::open(&folder).unwrap();
    id(&store);
    if chown(folder.join("identity"), Some(1), None).is_err() {
        return;
    }
    let problem = store.identity().err();
    assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
    chown(&folder, Some(1), None).unwrap();
    let problem = KeyStore::open(&folder).err();
    assert!(matches!(problem, Some(KeyProblem::OpenToOthers(_))));
}
