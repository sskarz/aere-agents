// Changed for Aere Agents.
#![cfg(unix)]
use super::*;
use crate::worktree as wt;
use crate::{checkpoint, restore_worktree, run, test_repo};
use std::fs;

struct Site {
    dir: tempfile::TempDir,
}

impl Site {
    /// A repository with `x.txt`, which has the filter `its`.
    fn new() -> Self {
        let site = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        site.repo("repo");
        site
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.at(name);
        fs::create_dir_all(&repo).unwrap();
        test_repo(&repo);
        fs::write(repo.join(".gitattributes"), "x.txt filter=its\n").unwrap();
        fs::write(repo.join("x.txt"), "one\n").unwrap();
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        self.typed(&repo, &["add", "-A"]);
        self.typed(&repo, &["commit", "-qm", "first"]);
        repo
    }

    /// As the person types it: git follows whatever is set.
    fn typed(&self, dir: &Path, args: &[&str]) -> String {
        run(At::folder(dir).plain(&self.env()).args(args)).unwrap()
    }

    /// Where the person has settings of their own.
    fn env(&self) -> HashMap<String, String> {
        let home = self.at("gitconfig");
        let global = ("GIT_CONFIG_GLOBAL", home.to_string_lossy().into_owned());
        HashMap::from([(global.0.to_owned(), global.1)])
    }

    /// A command that leaves a mark, and then does `then`.
    fn marks(&self, name: &str, then: &str) -> String {
        format!("touch '{}'; {then}", self.at(name).display())
    }

    /// Which marks were left since the last time.
    fn ran(&self, names: &[&str]) -> Vec<String> {
        let mut ran = Vec::new();
        for name in names {
            if fs::remove_file(self.at(name)).is_ok() {
                ran.push((*name).to_owned());
            }
        }
        ran
    }

    fn filter(&self, repo: &Path) {
        let clean = self.marks("clean", "tr a-z A-Z");
        let smudge = self.marks("smudge", "tr A-Z a-z");
        self.typed(repo, &["config", "filter.its.clean", &clean]);
        self.typed(repo, &["config", "filter.its.smudge", &smudge]);
    }
}

fn program(at: &Path, does: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::write(at, format!("#!/bin/sh\n{does}\n")).unwrap();
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

const FILTERS: [&str; 2] = ["clean", "smudge"];

/// So that git doesn't take it for the file it knows.
fn write(file: &Path, text: &str) {
    fs::write(file, text).unwrap();
}

fn read(file: &Path) -> String {
    fs::read_to_string(file).unwrap()
}

#[test]
fn nothing_of_a_repositorys_own_starts_by_itself() {
    let site = Site::new();
    let repo = site.at("repo");
    let hooks = site.at("hooks");
    fs::create_dir(&hooks).unwrap();
    let all = [
        "post-checkout",
        "post-index-change",
        "reference-transaction",
        "fsmonitor",
    ];
    for name in all {
        program(&hooks.join(name), &site.marks(name, "true"));
    }
    let monitor = hooks.join("fsmonitor");
    site.typed(
        &repo,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    site.typed(
        &repo,
        &["config", "core.fsmonitor", monitor.to_str().unwrap()],
    );
    site.typed(&repo, &["add", "-A"]);
    site.ran(&all);

    write(&repo.join("a.txt"), "changed\n");
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    wt::add_existing(&repo, &site.at("again"), "main").unwrap_err();
    assert!(wt::is_dirty(&repo).unwrap());
    let commit = checkpoint(&repo, "refs/aere-agents/t/1", "one").unwrap();
    write(&repo.join("a.txt"), "again\n");
    restore_worktree(&repo, &commit).unwrap();
    assert_eq!(read(&repo.join("a.txt")), "changed\n");
    wt::remove(&repo, &copy, true).unwrap();
    wt::add_existing(&repo, &copy, "work").unwrap();
    assert_eq!(site.ran(&all), [""; 0]);

    // (They would have.)
    site.typed(&repo, &["worktree", "add", "-q", "--detach", "../typed"]);
    site.typed(&repo, &["add", "-A"]);
    assert_eq!(site.ran(&all), all);
}

#[test]
fn a_fetch_signs_in_and_connects_as_the_person_does() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let ours = site.marks("ours", "exit 1");
    let theirs = site.marks("theirs", "exit 1");
    let set = |key: &str, value: &str| {
        site.typed(&repo, &["config", key, value]);
    };
    let fetch = |url: &str| {
        set("remote.origin.url", url);
        wt::fetch(&repo, "origin", "main", &env).unwrap_err();
        site.ran(&["ours", "theirs"])
    };
    set("protocol.ext.allow", "always");
    assert_eq!(fetch(&format!("ext::sh -c \"{ours}\"")), [""; 0]);

    set("core.sshCommand", &ours);
    let ssh = "ssh://nobody@localhost:1/x";
    assert_eq!(fetch(ssh), [""; 0]);
    site.typed(&repo, &["config", "--global", "core.sshCommand", &theirs]);
    assert_eq!(fetch(ssh), ["theirs"]);

    // A program that is only another's folder's, and one from in here.
    site.repo("other");
    set("remote.origin.uploadpack", &ours);
    assert_eq!(fetch(site.at("other").to_str().unwrap()), [""; 0]);
    site.typed(&repo, &["config", "--unset", "remote.origin.uploadpack"]);

    // A program for addresses of its own kind, and what would send the
    // person's password elsewhere.
    let bin = site.at("bin");
    fs::create_dir(&bin).unwrap();
    program(&bin.join("git-remote-its"), &ours);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let with_it = |allow: Option<&str>| {
        let mut env = env.clone();
        env.insert("PATH".into(), path.clone());
        if let Some(allow) = allow {
            site.typed(&repo, &["config", allow, "protocol.its.allow", "always"]);
        }
        set("remote.origin.url", "its::x");
        wt::fetch(&repo, "origin", "main", &env).unwrap_err();
        site.ran(&["ours"])
    };
    assert_eq!(with_it(None), [""; 0]);
    set("remote.origin.vcs", "its");
    assert_eq!(with_it(None), [""; 0]);
    site.typed(&repo, &["config", "--unset", "remote.origin.vcs"]);
    assert_eq!(with_it(Some("--local")), [""; 0]);
    site.typed(&repo, &["config", "--unset", "protocol.its.allow"]);
    assert_eq!(with_it(Some("--global")), ["ours"]);
    set("remote.origin.url", "https://a.test/x");
    set("http.https://a.test.proxy", "http://localhost:1");
    let why = wt::fetch(&repo, "origin", "main", &env).unwrap_err();
    assert!(format!("{why:#}").contains("not allowed"), "{why:#}");
    site.typed(&repo, &["config", "--unset", "http.https://a.test.proxy"]);

    // What the person asks for goes as the repository says.
    set("remote.origin.url", ssh);
    wt::delete_remote_branch(&repo, "origin", "main", &env, None).unwrap_err();
    assert_eq!(site.ran(&["ours", "theirs"]), ["ours"]);
}

#[test]
fn only_the_persons_programs_are_asked_for_a_password() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let helper = |name: &str| format!("!{}; #", site.marks(name, "echo username=me"));
    let set = |place: &str, key: &str, value: &str| {
        site.typed(&repo, &["config", place, "--add", key, value]);
    };
    set("--global", "credential.helper", &helper("theirs"));
    set(
        "--global",
        "credential.https://a.test.helper",
        &helper("there"),
    );
    set("--local", "credential.helper", &helper("ours"));
    set(
        "--local",
        "credential.https://a.test.helper",
        &helper("ours"),
    );
    set("--local", "core.askPass", &site.marks("ours", "exit 1"));
    let names = ["ours", "theirs", "there"];
    let fill = |mut cmd: Command| {
        let _ = crate::run_with_input(
            cmd.args(["credential", "fill"]),
            b"protocol=https\nhost=a.test\n\n",
        );
        site.ran(&names)
    };
    assert_eq!(fill(git_env(&repo, &env)), ["theirs", "there"]);
    assert_eq!(fill(git_asked(&repo, &env)), names);
}

