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
    let commit = checkpoint(&repo, "refs/agentloft/t/1", "one").unwrap();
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
    assert!(why.to_string().contains("not allowed"), "{why}");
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
    assert_eq!((its.name.as_str(), its.settings.len()), ("its", 2));
    assert!(!its.may_run());

    // Nobody looks into such a file, or writes one.
    write(&file, "two\n");
    write(&repo.join("a.txt"), "two\n");
    write(&repo.join("new"), "two\n");
    fs::create_dir(repo.join("in")).unwrap();
    fs::write(repo.join("in/.gitattributes"), "* filter=its\n").unwrap();
    write(&repo.join("in/new"), "two\n");
    let commit = checkpoint(&repo, "refs/agentloft/t/1", "one").unwrap();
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
    let commit = checkpoint(&repo, "refs/agentloft/t/2", "two").unwrap();
    assert_eq!(kept(&commit), "THREE\n");
    write(&file, "four\n");
    restore_worktree(&repo, &commit).unwrap();
    assert_eq!(read(&file), "three\n");
    assert_eq!(site.ran(&FILTERS), FILTERS);

    // Another word is another filter.
    site.typed(&repo, &["config", "filter.its.required", "true"]);
    write(&file, "five\n");
    let commit = checkpoint(&repo, "refs/agentloft/t/3", "three").unwrap();
    assert_eq!(kept(&commit), "one\n");
    assert_eq!(site.ran(&FILTERS), [""; 0]);
    site.typed(&repo, &["config", "--unset", "filter.its.required"]);
    drop(lets);
    checkpoint(&repo, "refs/agentloft/t/4", "four").unwrap();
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
    let old = checkpoint(&copy, "refs/agentloft/t/1", "one").unwrap();

    let its = programs(&repo).unwrap().remove(0);
    let lets = its.let_run();
    // Until the files are right, it is as if it mightn't.
    let now = checkpoint(&copy, "refs/agentloft/t/2", "two").unwrap();
    assert!(crate::diff_stat(&copy, "main", &now).unwrap().is_empty());
    // (As the agent's own git has it: clean, but nobody else's work.)
    site.typed(&copy, &["add", "a.txt"]);
    fill_in(&repo, &copy).unwrap();
    assert_eq!(texts(), ["mine\n", "one\n", "two\n"]);
    let now = checkpoint(&copy, "refs/agentloft/t/3", "three").unwrap();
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
        assert_eq!(programs_as(&repo, &env).unwrap()[0].name, "lfs");
        site.typed(&repo, &["config", "--unset", key]);
    }
    // It would sign in through these.
    site.typed(&repo, &["config", "http.proxy", "http://localhost:1"]);
    assert_eq!(programs_as(&repo, &env).unwrap()[0].name, "lfs");
    site.typed(
        &repo,
        &["config", "--global", "http.proxy", "http://localhost:1"],
    );
    assert_eq!(programs_as(&repo, &env).unwrap(), []);
    // What it writes into every repository costs nothing more.
    let plain = site.repo("plain");
    let key = "lfs.repositoryformatversion";
    site.typed(&plain, &["config", key, "0"]);
    assert!(has_no_programs(&At::folder(&plain), &HashMap::new()));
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
    let commit = checkpoint(&repo, "refs/agentloft/t/1", "one").unwrap();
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
            .map(|its| its.name)
            .collect();
        names.sort();
        write(&dir.join("x.txt"), "two\n");
        wt::is_dirty(dir).unwrap();
        checkpoint(dir, "refs/agentloft/t/1", "one").unwrap();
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
    assert_eq!(
        inside(&At::folder(&repo), &HashMap::new()).unwrap().len(),
        1
    );
    wt::is_dirty(&repo).unwrap();
    checkpoint(&repo, "refs/agentloft/t/1", "one").unwrap();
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
        checkpoint(&repo, "refs/agentloft/t/1", "one").unwrap();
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
        checkpoint(&repo, "refs/agentloft/t/2", "two").unwrap()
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