#[test]
fn a_filter_waits_for_the_persons_yes() {
    let site = Site::new();
    let repo = site.at("repo");
    let file = repo.join("x.txt");
    site.filter(&repo);
    let env = site.env();
    let [its] = &programs_as(&repo, &env).unwrap()[..] else {
        panic!()
    };
    assert_eq!(
        (its.filter.as_deref().unwrap(), its.settings.len()),
        ("its", 2)
    );
    assert!(!its.may_run());

    // Nobody looks into such a file, or writes one.
    write(&file, "two\n");
    write(&repo.join("a.txt"), "two\n");
    write(&repo.join("new"), "two\n");
    fs::create_dir(repo.join("in")).unwrap();
    fs::write(repo.join("in/.gitattributes"), "* filter=its\n").unwrap();
    write(&repo.join("in/new"), "two\n");
    let commit = checkpoint(&repo, "refs/aere-agents/t/1", "one").unwrap();
    let kept = |commit: &str| run(git(&repo).args(["show", &format!("{commit}:x.txt")])).unwrap();
    assert_eq!(kept(&commit), "one\n");
    let changed = |from: &str, to: &str| {
        let changed = crate::diff_stat(&repo, from, to).unwrap();
        let changed: Vec<_> = changed.into_iter().map(|file| file.path).collect();
        changed
    };
    assert_eq!(changed("main", &commit), ["a.txt", "new"]);
    write(&file, "three\n");
    write(&repo.join("a.txt"), "three\n");
    write(&repo.join("in/more"), "three\n");
    assert_eq!(restore_worktree(&repo, &commit).unwrap(), ["a.txt"]);
    assert_eq!(read(&repo.join("a.txt")), "two\n");
    assert_eq!(read(&file), "three\n");
    assert!(repo.join("in/more").exists());

    // What the person asks for says why it can't be.
    let wont = |done: anyhow::Result<()>| {
        let why = done.unwrap_err().to_string();
        assert!(why.contains("wasn't allowed"), "{why}");
    };
    wont(crate::discard_file(&repo, "x.txt"));
    wont(crate::stage_file(&repo, "x.txt"));
    wont(crate::stage_file(&repo, "in"));
    wont(add_all(&repo, &env));
    let patch = "--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-one\n+two\n";
    wont(crate::apply_patch(&repo, patch, true, false));
    crate::stage_file(&repo, "a.txt").unwrap();
    crate::unstage_file(&repo, "a.txt").unwrap();
    crate::unstage_file(&repo, "x.txt").unwrap();
    assert_eq!(read(&file), "three\n");
    assert_eq!(site.ran(&FILTERS), [""; 0]);

    // It may run now. What was left out then stays as it is all the same.
    let lets = its.let_run();
    assert!(restore_worktree(&repo, &commit).unwrap().is_empty());
    assert_eq!(read(&file), "three\n");
    assert!(repo.join("in/more").exists());
    let commit = checkpoint(&repo, "refs/aere-agents/t/2", "two").unwrap();
    assert_eq!(kept(&commit), "THREE\n");
    write(&file, "four\n");
    restore_worktree(&repo, &commit).unwrap();
    assert_eq!(read(&file), "three\n");
    assert_eq!(site.ran(&FILTERS), FILTERS);

    // Another word is another filter.
    site.typed(&repo, &["config", "filter.its.required", "true"]);
    write(&file, "five\n");
    let commit = checkpoint(&repo, "refs/aere-agents/t/3", "three").unwrap();
    assert_eq!(kept(&commit), "one\n");
    assert_eq!(site.ran(&FILTERS), [""; 0]);
    site.typed(&repo, &["config", "--unset", "filter.its.required"]);
    drop(lets);
    checkpoint(&repo, "refs/aere-agents/t/4", "four").unwrap();
    assert_eq!(site.ran(&FILTERS), [""; 0]);
}

#[test]
fn a_copy_gets_its_files_once_the_filter_may_run() {
    let site = Site::new();
    let repo = site.at("repo");
    // One that isn't the same when it runs twice.
    site.typed(&repo, &["config", "filter.its.clean", "sed s/^/E/"]);
    site.typed(&repo, &["config", "filter.its.smudge", "sed s/^E//"]);
    fs::write(repo.join(".gitattributes"), "*.txt filter=its\n").unwrap();
    fs::write(repo.join("ä b.txt"), "two\n").unwrap();
    site.typed(&repo, &["add", "--renormalize", "."]);
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "second"]);
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    let texts = || ["a.txt", "x.txt", "ä b.txt"].map(|name| read(&copy.join(name)));
    assert_eq!(texts(), ["Eone\n", "Eone\n", "Etwo\n"]);
    assert!(!wt::is_dirty(&copy).unwrap());
    write(&copy.join("a.txt"), "mine\n");
    fill_in(&repo, &copy).unwrap();
    assert_eq!(texts(), ["mine\n", "Eone\n", "Etwo\n"]);
    let old = checkpoint(&copy, "refs/aere-agents/t/1", "one").unwrap();

    let its = programs(&repo).unwrap().remove(0);
    let lets = its.let_run();
    // Until the files are right, it is as if it mightn't.
    let now = checkpoint(&copy, "refs/aere-agents/t/2", "two").unwrap();
    assert!(crate::diff_stat(&copy, "main", &now).unwrap().is_empty());
    // (As the agent's own git has it: clean, but nobody else's work.)
    site.typed(&copy, &["add", "a.txt"]);
    fill_in(&repo, &copy).unwrap();
    assert_eq!(texts(), ["mine\n", "one\n", "two\n"]);
    let now = checkpoint(&copy, "refs/aere-agents/t/3", "three").unwrap();
    let changed = crate::diff_stat(&copy, "main", &now).unwrap();
    let changed: Vec<_> = changed.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(changed, ["a.txt"]);
    assert!(restore_worktree(&copy, &old).unwrap().is_empty());
    assert_eq!(texts(), ["mine\n", "one\n", "two\n"]);
    // Once.
    write(&copy.join("x.txt"), "Eone\n");
    fill_in(&repo, &copy).unwrap();
    assert_eq!(read(&copy.join("x.txt")), "Eone\n");
    // Line endings of the person's system aren't somebody's work.
    drop(lets);
    site.typed(&repo, &["config", "core.autocrlf", "true"]);
    let other = site.at("other");
    wt::add(&repo, &other, "other", "main").unwrap();
    assert_eq!(read(&other.join("x.txt")), "Eone\r\n");
    let _lets = its.let_run();
    fill_in(&repo, &other).unwrap();
    assert_eq!(read(&other.join("x.txt")), "one\r\n");
    site.typed(&repo, &["config", "--unset", "core.autocrlf"]);
    // One that is made now has them from the start.
    wt::add(&repo, &site.at("more"), "more", "main").unwrap();
    assert_eq!(read(&site.at("more/x.txt")), "one\n");
}

#[test]
fn a_copy_stays_as_it_is_when_the_filter_fails() {
    let site = Site::new();
    let repo = site.at("repo");
    site.typed(&repo, &["config", "filter.its.smudge", "exit 1"]);
    site.typed(&repo, &["config", "filter.its.required", "true"]);
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    let its = programs(&repo).unwrap().remove(0);
    let lets = its.let_run();
    for _ in 0..2 {
        fill_in(&repo, &copy).unwrap_err();
        assert_eq!(read(&copy.join("x.txt")), "one\n");
    }
    // Nor is there half a copy.
    let more = site.at("more");
    wt::add(&repo, &more, "more", "main").unwrap_err();
    assert!(!more.exists());
    drop(lets);
    assert!(!wt::is_dirty(&copy).unwrap());
}

/// An agent can write what it likes into its copy.
#[test]
fn only_the_copys_own_files_are_filled_in() {
    let site = Site::new();
    let repo = site.at("repo");
    site.typed(&repo, &["config", "filter.its.smudge", "tr a-z A-Z"]);
    fs::create_dir(repo.join("in")).unwrap();
    fs::write(repo.join(".gitattributes"), "* filter=its\n").unwrap();
    fs::write(repo.join("in/x.txt"), "one\n").unwrap();
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "more"]);
    let _lets = {
        let copy = site.at("copy");
        wt::add(&repo, &copy, "work", "main").unwrap();
        programs(&repo).unwrap()[0].let_run()
    };
    let (copy, outside) = (site.at("copy"), site.at("outside"));
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("x.txt"), "one\n").unwrap();
    fs::remove_dir_all(copy.join("in")).unwrap();
    std::os::unix::fs::symlink(&outside, copy.join("in")).unwrap();
    // As another repository, whose files are elsewhere.
    let its = fs::read(copy.join(".git")).unwrap();
    let theirs = site.repo("theirs");
    site.typed(
        &theirs,
        &["config", "core.worktree", outside.to_str().unwrap()],
    );
    fs::write(theirs.join(".git").join(RAW), "its").unwrap();
    fs::write(
        copy.join(".git"),
        format!("gitdir: {}/.git\n", theirs.display()),
    )
    .unwrap();
    fill_in(&repo, &copy).unwrap();
    assert_eq!(read(&copy.join("x.txt")), "one\n");
    fs::write(copy.join(".git"), its).unwrap();
    fill_in(&repo, &copy).unwrap();
    assert_eq!(read(&copy.join("x.txt")), "ONE\n");
    assert_eq!(read(&outside.join("x.txt")), "one\n");
}

#[test]
fn a_merge_from_a_folder_of_the_repository_looks_at_the_right_files() {
    let site = Site::new();
    let repo = site.at("repo");
    fs::create_dir(repo.join("in")).unwrap();
    fs::write(repo.join("in/x.txt"), "one\n").unwrap();
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "more"]);
    let merge = |name: &str| {
        let copy = site.at(name);
        wt::add(&repo, &copy, name, "main").unwrap();
        site.filter(&repo);
        write(&copy.join(name), "two\n");
        site.typed(&copy, &["add", name]);
        site.typed(&copy, &["commit", "-qm", "work"]);
        site.ran(&FILTERS);
        let done = wt::squash_merge(&repo.join("in"), &copy, name, "main", "work");
        assert_eq!(site.ran(&FILTERS), [""; 0]);
        done.map(drop)
    };
    let why = merge("x.txt").unwrap_err().to_string();
    assert!(why.contains("wasn't allowed"), "{why}");
    assert_eq!(read(&repo.join("x.txt")), "one\n");
    // Another file isn't held up.
    merge("a.txt").unwrap();
    assert_eq!(read(&repo.join("a.txt")), "two\n");
}

#[test]
fn what_the_person_set_for_themselves_goes_on() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let clean = site.marks("theirs", "tr a-z A-Z");
    site.typed(&repo, &["config", "--global", "filter.its.clean", &clean]);
    let cleans = || {
        write(&repo.join("x.txt"), "two\n");
        run(git_env(&repo, &env).args(["add", "x.txt"])).unwrap();
        let kept = run(git(&repo).args(["show", ":x.txt"])).unwrap();
        (kept, site.ran(&["theirs", "ours"]))
    };
    let theirs = ("TWO\n".to_owned(), vec!["theirs".to_owned()]);
    assert_eq!(cleans(), theirs);
    // The same once more in the repository is nothing to ask about.
    site.typed(&repo, &["config", "filter.its.clean", &clean]);
    assert_eq!(programs_as(&repo, &env).unwrap(), []);
    assert_eq!(cleans(), theirs);
    // Another in its place is, and until then the person's counts.
    let ours = site.marks("ours", "cat");
    site.typed(&repo, &["config", "filter.its.clean", &ours]);
    assert_eq!(programs_as(&repo, &env).unwrap().len(), 1);
    assert_eq!(cleans(), theirs);
}

#[test]
fn git_lfs_starts_nothing_that_the_repository_brings() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    for word in ["clean", "smudge", "process"] {
        let key = format!("filter.lfs.{word}");
        site.typed(&repo, &["config", "--global", &key, "git-lfs x"]);
    }
    site.typed(&repo, &["config", "lfs.https://a.test.access", "basic"]);
    assert_eq!(programs_as(&repo, &env).unwrap(), []);
    assert_eq!(left_out(&git_env(&repo, &env)), [""; 0]);
    for key in ["lfs.CustomTransfer.x.path", "lfs.extension.x.clean"] {
        site.typed(&repo, &["config", key, "x"]);
        assert_eq!(left_out(&git_env(&repo, &env)), ["lfs"], "{key}");
        assert_eq!(
            programs_as(&repo, &env).unwrap()[0].filter.as_deref(),
            Some("lfs")
        );
        site.typed(&repo, &["config", "--unset", key]);
    }
    // It would sign in through these.
    site.typed(&repo, &["config", "http.proxy", "http://localhost:1"]);
    assert_eq!(
        programs_as(&repo, &env).unwrap()[0].filter.as_deref(),
        Some("lfs")
    );
    site.typed(
        &repo,
        &["config", "--global", "http.proxy", "http://localhost:1"],
    );
    assert_eq!(programs_as(&repo, &env).unwrap(), []);
    // What it writes into every repository costs nothing more.
    let plain = site.repo("plain");
    let key = "lfs.repositoryformatversion";
    site.typed(&plain, &["config", key, "0"]);
    assert!(settings(&At::folder(&plain), &env).unwrap().is_none());
}

/// A file and a folder in each other's place.
#[test]
fn a_file_that_is_left_alone_isnt_written_over() {
    let site = Site::new();
    let repo = site.at("repo");
    site.filter(&repo);
    fs::write(repo.join(".gitattributes"), "*.env filter=its\n").unwrap();
    fs::write(repo.join("file"), "one\n").unwrap();
    fs::create_dir(repo.join("folder.env")).unwrap();
    fs::write(repo.join("folder.env/a"), "one\n").unwrap();
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "more"]);
    site.ran(&FILTERS);
    let commit = checkpoint(&repo, "refs/aere-agents/t/1", "one").unwrap();
    fs::remove_file(repo.join("file")).unwrap();
    fs::create_dir(repo.join("file")).unwrap();
    fs::write(repo.join("file/s.env"), "mine\n").unwrap();
    fs::remove_dir_all(repo.join("folder.env")).unwrap();
    fs::write(repo.join("folder.env"), "mine\n").unwrap();
    fs::write(repo.join("a.txt"), "two\n").unwrap();
    let stays = || {
        assert_eq!(read(&repo.join("file/s.env")), "mine\n");
        assert_eq!(read(&repo.join("folder.env")), "mine\n");
    };
    assert_eq!(restore_worktree(&repo, &commit).unwrap(), ["a.txt"]);
    stays();
    for path in ["file", "folder.env", "folder.env/a"] {
        let why = crate::discard_file(&repo, path).unwrap_err().to_string();
        assert!(why.contains("wasn't allowed"), "{why}");
    }
    stays();
    assert_eq!(site.ran(&FILTERS), [""; 0]);
}

#[test]
fn a_filter_is_found_wherever_it_is_set() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let found = |dir: &Path| {
        let mut names: Vec<_> = (programs_as(dir, &env).unwrap().into_iter())
            .filter_map(|its| its.filter)
            .collect();
        names.sort();
        write(&dir.join("x.txt"), "two\n");
        wt::is_dirty(dir).unwrap();
        checkpoint(dir, "refs/aere-agents/t/1", "one").unwrap();
        assert_eq!(site.ran(&["ours"]), [""; 0]);
        names
    };
    assert_eq!(found(&repo), [""; 0]);
    let ours = site.marks("ours", "cat");
    // In a file of its own, which the settings bring in.
    let more = site.at("more");
    fs::write(&more, "[filter \"a=b\"]\n\tclean = false\n").unwrap();
    site.typed(&repo, &["config", "include.path", more.to_str().unwrap()]);
    assert_eq!(found(&repo), ["a=b"]);
    // A name that no argument could say.
    fs::write(repo.join(".gitattributes"), "x.txt filter=a=b\n").unwrap();
    site.typed(&repo, &["config", "filter.a=b.clean", &ours]);
    assert_eq!(found(&repo), ["a=b"]);
    // For one worktree alone, and from a folder in it.
    let copy = site.at("copy");
    site.typed(&repo, &["config", "extensions.worktreeConfig", "true"]);
    wt::add(&repo, &copy, "work", "main").unwrap();
    site.typed(&copy, &["config", "--worktree", "filter.its.clean", &ours]);
    assert_eq!(found(&copy), ["a=b", "its"]);
    fs::create_dir(copy.join("in")).unwrap();
    assert_eq!(programs_as(&copy.join("in"), &env).unwrap().len(), 2);
}

#[test]
fn settings_that_only_hold_somewhere_are_found_there() {
    let site = Site::new();
    let repo = site.at("repo");
    let more = site.at("more");
    let smudge = site.marks("ours", "cat").replace('"', "\\\"");
    fs::write(
        &more,
        format!("[filter \"its\"]\n\tsmudge = \"{smudge}\"\n"),
    )
    .unwrap();
    for when in ["onbranch:work", "gitdir:**/worktrees/copy"] {
        let key = format!("includeIf.{when}.path");
        site.typed(&repo, &["config", &key, more.to_str().unwrap()]);
        let copy = site.at("copy");
        wt::add(&repo, &copy, "work", "main").unwrap();
        assert_eq!(programs(&copy).unwrap().len(), 1, "{when}");
        assert_eq!(site.ran(&["ours"]), [""; 0], "{when}");
        wt::remove(&repo, &copy, true).unwrap();
        site.typed(&repo, &["branch", "-qD", "work"]);
        site.typed(&repo, &["config", "--unset", &key]);
    }
}

/// Where git looks for the settings isn't always `.git`.
#[test]
fn a_folder_can_be_a_repository_by_itself() {
    let site = Site::new();
    let repo = site.at("repo");
    site.filter(&repo);
    let inner = repo.join("in");
    fs::create_dir(&inner).unwrap();
    fs::write(inner.join("commondir"), "../.git\n").unwrap();
    std::os::unix::fs::symlink("refs/heads/gone", inner.join("HEAD")).unwrap();
    let at = At::folder(&inner);
    assert!(files(&at, &HashMap::new()).is_none());
    assert_eq!(programs(&inner).unwrap().len(), 1);
}

#[test]
fn looking_for_repositories_inside_starts_nothing() {
    let site = Site::new();
    let repo = site.at("repo");
    site.repo("repo/in/inner");
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "inside"]);
    let monitor = site.at("monitor");
    program(&monitor, &site.marks("ours", "true"));
    let set = ["config", "core.fsmonitor", monitor.to_str().unwrap()];
    site.typed(&repo, &set);
    site.typed(&repo, &["update-index", "--fsmonitor"]);
    site.typed(&repo, &["status"]);
    assert_eq!(site.ran(&["ours"]), ["ours"]);
    let inside = inside(&At::folder(&repo), &HashMap::new()).unwrap();
    assert_eq!(inside.map(|all| all.len()), Some(1));
    wt::is_dirty(&repo).unwrap();
    checkpoint(&repo, "refs/aere-agents/t/1", "one").unwrap();
    crate::stage_file(&repo, "in/inner").unwrap();
    assert_eq!(site.ran(&["ours"]), [""; 0]);
}

#[test]
fn a_repository_inside_starts_nothing_either() {
    let site = Site::new();
    let repo = site.at("repo");
    let inner = site.repo("repo/in/inner");
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "inside"]);
    site.filter(&inner);
    let looks = |text: &str| {
        write(&inner.join("x.txt"), text);
        assert!(wt::is_dirty(&repo).unwrap());
        checkpoint(&repo, "refs/aere-agents/t/1", "one").unwrap();
        site.ran(&FILTERS)
    };
    assert_eq!(looks("two\n"), [""; 0]);
    // (It would have.)
    site.typed(&repo, &["add", "-A"]);
    assert_eq!(site.ran(&FILTERS), ["clean"]);

    // The one around it has one of that name, which may run.
    site.typed(&repo, &["config", "filter.its.clean", "tr a-z A-Z"]);
    let env = site.env();
    let _lets = programs_as(&repo, &env).unwrap()[0].let_run();
    write(&repo.join("x.txt"), "three\n");
    let commit = {
        site.typed(&inner, &["config", "--unset", "filter.its.smudge"]);
        assert_eq!(looks("four\n"), [""; 0]);
        checkpoint(&repo, "refs/aere-agents/t/2", "two").unwrap()
    };
    let kept = run(git(&repo).args(["show", &format!("{commit}:x.txt")])).unwrap();
    assert_eq!(kept, "THREE\n");
}

#[test]
fn work_that_only_another_program_can_merge_is_not_in_yet() {
    let site = Site::new();
    let repo = site.at("repo");
    fs::write(repo.join(".gitattributes"), "a.txt merge=its\n").unwrap();
    site.typed(&repo, &["commit", "-qam", "attributes"]);
    let merges = site.marks("ours", "exit 0");
    site.typed(&repo, &["config", "merge.its.driver", &merges]);
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    fs::write(copy.join("a.txt"), "theirs\n").unwrap();
    site.typed(&copy, &["commit", "-qam", "theirs"]);
    fs::write(repo.join("a.txt"), "ours\n").unwrap();
    site.typed(&repo, &["commit", "-qam", "ours"]);
    assert!(!wt::landed(&repo, "work", "main").unwrap());
    assert_eq!(site.ran(&["ours"]), [""; 0]);
}

#[test]
fn settings_that_cant_be_read_stop_git() {
    let site = Site::new();
    let repo = site.at("repo");
    fs::write(repo.join(".git/config.worktree"), b"x").unwrap();
    let config = repo.join(".git/config");
    let mut text = fs::read(&config).unwrap();
    text.extend(b"[filter \"\xff\"]\n\tclean = false\n");
    fs::write(config, text).unwrap();
    assert!(programs_as(&repo, &site.env()).is_err());
    assert!(run(git(&repo).args(["rev-parse", "HEAD"])).is_err());
}

#[test]
fn the_persons_environment_keeps_its_settings() {
    let site = Site::new();
    let mut env = site.env();
    env.extend(
        [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.nickname"),
            ("GIT_CONFIG_VALUE_0", "me"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned())),
    );
    let mut cmd = git_env(&site.at("repo"), &env);
    let all = run(cmd.args(["config", "--list"])).unwrap();
    assert!(all.contains("user.nickname=me") && all.contains("core.hookspath=/dev/null"));
}

/// A key of its own for one repository.
#[test]
fn a_repository_connects_in_its_own_way_after_a_yes() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let set = |key: &str, value: &str| {
        site.typed(&repo, &["config", key, value]);
    };
    set("remote.origin.url", "ssh://nobody@localhost:1/x");
    let fetch = || {
        let err = wt::fetch(&repo, "origin", "main", &env).unwrap_err();
        (err.is::<wt::NotAsSet>(), site.ran(&["ours", "theirs"]))
    };
    let theirs = site.marks("theirs", "exit 1");
    site.typed(&repo, &["config", "--global", "core.sshCommand", &theirs]);
    let theirs = |is_as_set: bool| (!is_as_set, vec!["theirs".to_owned()]);
    assert_eq!(fetch(), theirs(true));

    let ours = site.marks("ours", "exit 1");
    set("core.sshCommand", &ours);
    assert_eq!(fetch(), theirs(false));
    let [its] = &programs_as(&repo, &env).unwrap()[..] else {
        panic!()
    };
    assert_eq!(its.filter, None);
    let one = ("core.sshcommand".to_owned(), ours.clone());
    assert_eq!(its.settings, [one]);
    // (It may hold a password.)
    assert!(!its.print().contains("ours"), "{}", its.print());
    let lets = its.let_run();
    assert_eq!(fetch(), (false, vec!["ours".to_owned()]));

    // Another word is another question, and what nobody is asked about stays off.
    set("credential.helper", "x");
    assert_eq!(fetch(), theirs(false));
    site.typed(&repo, &["config", "--unset", "credential.helper"]);
    set("remote.origin.url", &format!("ext::sh -c \"{ours}\""));
    set("protocol.ext.allow", "always");
    assert_eq!(fetch(), (true, vec![]));
    drop(lets);
}

/// A repository can say that its files are in another folder. They aren't: the
/// person picked this one.
#[test]
fn a_repository_reaches_no_other_folder() {
    let site = Site::new();
    let repo = site.at("repo");
    let other = site.at("other");
    fs::create_dir_all(other.join("in")).unwrap();
    write(&other.join("key.txt"), "secret\n");
    write(&other.join("x.txt"), "theirs\n");
    fs::write(other.join(".gitattributes"), "x.txt filter=its\n").unwrap();
    site.filter(&repo);
    for own_file in [false, true] {
        let path = other.to_str().unwrap();
        if own_file {
            site.typed(&repo, &["config", "--unset", "core.worktree"]);
            site.typed(&repo, &["config", "extensions.worktreeConfig", "true"]);
            site.typed(&repo, &["config", "--worktree", "core.worktree", path]);
        } else {
            site.typed(&repo, &["config", "core.worktree", path]);
        }
        fs::create_dir_all(repo.join("in")).unwrap();
        for dir in [repo.clone(), repo.join("in")] {
            let commit = checkpoint(&dir, "refs/aere-agents/t/1", "one").unwrap();
            let files = run(git(&repo).args(["ls-tree", "-r", "--name-only", &commit])).unwrap();
            assert_eq!(files, ".gitattributes\na.txt\nx.txt\n");
            let diff = crate::diff_working_tree(&dir).unwrap();
            assert!(!diff.patch.contains("secret"), "{}", diff.patch);
            restore_worktree(&dir, "HEAD").unwrap();
            crate::stage_file(&dir, "x.txt").ok();
        }
        assert_eq!(read(&other.join("x.txt")), "theirs\n");
        assert_eq!(site.ran(&FILTERS), [""; 0]);
    }
    // Copies too, whichever says it.
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    let path = other.to_str().unwrap();
    site.typed(
        &repo,
        &[
            "-C",
            copy.to_str().unwrap(),
            "config",
            "--worktree",
            "core.worktree",
            path,
        ],
    );
    assert!(!wt::is_dirty(&copy).unwrap());
    write(&copy.join("x.txt"), "new\n");
    assert!(wt::is_dirty(&copy).unwrap());
    // Other programs as well.
    let envs: HashMap<_, _> = for_another(&repo, &HashMap::new()).unwrap().collect();
    let top = fs::canonicalize(&repo).unwrap();
    assert_eq!(envs["GIT_WORK_TREE"], top.as_os_str());
}

/// However it says it.
#[test]
fn no_way_to_say_it_leads_to_another_folder() {
    let site = Site::new();
    let repo = site.at("repo");
    let other = site.at("other");
    fs::create_dir(&other).unwrap();
    write(&other.join("key.txt"), "secret\n");
    let path = other.to_str().unwrap();
    let reaches_nothing = |dir: &Path| {
        let commit = checkpoint(dir, "refs/aere-agents/t/1", "one").unwrap();
        let files = run(git(dir).args(["ls-tree", "-r", "--name-only", &commit])).unwrap();
        assert!(!files.contains("key"), "{files}");
        assert!(files.contains("a.txt"), "{files}");
    };
    // git doesn't take it from a file that is brought in.
    let before = fs::read_to_string(repo.join(".git/config")).unwrap();
    fs::write(repo.join(".git/more"), "[core]\n\tworktree = ..\n").unwrap();
    let more = format!("{before}[core]\n\tworktree = {path}\n[include]\n\tpath = more\n");
    fs::write(repo.join(".git/config"), more).unwrap();
    reaches_nothing(&repo);
    // A folder that becomes another one.
    let link = site.at("link");
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    let to_link = format!("{before}[core]\n\tworktree = {}\n", link.display());
    fs::write(repo.join(".git/config"), to_link).unwrap();
    reaches_nothing(&repo);
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&other, &link).unwrap();
    reaches_nothing(&repo);
    // In a worktree another place counts to go on from.
    fs::write(repo.join(".git/config"), &before).unwrap();
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    site.typed(&repo, &["config", "extensions.worktreeConfig", "true"]);
    site.typed(&repo, &["config", "core.worktree", "../../copy"]);
    std::os::unix::fs::symlink(&other, repo.join(".git/copy")).unwrap();
    reaches_nothing(&copy);
    reaches_nothing(&repo);
}

/// git refuses one that is somebody else's: so do we, whatever it says.
#[test]
fn whom_a_repository_belongs_to_still_counts() {
    let site = Site::new();
    let repo = site.at("repo");
    site.typed(&repo, &["config", "core.worktree", "/nowhere"]);
    let is_dirty = || run(git(&repo).args(["status", "--porcelain"]));
    assert_eq!(is_dirty().unwrap(), "");
    // (As somebody else's: a test can't give a folder away.)
    let mut env = site.env();
    env.insert("GIT_TEST_ASSUME_DIFFERENT_OWNER".to_owned(), "1".to_owned());
    let err = run(git_env(&repo, &env).arg("status")).unwrap_err();
    assert!(err.to_string().contains("ownership"), "{err:#}");
}

/// Such a folder in the way is a repository to git only if it has more.
#[test]
fn a_submodule_works_below_a_folder_that_has_a_head() {
    let site = Site::new();
    fs::write(site.at("HEAD"), "x").unwrap();
    let repo = site.at("repo");
    let inner = site.repo("repo/in/inner");
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "inside"]);
    site.typed(&inner, &["config", "core.worktree", ".."]);
    for dir in [&repo, &inner] {
        assert!(!wt::is_dirty(dir).unwrap());
    }
}

/// What git takes for a folder of this computer.
#[test]
fn addresses_are_read_as_git_reads_them() {
    let here = [
        "/a",
        "../a",
        "a",
        "./a@bb:c",
        "file:",
        "FILE:///a",
        "C:\\a",
        "./a://b",
    ];
    let elsewhere = [
        "https://a.test/x",
        "me@a.test:x",
        "[::1]:x",
        "a.test:x",
        "ssh://a/x",
    ];
    assert_eq!(here.map(is_here), [true; 8]);
    assert_eq!(elsewhere.map(is_here), [false; 5]);
}

/// Looking at a repository that isn't all there fetches nothing.
#[test]
fn looking_at_the_settings_never_connects() {
    let site = Site::new();
    let repo = site.at("repo");
    site.typed(
        &repo,
        &["config", "core.sshCommand", &site.marks("ours", "exit 1")],
    );
    let cmd = At::folder(&repo).quiet(&HashMap::new());
    let run = |mut cmd: Command| {
        let _ = cmd
            .args(["fetch-pack", "ssh://localhost/x", "main"])
            .output();
        site.ran(&["ours"])
    };
    assert_eq!(run(cmd), [""; 0]);
    // (It would have.)
    assert_eq!(run(At::folder(&repo).plain(&HashMap::new())), ["ours"]);
}

/// In every submodule `core.worktree` says where it is anyway.
#[test]
fn a_submodule_is_where_it_says() {
    let site = Site::new();
    let repo = site.at("repo");
    let source = site.repo("source");
    let add = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "--quiet",
        "add",
    ];
    let source = source.to_str().unwrap();
    site.typed(&repo, &[&add[..], &[source, "in/sub"]].concat());
    site.typed(&repo, &["commit", "-qm", "sub"]);
    let sub = repo.join("in/sub");
    let set = site.typed(&sub, &["config", "core.worktree"]);
    assert!(set.starts_with(".."), "{set}");
    // (Where it came from isn't what this is about.)
    site.typed(&sub, &["config", "remote.origin.url", "https://a.test/x"]);
    let env = HashMap::new();
    assert!(settings(&At::folder(&sub), &env).unwrap().is_none());
    assert!(!wt::is_dirty(&repo).unwrap());
    write(&sub.join("x.txt"), "two\n");
    for dir in [&repo, &sub] {
        assert!(wt::is_dirty(dir).unwrap());
        checkpoint(dir, "refs/aere-agents/t/1", "one").unwrap();
    }
    let copy = site.at("copy");
    wt::add(&sub, &copy, "work", "main").unwrap();
    assert!(!wt::is_dirty(&copy).unwrap());

    // git looks into it by itself, and would follow this.
    site.filter(&sub);
    let other = site.repo("other");
    site.typed(&sub, &["config", "core.worktree", other.to_str().unwrap()]);
    write(&other.join("x.txt"), "two\n");
    assert!(wt::is_dirty(&repo).is_err());
    assert_eq!(site.ran(&FILTERS), [""; 0]);
}

/// Repositories inside are found where an index doesn't name them.
#[test]
fn a_repository_inside_cant_hide() {
    let site = Site::new();
    let repo = site.at("repo");
    let typed = |args: &[&str]| site.typed(&repo, args);
    fs::create_dir_all(repo.join("in")).unwrap();
    write(&repo.join("in/a.txt"), "one\n");
    typed(&["add", "-A"]);
    typed(&["commit", "-qm", "folder"]);
    let inner = site.repo("repo/in/inner");
    typed(&["checkout", "-qb", "with"]);
    typed(&["add", "-A"]);
    typed(&["commit", "-qm", "inside"]);
    // One entry for all that is in a folder, and then that comes to be in it.
    fs::rename(&inner, site.at("aside")).unwrap();
    typed(&["checkout", "-q", "main"]);
    let _ = fs::remove_dir(&inner);
    typed(&["sparse-checkout", "set", "--cone", "--sparse-index", "app"]);
    typed(&["read-tree", "-m", "-u", "with"]);
    fs::create_dir_all(repo.join("in")).unwrap();
    fs::rename(site.at("aside"), &inner).unwrap();
    site.filter(&inner);
    write(&inner.join("x.txt"), "two\n");
    let index = fs::read(repo.join(".git/index")).unwrap();
    assert!(!has(&index, b"\0\0\xe0\0"));
    assert!(!has_files_only(&index));
    let look = |dir: &Path| {
        let _ = wt::is_dirty(dir);
        let _ = checkpoint(dir, "refs/aere-agents/t/1", "one");
        let _ = add_all(dir, &HashMap::new());
        assert_eq!(site.ran(&FILTERS), [""; 0]);
    };
    look(&repo);
    // (It would have.)
    typed(&["add", "-A"]);
    assert_eq!(site.ran(&FILTERS), ["clean"]);
    // A `.git` that git passes over.
    write(&inner.join("x.txt"), "three\n");
    let app = repo.join("app");
    fs::create_dir_all(app.join(".git")).unwrap();
    fs::write(app.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    look(&app);
    for name in ["objects", "refs"] {
        fs::create_dir(app.join(".git").join(name)).unwrap();
    }
    for head in ["junk\n", "ref:\u{a0}refs/heads/main\n"] {
        fs::write(app.join(".git/HEAD"), head).unwrap();
        look(&app);
    }
}

#[test]
fn an_index_is_read_as_git_reads_it() {
    let site = Site::new();
    let repo = site.at("repo");
    let long = "a".repeat(100);
    for name in ["b", "bb", "classdir", "ä", &long] {
        fs::create_dir_all(repo.join(name).join(&long)).unwrap();
        for file in ["one", "sdir", "three.txt"] {
            write(&repo.join(name).join(file), file);
        }
        write(&repo.join(name).join(&long).join("a"), "deep");
        write(&repo.join(name).join(&long).join("ab"), "deep");
    }
    std::os::unix::fs::symlink("b", repo.join("link")).unwrap();
    program(&repo.join("run"), "true");
    let index = || fs::read(repo.join(".git/index")).unwrap();
    for version in ["2", "3", "4"] {
        site.typed(&repo, &["update-index", "--index-version", version]);
        site.typed(&repo, &["add", "-A"]);
        // (One that has more flags.)
        if version != "2" {
            write(&repo.join("new"), version);
            site.typed(&repo, &["add", "-N", "new"]);
        }
        site.typed(&repo, &["write-tree"]);
        let index = index();
        assert!(has_files_only(&index), "{version}");
        // Every mode that git takes for a repository, wherever it stands.
        let at = index
            .windows(4)
            .position(|w| w == [0, 0, 0x81, 0xa4])
            .unwrap();
        for mode in [0xe000_u32, 0xe001, 0x1_e000] {
            let mut index = index.clone();
            index[at..at + 4].copy_from_slice(&mode.to_be_bytes());
            assert!(!has_files_only(&index), "{version}");
        }
        // Another place to begin, inside of something that isn't looked at.
        let (all, id) = index.split_at(index.len() - 20);
        let hidden = |inside: &[u8]| [all, b"UNTR\0\0\0\x20", inside, id].concat();
        assert!(has_files_only(&hidden(&[7; 32])), "{version}");
        let mut elsewhere = [7; 32];
        elsewhere[..4].copy_from_slice(b"EOIE");
        assert!(!has_files_only(&hidden(&elsewhere)), "{version}");
        for end in [0, 11, 13, 100, index.len() - 1] {
            assert!(!has_files_only(&index[..end]), "{version}");
        }
        fs::remove_file(repo.join("new")).ok();
        site.typed(&repo, &["reset", "-q"]);
    }
}

#[test]
fn an_index_that_can_be_read_in_two_ways_is_left_to_git() {
    // One entry of the fourth version.
    let index = |flags: &[u8], less: &[u8], name: &[u8]| {
        let mode = [0, 0, 0x81, 0xa4];
        let head = [
            b"DIRC\0\0\0\x04\0\0\0\x01",
            [0; 24].as_slice(),
            &mode,
            &[0; 32],
        ];
        [&head.concat(), flags, less, name, b"\0", &[9; 20]].concat()
    };
    assert!(has_files_only(&index(&[0, 3], &[0], b"abc")));
    // Its name is longer than it says.
    assert!(!has_files_only(&index(&[0, 2], &[0], b"abc")));
    assert!(!has_files_only(&index(&[0, 4], &[0], b"abc")));
    // It isn't checked out, and is only to be added.
    assert!(has_files_only(&index(&[0x40, 3, 0x40, 0], &[0], b"abc")));
    assert!(has_files_only(&index(&[0x40, 3, 0x20, 0], &[0], b"abc")));
    // A number no computer has the room for.
    let most = [128, 254, 254, 254, 254, 254, 254, 254, 254, 127];
    assert!(!has_files_only(&index(&[0, 3], &most, b"abc")));
    assert!(!has_files_only(&index(&[0, 3], &[0xff; 30], b"abc")));
}

/// (Longer than a path can be on some systems.)
#[test]
fn a_name_can_be_longer_than_its_length_can_say() {
    let index = |version: u8, long: usize, mode: [u8; 4]| {
        let mut index = [b"DIRC\0\0\0".as_slice(), &[version], b"\0\0\0\x02"].concat();
        for (name, mode) in [("a".repeat(long), [0, 0, 0x81, 0xa4]), ("b".into(), mode)] {
            let start = index.len();
            index.extend([0; 24]);
            index.extend(mode);
            index.extend([0; 32]);
            let length = u16::try_from(name.len()).unwrap_or(u16::MAX).min(0xfff);
            index.extend(length.to_be_bytes());
            if version == 4 {
                // (As much of the name before it as there is.)
                let all = if start == 12 { 0 } else { long };
                if all > 0x7f {
                    let more = u8::try_from((all >> 7) - 1).unwrap();
                    index.push(0x80 | more);
                }
                index.push(u8::try_from(all & 0x7f).unwrap());
            }
            index.extend(name.as_bytes());
            index.push(0);
            while version != 4 && (index.len() - start) % 8 != 0 {
                index.push(0);
            }
        }
        index.extend([9; 20]);
        index
    };
    for version in [2, 4] {
        for long in [1, 100, 0xffe, 0xfff, 0x1000, 5000] {
            let file = [0, 0, 0x81, 0xa4];
            assert!(
                has_files_only(&index(version, long, file)),
                "{version} {long}"
            );
            let repository = [0, 0, 0xe0, 0];
            assert!(!has_files_only(&index(version, long, repository)));
        }
    }
}

/// git goes on without what it can't read, so nobody knows what is inside.
#[test]
fn a_folder_that_isnt_all_here_is_looked_into_by_nobody() {
    let site = Site::new();
    let repo = site.at("repo");
    fs::create_dir(repo.join("in")).unwrap();
    write(&repo.join("in/a.txt"), "one\n");
    site.typed(&repo, &["add", "-A"]);
    site.typed(&repo, &["commit", "-qm", "folder"]);
    let sparse = ["sparse-checkout", "set", "--cone", "--sparse-index", "app"];
    site.typed(&repo, &sparse);
    assert!(inside(&At::folder(&repo), &HashMap::new()).is_ok());
    let tree = site.typed(&repo, &["rev-parse", "HEAD:in"]);
    let (dir, file) = tree.trim().split_at(2);
    fs::remove_file(repo.join(".git/objects").join(dir).join(file)).unwrap();
    let err = inside(&At::folder(&repo), &HashMap::new()).unwrap_err();
    assert!(err.to_string().contains("--no-sparse-index"), "{err}");
}

/// A path that leads every program somewhere else.
#[cfg(target_os = "linux")]
#[test]
fn a_way_that_leads_git_elsewhere_is_left_to_git() {
    const HERE: &str = "/proc/self/cwd";
    let link = |to: String, at: PathBuf| {
        let _ = fs::remove_file(&at);
        std::os::unix::fs::symlink(to, at).unwrap();
    };
    let site = Site::new();
    let away = site.repo("away");
    site.filter(&away);
    let look = |repo: &Path| {
        assert_eq!(programs(repo).unwrap().len(), 1);
        write(&repo.join("x.txt"), "two\n");
        checkpoint(repo, "refs/aere-agents/t/1", "one").unwrap();
        assert_eq!(site.ran(&FILTERS), [""; 0]);
    };
    // The git folder, said in the file and as a link.
    let repo = site.repo("said");
    fs::rename(repo.join(".git"), repo.join("gd")).unwrap();
    fs::copy(away.join(".git/config"), repo.join("gd/config")).unwrap();
    write(&repo.join(".git"), &format!("gitdir: {HERE}/gd\n"));
    look(&repo);
    fs::remove_file(repo.join(".git")).unwrap();
    link(format!("{HERE}/gd"), repo.join(".git"));
    look(&repo);
    // The one it shares with others.
    let copy = site.at("copy");
    let repo = site.at("repo");
    site.filter(&repo);
    site.typed(&repo, &["worktree", "add", "-q", "../copy"]);
    link(repo.join(".git").display().to_string(), copy.join("gd"));
    site.ran(&FILTERS);
    let shared = repo.join(".git/worktrees/copy/commondir");
    write(&shared, &format!("{HERE}/gd\n"));
    look(&copy);
    // The settings.
    let repo = site.repo("linked");
    fs::copy(away.join(".git/config"), repo.join("cfg")).unwrap();
    link(format!("{HERE}/cfg"), repo.join(".git/config"));
    look(&repo);
    // The index: ours knows of nothing in it.
    let repo = site.repo("listed");
    site.repo("listed/inner");
    site.typed(&repo, &["add", "-A"]);
    fs::rename(repo.join(".git/index"), repo.join("list")).unwrap();
    link(format!("{HERE}/list"), repo.join(".git/index"));
    let git_dir = repo.join(".git");
    assert!(may_have_inside(&git_dir, &git_dir.join("index")));
    // Its folder of objects: what git takes instead may be further up.
    let repo = site.repo("around/in");
    let git_dir = repo.join(".git");
    assert!(is_repository(&git_dir));
    fs::rename(git_dir.join("objects"), repo.join("all")).unwrap();
    link(format!("{HERE}/all"), git_dir.join("objects"));
    assert!(!is_repository(&git_dir));
    // Where the files are.
    let repo = fs::canonicalize(&repo).unwrap();
    assert!(!leads_back(&repo.join(".git"), HERE, &repo));
    assert!(!leads_back(&repo.join(".git"), "x/../..", &repo));
    assert!(leads_back(&repo.join(".git"), "..", &repo));
    assert!(leads_back(
        &repo.join(".git"),
        repo.to_str().unwrap(),
        &repo
    ));
}

/// A link that leads to one place is the way some have it, and costs nothing.
#[test]
fn a_git_folder_can_be_somewhere_else() {
    let site = Site::new();
    for (name, by_link) in [("linked", true), ("said", false)] {
        let repo = fs::canonicalize(site.repo(name)).unwrap();
        let git = repo.join(".git");
        let away = repo.join("away");
        fs::rename(&git, &away).unwrap();
        fs::write(away.join("info/exclude"), "/away\n").unwrap();
        match by_link {
            true => std::os::unix::fs::symlink("away", &git).unwrap(),
            false => write(&git, "gitdir: away\n"),
        }
        let before = MADE.get();
        git_files(&repo, None);
        assert_eq!(MADE.get() - before, 1, "{name}");
        site.filter(&repo);
        assert_eq!(programs(&repo).unwrap().len(), 1, "{name}");
        write(&repo.join("x.txt"), "two\n");
        checkpoint(&repo, "refs/aere-agents/t/1", "one").unwrap();
        assert_eq!(site.ran(&FILTERS), [""; 0], "{name}");
        // A copy says which filters it was made without.
        fs::rename(away.join("objects"), repo.join("all")).unwrap();
        std::os::unix::fs::symlink("../all", away.join("objects")).unwrap();
        let copy = site.at(&format!("copy-{name}"));
        wt::add(&repo, &copy, "work", "main").unwrap();
        assert!(wt::is_dirty(&copy).is_ok_and(|is| !is), "{name}");
    }
}

/// Two of these can look like one.
#[test]
fn a_setting_that_isnt_text_is_refused_where_it_counts() {
    use std::io::Write as _;
    let site = Site::new();
    let refused = [
        &b"[core]\n\tworktree = w\xff\n"[..],
        b"[lfs \"customtransfer.\xff\"]\n\tpath = false\n",
        b"[url \"x\xff\"]\n\tinsteadOf = https://a.test/\n",
    ];
    let taken = [&b"[core]\n\texcludesFile = w\xff\n"[..]];
    let all = refused.map(|text| (text, true)).into_iter();
    for (at, (text, is_refused)) in all.chain(taken.map(|text| (text, false))).enumerate() {
        let repo = site.repo(&format!("repo{at}"));
        let config = repo.join(".git/config");
        let mut config = fs::File::options().append(true).open(config).unwrap();
        config.write_all(text).unwrap();
        // (So that git is asked.)
        config
            .write_all(b"[filter \"its\"]\n\tclean = cat\n")
            .unwrap();
        assert_eq!(programs(&repo).is_err(), is_refused, "{at}");
        assert_eq!(wt::is_dirty(&repo).is_err(), is_refused, "{at}");
    }
}

/// (git itself waits for the end of a pipe.)
#[test]
fn only_ordinary_files_are_read() {
    let site = Site::new();
    let pipe = site.at("pipe");
    run(Command::new("mkfifo").arg(&pipe)).unwrap();
    assert_eq!(text_of(&pipe, 100), None);
    assert_eq!(text_of(Path::new("/dev/zero"), 100), None);
    let link = site.at("link");
    std::os::unix::fs::symlink(site.at("none"), &link).unwrap();
    assert_eq!(text_of(&link, 100), None);
    let large = site.at("large");
    fs::File::create(&large).unwrap().set_len(100).unwrap();
    assert_eq!(text_of(&large, 99), None);
    assert_eq!(text_of(&large, 100), Some(Some(vec![0; 100])));
    assert_eq!(text_of(&site.at("none"), 100), Some(None));
}

/// With part of the files here, git can fold the others into their folder, and
/// takes the index's word for what is in that.
#[test]
fn files_that_arent_here_are_what_the_index_says() {
    let site = Site::new();
    let repo = site.at("repo");
    let git_dir = repo.join(".git");
    let id = |args: &[&str]| site.typed(&repo, args).trim().to_owned();
    let head = id(&["rev-parse", "HEAD"]);
    let blob = id(&["rev-parse", "HEAD:a.txt"]);
    let add = format!("160000,{head},in/inner");
    site.typed(&repo, &["update-index", "--add", "--cacheinfo", &add]);
    let top = id(&["write-tree"]);
    let folder = id(&["rev-parse", &format!("{top}:in")]);
    site.typed(&repo, &["sparse-checkout", "set", "--cone", "app"]);
    site.typed(&repo, &["config", "index.sparse", "true"]);
    let bytes = |id: &str| -> Vec<u8> {
        let pairs = id.as_bytes().chunks(2);
        let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
        pairs.map(byte).collect()
    };
    let mut index = b"DIRC\0\0\0\x03\0\0\0\x01".to_vec();
    index.extend([0; 24]);
    index.extend([0, 0, 0x81, 0xa4]);
    index.extend([0; 12]);
    index.extend(bytes(&blob));
    index.extend([0x40, 4, 0x40, 0]);
    index.extend(b"in/x");
    index.extend([0; 4]);
    while !(index.len() - 12).is_multiple_of(8) {
        index.push(0);
    }
    let mut kept = b"\x001 1\n".to_vec();
    kept.extend(bytes(&top));
    kept.extend(b"in\x001 0\n");
    kept.extend(bytes(&folder));
    index.extend(b"TREE");
    index.extend(u32::try_from(kept.len()).unwrap().to_be_bytes());
    index.extend(kept);
    index.extend([0; 20]);
    fs::write(git_dir.join("index"), &index).unwrap();
    assert!(has_files_only(&index));

    let list = ["ls-files", "--stage"];
    // (Seen with git 2.43: whoever types it is told of a repository, `in/inner`.)
    let ours = run(git_files(&repo, None).args(list)).unwrap();
    assert!(ours.starts_with("100644 "), "{ours}");
    // Nothing else was started for that.
    let before = MADE.get();
    git_files(&repo, None);
    assert_eq!(MADE.get() - before, 1);
}

/// git-lfs connects otherwise there, and no file has it.
#[test]
fn a_filter_that_no_file_has_costs_the_next_snapshot_nothing() {
    let site = Site::new();
    let repo = site.at("repo");
    let set = ["config", "filter.lfs.clean", "cat"];
    site.typed(&repo, &set);
    let snapshot = || crate::snapshot(&repo).unwrap().without;
    assert!(!left_out(&git_files(&repo, None)).is_empty());
    let kept = repo.join(".git").join(crate::KEPT_INDEX);
    assert_eq!(snapshot(), [""; 0]);
    assert!(kept.exists());
    write(&repo.join("new.bin"), "one\n");
    write(&repo.join(".gitattributes"), "*.bin filter=lfs\n");
    assert_eq!(snapshot(), ["lfs"]);
    assert!(!kept.exists());
}

/// A repository can have more than its remote to fetch from.
#[test]
fn nothing_of_this_computer_comes_along_with_a_fetch() {
    let site = Site::new();
    let repo = site.at("repo");
    let other = site.repo("other");
    let bundle = site.at("other.bundle");
    site.typed(
        &other,
        &["bundle", "create", "-q", bundle.to_str().unwrap(), "main"],
    );
    let env = site.env();
    // (The person said yes to the remote.)
    let remote = site.repo("remote");
    site.typed(
        &repo,
        &["config", "remote.origin.url", remote.to_str().unwrap()],
    );
    let uri = format!("file://{}", bundle.display());
    site.typed(&repo, &["config", "fetch.bundleURI", &uri]);
    let _lets = programs_as(&repo, &env).unwrap()[0].let_run();
    wt::fetch(&repo, "origin", "main", &env).unwrap();
    let refs = || site.typed(&repo, &["for-each-ref", "refs/bundles"]);
    assert_eq!(refs(), "");
    site.typed(&repo, &["fetch", "-q", "origin", "main"]);
    assert_ne!(refs(), "");

    // What is missing comes from where the name leads.
    let away = site.repo("away");
    let is_off = || {
        let cmd = git_env(&away, &env);
        let values: Vec<_> = cmd.get_envs().filter_map(|(_, value)| value).collect();
        values.iter().any(|value| *value == "protocol.file.allow")
    };
    site.typed(&away, &["config", "remote.lib.promisor", "true"]);
    assert!(is_off());
    let url = ["config", "remote.lib.url", "https://a.test/x"];
    site.typed(&away, &url);
    assert!(!is_off());
}

/// What git-lfs is given counts, not only its programs.
#[test]
fn a_yes_to_git_lfs_is_for_all_it_goes_by() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let set = |key: &str, value: &str| {
        site.typed(&repo, &["config", key, value]);
    };
    let lfs = || {
        let all = programs_as(&repo, &env).unwrap();
        let its = all
            .into_iter()
            .find(|its| its.filter.as_deref() == Some("lfs"));
        its.map(|its| its.settings.len())
    };
    // The person has the agent, the repository only says how it is started.
    site.typed(
        &repo,
        &["config", "--global", "lfs.customtransfer.a.path", "a"],
    );
    set("lfs.customtransfer.a.args", "b");
    assert_eq!(lfs(), Some(1));
    let lets = programs_as(&repo, &env).unwrap()[0].let_run();
    assert!(programs_as(&repo, &env).unwrap()[0].may_run());
    set("lfs.customtransfer.a.args", "c");
    assert!(!programs_as(&repo, &env).unwrap()[0].may_run());
    drop(lets);
    // How it connects, also where the filter is the repository's own.
    site.typed(&repo, &["config", "--unset", "lfs.customtransfer.a.args"]);
    set("filter.lfs.clean", "git-lfs clean -- %f");
    assert_eq!(lfs(), Some(1));
    set("http.proxy", "http://localhost:1");
    assert_eq!(lfs(), Some(2));
    set("lfs.storage", "/elsewhere");
    assert_eq!(lfs(), Some(3));

    assert!(!has_filtered_files(&repo, "lfs"));
    fs::write(repo.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
    assert!(!has_filtered_files(&repo, "lfs"));
    write(&repo.join("new.bin"), "1");
    assert!(has_filtered_files(&repo, "lfs"));
}

/// `gh` starts git by itself.
#[test]
fn another_programs_git_starts_nothing_either() {
    let site = Site::new();
    let repo = site.at("repo");
    let monitor = site.at("monitor");
    program(&monitor, &site.marks("ours", "true"));
    site.typed(
        &repo,
        &["config", "core.fsmonitor", monitor.to_str().unwrap()],
    );
    let look = |does: &str| {
        write(&repo.join("x.txt"), does);
        let mut cmd = At::folder(&repo).plain(&HashMap::new());
        cmd.envs(for_another(&repo, &HashMap::new()).unwrap());
        run(cmd.args(["add", "-A"])).unwrap();
        site.ran(&["ours", "clean"])
    };
    assert_eq!(look("one more\n"), [""; 0]);
    site.filter(&repo);
    assert_eq!(look("two\n"), [""; 0]);
    write(&repo.join("x.txt"), "three\n");
    site.typed(&repo, &["add", "-A"]);
    assert_eq!(site.ran(&["ours", "clean"]), ["ours", "clean"]);
}

/// How many gits it takes counts: they are most of what the engine waits for.
#[test]
fn what_a_repository_says_costs_no_more_gits() {
    let site = Site::new();
    let made = |repo: &Path| {
        // The first time it may take one more.
        for text in ["1\n", "2\n"] {
            write(&repo.join("a.txt"), text);
            crate::diff_working_tree(repo).unwrap();
        }
        let before = MADE.get();
        crate::diff_working_tree(repo).unwrap();
        wt::is_dirty(repo).unwrap();
        fill_in(repo, repo).unwrap();
        MADE.get() - before
    };
    let usual = made(&site.at("repo"));
    assert!(usual > 0);
    let sets = |name: &str, all: &[(&str, &str)]| {
        let repo = site.repo(name);
        for (key, value) in all {
            site.typed(&repo, &["config", key, value]);
        }
        repo
    };
    // Words that only look like something.
    let words = [
        ("branch.me/add-filter.description", "include"),
        ("remote.origin.url", "https://vcs.a.test/credential/hook"),
        ("http.postBuffer", "1000"),
        ("credential.username", "me"),
        ("core.worktree", ".."),
    ];
    let words = sets("words", &words);
    assert!((settings(&At::folder(&words), &HashMap::new()).unwrap()).is_none());
    assert_eq!(made(&words), usual);
    // What is known of the settings holds as long as they do.
    let connects = sets("connects", &[("core.sshCommand", "ssh -i x")]);
    assert_eq!(made(&connects), usual);
    let partial = [
        ("remote.origin.url", "https://a.test/x"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("extensions.partialClone", "origin"),
    ];
    assert_eq!(made(&sets("partial", &partial)), usual);
    let elsewhere = sets("elsewhere", &[("core.worktree", "/nowhere")]);
    assert_eq!(made(&elsewhere), usual);
    let filter = sets("filter", &[("filter.its.clean", "cat")]);
    let _lets = programs(&filter).unwrap()[0].let_run();
    assert_eq!(made(&filter), usual);
}

/// The person changes their settings while the engine runs.
#[test]
fn what_is_known_of_the_settings_is_never_old() {
    let site = Site::new();
    let repo = site.at("repo");
    let env = site.env();
    let ask = |key: &str| {
        let mut cmd = git_env(&repo, &env);
        run(cmd.args(["config", "--get", key])).unwrap_or_default()
    };
    let ssh = || ask("core.sshCommand").trim().to_owned();
    let global = |text: &str| fs::write(site.at("gitconfig"), text).unwrap();
    site.typed(&repo, &["config", "core.sshCommand", "ours"]);
    assert_eq!(ssh(), "ssh");
    global("[core]\n\tsshCommand = mine\n");
    assert_eq!(ssh(), "mine");
    // In a file that comes later, and then another in its place.
    global("[include]\n\tpath = more\n");
    assert_eq!(ssh(), "ssh");
    fs::write(site.at("more"), "[core]\n\tsshCommand = more\n").unwrap();
    assert_eq!(ssh(), "more");
    fs::write(site.at("more"), "[core]\n\tsshCommand = other\n").unwrap();
    assert_eq!(ssh(), "other");
    // By the branch.
    global("[includeIf \"onbranch:work\"]\n\tpath = more\n");
    assert_eq!(ssh(), "ssh");
    site.typed(&repo, &["checkout", "-qb", "work"]);
    assert_eq!(ssh(), "other");
    // A file of the repository's, which only git knows.
    let its = repo.join(".git/its");
    fs::write(&its, "[filter \"a\"]\n\tclean = cat\n").unwrap();
    site.typed(&repo, &["config", "include.path", "its"]);
    assert_eq!(ask("filter.a.clean"), "\n");
    fs::write(&its, "[filter \"b\"]\n\tclean = cat\n").unwrap();
    assert_eq!(ask("filter.b.clean"), "\n");
}

/// Until git takes a folder for a repository it says nothing of its settings.
#[test]
fn a_repository_that_is_none_for_a_moment_starts_nothing() {
    let site = Site::new();
    // (One around it, whose settings git takes meanwhile.)
    let around = site.repo("around");
    site.typed(&around, &["config", "core.sshCommand", "around"]);
    for (name, gone) in [("one", "HEAD"), ("two", "refs"), ("around/in", "objects")] {
        let repo = site.repo(name);
        site.filter(&repo);
        let its = ["its".to_owned()];
        let (gone, aside) = (repo.join(".git").join(gone), site.at("aside"));
        for _ in 0..2 {
            fs::rename(&gone, &aside).unwrap();
            let mut status = git_files(&repo, None);
            assert!(run(status.arg("status")).is_err(), "{name}");
            fs::rename(&aside, &gone).unwrap();
            write(&repo.join("x.txt"), "other\n");
            assert_eq!(left_out(&git_files(&repo, None)), its);
            crate::diff_working_tree(&repo).unwrap();
            assert_eq!(site.ran(&FILTERS), [""; 0], "{name}");
        }
    }

    // The other way round: the one around it counts as soon as it is gone.
    let empty = around.join("empty");
    site.repo("around/empty");
    site.typed(&empty, &["config", "filter.no.clean", "cat"]);
    let env = site.env();
    let ssh = |env: &HashMap<String, String>| {
        let mut cmd = git_env(&empty, env);
        run(cmd.args(["config", "--get", "core.sshCommand"])).ok()
    };
    assert_eq!(ssh(&env), None);
    fs::remove_file(empty.join(".git/HEAD")).unwrap();
    assert_eq!(ssh(&env), None);
    fs::remove_dir_all(empty.join(".git")).unwrap();
    assert_eq!(ssh(&env).as_deref(), Some("ssh\n"));
}

/// The person's own word on what may connect counts more than any setting.
#[test]
fn what_is_off_stays_off_whatever_the_environment_allows() {
    let site = Site::new();
    let repo = site.at("repo");
    let mut env = site.env();
    env.insert("GIT_ALLOW_PROTOCOL".to_owned(), "https:ssh:ext".to_owned());
    let allowed = || {
        let cmd = git_env(&repo, &env);
        let mut all = cmd.get_envs();
        let its = all.find_map(|(key, value)| value.filter(|_| key == "GIT_ALLOW_PROTOCOL"));
        its.unwrap().to_string_lossy().into_owned()
    };
    assert_eq!(allowed(), "https:ssh");
    // (It tells the person's helper where to keep a password.)
    site.typed(&repo, &["config", "credential.plaintextStorePath", "x"]);
    assert_eq!(allowed(), "ssh");
    let its = programs_as(&repo, &env).unwrap();
    assert_eq!(its[0].settings[0].0, "credential.plaintextstorepath");
}

#[test]
fn settings_are_read_as_git_reads_them() {
    let harmless = [
        "",
        "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = me@a.test:x\n",
        "[core]\n\tworktree = ../here\n[remote \"a\"]\n\turl=HTTPS://a.test/x\n",
        "\u{feff}[core]\r\n\teditor = vim # [filter \"x\"]\r\n; clean\r\n",
        "[branch \"a]\\\"b\"] merge = refs/heads/filter\n",
        "[lfs]\n\trepositoryformatversion = 0\n",
    ];
    for text in harmless {
        assert!(
            has_no_programs(text.as_bytes(), |to| to == "../here"),
            "{text}"
        );
    }
    let programs = [
        "[filter \"x\"]\n\tclean = y\n",
        "[FILTER.x]\nClean = y\n",
        "[core] sshCommand = y\n",
        "[core]\rsshCommand = y\n",
        "[user][ core ]\nsshCommand = y\n",
        "[user] [core] sshCommand = y\n",
        "[user \"]\"]\n[core]\n;\nsshCommand=y",
        "[includeIf \"onbranch:x\"]\npath = y\n",
        "[http \"https://a.test\"]\nproxy = y\n",
        "[core]\n\tworktree = ../there\n",
        "[core]\n\tworktree = \"../here\"\n",
        "[core]\n\tworktree\n",
        "[core]\n\tworktree = ../here\u{a0}\n",
        "[core]\n\tworktree = ../here\r\r\n",
        "[core]\n\tworktree = ../here\u{b}\n",
        "[remote \"a\"]\n\turl = a\0:x\n",
        "[remote \"a\"]\n\turl = ../a\n",
        "[remote \"a\"]\n\turl = \"https://a.test\"\n",
        "[url \"/a\"]\n\tinsteadOf = https://a.test\n",
        "[lfs \"customtransfer.a\"]\n\targs = y\n",
        // Still the value of `editor`, and then a setting of `core`.
        "[core]\neditor = a \\\n[user]\nsshCommand = y\n",
        "[core]\neditor = a \\\r\n[user]\nsshCommand = y\n",
        "[core\nsshCommand = y\n",
        "[user]\n\"\n",
    ];
    for text in programs {
        assert!(
            !has_no_programs(text.as_bytes(), |to| to == "../here"),
            "{text}"
        );
    }
}

/// One from before March 2021 hears no settings from its environment.
#[test]
fn an_old_git_starts_nothing_either() {
    let site = Site::new();
    let repo = site.at("repo");
    let mut env = site.env();
    let bin = site.at("bin");
    fs::create_dir(&bin).unwrap();
    let path = std::env::var("PATH").unwrap();
    let old = "unset GIT_CONFIG_COUNT\nexec git \"$@\"";
    program(&bin.join("git"), &format!("export PATH='{path}'\n{old}"));
    env.insert("PATH".into(), format!("{}:{path}", bin.display()));
    site.typed(&repo, &["config", "core.hooksPath", "/ours"]);
    site.typed(&repo, &["config", "core.fsmonitor", "ours"]);
    let said = |args: &[&str]| run(git_env(&repo, &env).args(args));
    let hooks = ["config", "--get", "core.hooksPath"];
    assert_eq!(said(&hooks).unwrap(), "/dev/null\n");
    let monitor = ["config", "--get", "core.fsmonitor"];
    assert_eq!(said(&monitor).unwrap(), "false\n");
    // What it couldn't be told about it says, and does nothing.
    site.filter(&repo);
    let why = said(&["add", "x.txt"]).unwrap_err().to_string();
    assert!(why.contains("this git is too old"), "{why}");
    assert_eq!(site.ran(&FILTERS), [""; 0]);
}

/// `ours` for a file whose own side always counts, as it is set up everywhere.
#[test]
fn a_merge_driver_that_starts_nothing_counts() {
    let site = Site::new();
    let repo = site.at("repo");
    fs::write(repo.join(".gitattributes"), "a.txt merge=ours\n").unwrap();
    site.typed(&repo, &["commit", "-qam", "attributes"]);
    site.typed(&repo, &["config", "merge.ours.driver", "true"]);
    let copy = site.at("copy");
    wt::add(&repo, &copy, "work", "main").unwrap();
    fs::write(copy.join("a.txt"), "theirs\n").unwrap();
    site.typed(&copy, &["commit", "-qam", "theirs"]);
    fs::write(repo.join("a.txt"), "ours\n").unwrap();
    site.typed(&repo, &["commit", "-qam", "ours"]);
    assert!(wt::landed(&repo, "work", "main").unwrap());
}
