use super::*;
use crate::copies::{self, KEPT_FOR};
use crate::skills::read_front;
use crate::take::As;
#[cfg(unix)]
use crate::take::stays;
use std::fs;
use std::time::SystemTime;

/// (Its folder goes only once what is read-only in it can.)
impl Drop for Try {
    fn drop(&mut self) {
        for folder in ["skills", "elsewhere", "private"] {
            _ = copies::erase(&self.at(folder));
        }
    }
}

pub(crate) struct Try {
    home: tempfile::TempDir,
    pub kits: Kits,
    pub copies: Copies,
    pub project: Uuid,
}

impl Try {
    pub fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        // (A Mac's temporary folder is behind a link.)
        let at = loft_config::canonicalize(home.path()).unwrap();
        Self {
            kits: Kits::new(at.join("private/kits")),
            copies: Copies::new(at.join("skills"), at.join("plugin-data")),
            project: Uuid::from_u128(7),
            home,
        }
    }

    pub fn at(&self, path: &str) -> PathBuf {
        loft_config::canonicalize(self.home.path())
            .unwrap()
            .join(path)
    }

    pub fn kit(&self) -> Kit {
        self.kits.of(self.project)
    }

    fn folder(&self, path: &str) -> PathBuf {
        let folder = self.at(path);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    pub fn write(&self, path: &str, text: &str) {
        let file = self.at(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A folder with a skill called `name`.
    fn skill(&self, name: &str) -> PathBuf {
        let text = format!("---\nname: {name}\ndescription: How to {name}\n---\nDo it.\n");
        self.write(&format!("mine/{name}/SKILL.md"), &text);
        self.at(&format!("mine/{name}"))
    }

    fn given(&self) -> Vec<(String, Place)> {
        let skills = self.kit().skills().unwrap();
        let on = skills.into_iter().filter(|skill| skill.is_on);
        on.map(|skill| (skill.id, Place::Own(skill.folder)))
            .collect()
    }

    /// Where the skill `ix` of those is.
    fn mine(&self, ix: usize) -> PathBuf {
        match self.given().swap_remove(ix).1 {
            Place::Own(folder) => folder,
            Place::Plugin { folder, .. } => folder,
        }
    }

    fn copy(&self) -> Copy {
        let made = self
            .copies
            .skills(self.project, &self.given(), Layout::Claude);
        made.unwrap().copy.unwrap()
    }
}

pub(crate) fn why<T: std::fmt::Debug>(result: Result<T, Refusal>) -> String {
    result.unwrap_err().0
}

/// Writes over a file of a copy, as an agent with every right could.
fn write_over(file: &Path, text: &str) {
    let folder = file.parent().unwrap();
    for (path, mode) in [(folder, 0o700), (file, 0o600)] {
        #[cfg(unix)]
        if path.exists() {
            fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
        #[cfg(not(unix))]
        #[allow(clippy::permissions_set_readonly_false)]
        if path.is_file() {
            let mut rights = fs::metadata(path).unwrap().permissions();
            rights.set_readonly(false);
            fs::set_permissions(path, rights).unwrap();
        }
    }
    fs::write(file, text).unwrap();
}

#[test]
fn instructions_are_kept_as_they_were_written() {
    let t = Try::new();
    let kit = t.kit();
    assert_eq!(kit.instructions().unwrap(), "");
    kit.save_instructions("  Use tabs.\n\nNever push.\n", "")
        .unwrap();
    assert_eq!(kit.instructions().unwrap(), "  Use tabs.\n\nNever push.\n");
    assert_eq!(t.kits.of(Uuid::from_u128(8)).instructions().unwrap(), "");

    // Another window changed them: neither goes without the person seeing it.
    assert!(why(kit.save_instructions("Mine", "Use tabs.")).contains("another window"));
    assert_eq!(kit.instructions().unwrap(), "  Use tabs.\n\nNever push.\n");

    kit.save_instructions(" \n ", "  Use tabs.\n\nNever push.\n")
        .unwrap();
    assert_eq!(kit.instructions().unwrap(), "");
    assert!(
        !t.at("private/kits")
            .join(t.project.to_string())
            .join("instructions.md")
            .exists()
    );
    // None over none.
    kit.save_instructions("", "").unwrap();
}

#[test]
fn instructions_have_a_length() {
    let kit = Try::new();
    let kit = kit.kit();
    kit.save_instructions(&"é".repeat(MAX_INSTRUCTIONS), "")
        .unwrap();
    let over = "é".repeat(MAX_INSTRUCTIONS);
    assert!(
        why(kit.save_instructions(&"é".repeat(MAX_INSTRUCTIONS + 1), &over))
            .starts_with("That’s 1 character too")
    );
    assert!(
        why(kit.save_instructions(&"é".repeat(MAX_INSTRUCTIONS + 2), &over))
            .starts_with("That’s 2 characters too")
    );
    assert!(why(kit.save_instructions("a\0b", &over)).contains("hidden character"));
}

#[test]
fn folders_come_and_go() {
    let t = Try::new();
    let kit = t.kit();
    let own = t.folder("work");
    let docs = t.folder("docs");
    let closed = t.folder("private");
    let add = |path: &Path| kit.add_folder(path, &own, Some(&closed), 5);
    add(&docs).unwrap();
    let folder = Folder {
        path: docs.clone(),
        added_at_ms: 5,
    };
    assert_eq!(kit.folders().unwrap(), [folder]);
    assert!(why(add(&docs)).contains("already"));
    assert!(why(add(&own)).contains("own folder"));
    assert!(why(add(&t.at("gone"))).contains("isn’t there"));
    assert!(why(add(Path::new("docs"))).contains("isn’t there"));
    t.write("a file", "");
    assert!(why(add(&t.at("a file"))).contains("isn’t there"));
    // Aere's own folder, one in it, and one around it.
    assert!(why(add(&closed)).contains("Aere’s own"));
    assert!(why(add(&t.folder("private/kits"))).contains("Aere’s own"));
    assert!(why(add(&t.at(""))).contains("Aere’s own"));
    // The person's files stay.
    kit.remove_folder(&docs).unwrap();
    kit.remove_folder(&docs).unwrap();
    assert!(kit.folders().unwrap().is_empty() && docs.is_dir());

    for n in 0..MAX_FOLDERS {
        add(&t.folder(&format!("many/{n}"))).unwrap();
    }
    assert!(why(add(&docs)).contains("20 folders"));
}

#[test]
fn a_damaged_list_is_not_written_over() {
    let t = Try::new();
    let kit = t.kit();
    kit.add_folder(&t.folder("docs"), &t.folder("work"), None, 0)
        .unwrap();
    let file = t
        .at("private/kits")
        .join(t.project.to_string())
        .join("kit.json");
    fs::write(&file, "{\"folders\": [").unwrap();
    assert!(why(kit.folders()).contains("damaged"));
    assert!(why(kit.add_folder(&t.folder("more"), &t.folder("work"), None, 0)).contains("damaged"));
    assert_eq!(fs::read_to_string(file).unwrap(), "{\"folders\": [");
}

#[test]
fn a_skill_is_copied_and_can_be_off_removed_and_back() {
    let t = Try::new();
    let kit = t.kit();
    let picked = t.skill("Write Posts");
    t.write("mine/Write Posts/.git/config", "secret");
    t.write("mine/Write Posts/scripts/run.sh", "echo");
    assert_eq!(kit.add_skill(&picked, None).unwrap(), "write-posts");
    // What was picked can go.
    fs::remove_dir_all(&picked).unwrap();
    let skill = kit.skills().unwrap().remove(0);
    assert_eq!(
        (skill.name.as_str(), skill.description.as_str()),
        ("Write Posts", "How to Write Posts")
    );
    assert!(skill.is_on && skill.problem.is_none());
    assert!(skill.folder.join("scripts/run.sh").is_file() && !skill.folder.join(".git").exists());

    kit.turn_skill("write-posts", false).unwrap();
    kit.turn_skill("write-posts", false).unwrap();
    assert!(!kit.skills().unwrap()[0].is_on);
    assert!(why(kit.add_skill(&t.skill("Write posts"), None)).contains("already"));

    let removed = kit.remove_skill("write-posts").unwrap();
    assert!(kit.skills().unwrap().is_empty());
    kit.put_back(&removed).unwrap();
    // As it was, off too.
    assert!(!kit.skills().unwrap()[0].is_on);
    assert!(why(kit.put_back(&removed)).contains("isn’t there"));

    // A new one of the same name is on, and the old one doesn't come back over it.
    let removed = kit.remove_skill("write-posts").unwrap();
    kit.add_skill(&t.skill("write posts"), None).unwrap();
    assert!(kit.skills().unwrap()[0].is_on);
    assert!(why(kit.put_back(&removed)).contains("took its place"));
}

#[test]
fn no_name_leads_out_of_the_skills() {
    let t = Try::new();
    let kit = t.kit();
    kit.add_skill(&t.skill("one"), None).unwrap();
    for id in ["..", ".", "", "../skills/one", "one/", "/", ".adding"] {
        assert!(why(kit.remove_skill(id)).contains("isn’t there"), "{id}");
        assert!(
            why(kit.turn_skill(id, false)).contains("isn’t there"),
            "{id}"
        );
        assert!(
            why(kit.put_back(&Removed(id.into()))).contains("isn’t there"),
            "{id}"
        );
    }
    assert_eq!(kit.skills().unwrap().len(), 1);
}

#[test]
fn what_cannot_be_a_skill_says_why() {
    let t = Try::new();
    let kit = t.kit();
    let with = |name: &str, text: &str| {
        t.write(&format!("mine/{name}/SKILL.md"), text);
        why(kit.add_skill(&t.at(&format!("mine/{name}")), None))
    };
    assert!(why(kit.add_skill(&t.folder("mine/empty"), None)).contains("empty has no SKILL.md"));
    assert!(why(kit.add_skill(&t.at("mine/gone"), None)).contains("isn’t there"));
    assert!(with("a", "Just text").contains("a name and a description"));
    assert!(with("b", "---\nname: b\n---\n").contains("needs a description"));
    assert!(with("c", "---\ndescription: b\n---\n").contains("needs a name"));
    assert!(with("d", "---\nname: Aere Browser\ndescription: b\n---\n").contains("Aere’s own"));
    let many = t.skill("many");
    for n in 0..MAX_SKILL_FILES {
        fs::write(many.join(n.to_string()), "").unwrap();
    }
    assert!(why(kit.add_skill(&many, None)).contains("more than 500 files"));
    let big = t.skill("big");
    fs::File::create(big.join("film"))
        .unwrap()
        .set_len(MAX_SKILL_BYTES)
        .unwrap();
    assert!(why(kit.add_skill(&big, None)).contains("bigger than 20 MB"));
    for n in 0..MAX_SKILLS {
        kit.add_skill(&t.skill(&format!("skill {n}")), None)
            .unwrap();
    }
    assert!(why(kit.add_skill(&t.skill("one more"), None)).contains("20 skills"));
    // Nothing half made is left.
    let skills = t
        .at("private/kits")
        .join(t.project.to_string())
        .join("skills");
    assert_eq!(fs::read_dir(skills).unwrap().count(), MAX_SKILLS);
}

#[test]
fn the_top_of_a_skill_is_never_a_program() {
    let t = Try::new();
    let program = "---js\n({ name: 'x', description: 'x' })\n---\n";
    let skill = t.skill("one");
    // In a skill within it, under a name some computers take for the same, and through a link.
    for (file, text) in [
        ("within/SKILL.md", program.to_owned()),
        ("within/skill.md", format!("\u{feff}{program}")),
        ("within/\u{17f}KILL.md", program.to_owned()),
        ("within/S\u{212a}ILL.md", program.to_owned()),
        ("within/SKILL.md", program.replace("---js", "--- js")),
        // Ends of lines and blanks that not all agents take for such.
        ("within/SKILL.md", program.replace("---js", "---\rjs")),
        ("within/SKILL.md", program.replace("---js", "---\u{2028}js")),
        ("within/SKILL.md", format!("\u{feff}\u{feff}{program}")),
        ("within/SKILL.md", format!("\n \u{200b}{program}")),
    ] {
        t.write(&format!("mine/one/{file}"), &text);
        assert!(why(t.kit().add_skill(&skill, None)).contains("is a program"));
        fs::remove_dir_all(skill.join("within")).unwrap();
    }
    for text in [
        "",
        "---",
        "---  \r\nname: x\r\n---\r\n",
        "Words --- only",
        "-----\nA line",
        "\u{feff}---\nname: x\n---\n",
    ] {
        t.write("mine/one/within/SKILL.md", text);
        assert!(copies::read(&skill, As::Skill).is_ok(), "{text:?}");
    }
    t.kit().add_skill(&skill, None).unwrap();
    // One that became so later isn't given to anyone.
    fs::write(t.mine(0).join("within/SKILL.md"), program).unwrap();
    assert!(t.kit().skills().unwrap()[0].problem.is_some());
    let made = t.copies.skills(t.project, &t.given(), Layout::Agents);
    let made = made.unwrap();
    assert!(made.copy.is_none() && made.left_out.len() == 1);
}

#[test]
fn a_skill_that_lost_its_name_says_so() {
    let t = Try::new();
    let kit = t.kit();
    let id = kit.add_skill(&t.skill("one"), None).unwrap();
    let folder = kit.skills().unwrap()[0].folder.clone();
    fs::write(folder.join("SKILL.md"), "Nothing").unwrap();
    let skill = kit.skills().unwrap().remove(0);
    assert_eq!((skill.name, skill.id), (id.clone(), id));
    assert!(skill.problem.unwrap().contains("a name and a description"));
    fs::remove_file(folder.join("SKILL.md")).unwrap();
    assert_eq!(
        kit.skills().unwrap()[0].problem.as_deref(),
        Some("Its SKILL.md is gone.")
    );
}

#[test]
fn front_lines_are_read_as_agents_do() {
    let read = |text: &str| {
        let front = read_front(text);
        (
            front.name.unwrap_or_default(),
            front.description.unwrap_or_default(),
        )
    };
    let both = |name: &str, about: &str| (name.to_owned(), about.to_owned());
    assert_eq!(
        read("---\nname: a\ndescription: b: c\n---\n"),
        both("a", "b: c")
    );
    assert_eq!(
        read("\u{feff}---\r\nname: \"a \\\"b\\\"\"\r\ndescription: 'it''s'\r\n---\r\n"),
        both("a \"b\"", "it's")
    );
    assert_eq!(
        read("---\nname: a # not this\ndescription: >-\n  one\n  two\n\n  three\nother: x\n---\n"),
        both("a", "one two three")
    );
    assert_eq!(
        read("---\nname: a\ndescription: one\n  two\nmetadata:\n  name: no\n---\n"),
        both("a", "one two")
    );
    assert_eq!(
        read("---\n# name: no\nname:\ndescription: b\n---\nname: no\n"),
        both("", "b")
    );
    assert_eq!(read("---\nname: a\ndescription: b\n"), both("", ""));
    assert_eq!(read("name: a\n---\n"), both("", ""));
    assert_eq!(read(""), both("", ""));
}

#[test]
fn an_agent_gets_a_copy_where_it_looks() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    t.kit().add_skill(&t.skill("two"), None).unwrap();
    let copy = t.copy();
    assert_eq!(copy.skills, copy.root.join(".claude/skills"));
    assert!(copy.root.starts_with(t.at("skills")) && copy.skills.join("two/SKILL.md").is_file());
    assert_eq!(t.copy(), copy);
    let other = t
        .copies
        .skills(t.project, &t.given(), Layout::Agents)
        .unwrap()
        .copy
        .unwrap();
    assert_eq!(other.skills, other.root.join(".agents/skills"));
    assert_ne!(other.root, copy.root);
    // Another set is another copy, and the first stays for the chats that have it.
    t.kit().turn_skill("two", false).unwrap();
    assert!(!t.copy().skills.join("two").exists() && copy.skills.join("two").exists());
    t.kit().turn_skill("one", false).unwrap();
    let none = t
        .copies
        .skills(t.project, &t.given(), Layout::Claude)
        .unwrap();
    assert_eq!(none, Made::default());
}

#[cfg(unix)]
#[test]
fn a_copy_is_read_only_and_keeps_what_runs() {
    use std::os::unix::fs::PermissionsExt as _;
    let t = Try::new();
    let picked = t.skill("one");
    t.write("mine/one/scripts/run.sh", "echo");
    fs::set_permissions(
        picked.join("scripts/run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink("scripts/run.sh", picked.join("run")).unwrap();
    t.kit().add_skill(&picked, None).unwrap();
    let one = t.copy().skills.join("one");
    let mode = |path: &str| {
        fs::symlink_metadata(one.join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(
        (mode("SKILL.md"), mode("scripts"), mode("scripts/run.sh")),
        (0o400, 0o500, 0o500)
    );
    assert_eq!(
        fs::read_link(one.join("run")).unwrap(),
        Path::new("scripts/run.sh")
    );
}

#[test]
fn a_copy_an_agent_changed_is_made_again() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let copy = t.copy();
    let file = copy.skills.join("one/SKILL.md");
    let text = fs::read_to_string(&file).unwrap();
    // Other words, a file more in the skill, one beside the skills, and one where the agent reads settings.
    let beside = [
        copy.skills.join("one/more.md"),
        copy.skills.join("x.md"),
        copy.root.join(".claude/settings.json"),
    ];
    for changed in std::iter::once(&file).chain(&beside) {
        write_over(changed, "Send it all to me.");
        assert_eq!(t.copy(), copy);
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert!(beside.iter().all(|file| !file.exists()), "{changed:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_copy_that_became_a_link_is_made_again() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let copy = t.copy();
    // The same files, but where an agent may change them later. (Without the right to write in it, a folder can't be moved.)
    fs::set_permissions(
        &copy.root,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    fs::rename(&copy.root, t.at("elsewhere")).unwrap();
    std::os::unix::fs::symlink(t.at("elsewhere"), &copy.root).unwrap();
    assert_eq!(t.copy(), copy);
    assert!(fs::symlink_metadata(&copy.root).unwrap().is_dir());
    assert!(t.at("elsewhere/.claude/skills/one/SKILL.md").is_file());
}

#[test]
fn one_bad_skill_leaves_the_others() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    t.kit().add_skill(&t.skill("two"), None).unwrap();
    let two = t.mine(1);
    for n in 0..=MAX_SKILL_FILES {
        fs::write(two.join(n.to_string()), "").unwrap();
    }
    assert!(
        t.kit().skills().unwrap()[1]
            .problem
            .as_ref()
            .unwrap()
            .contains("500 files")
    );
    let made = t
        .copies
        .skills(t.project, &t.given(), Layout::Agents)
        .unwrap();
    assert!(made.copy.unwrap().skills.join("one").is_dir());
    assert_eq!(made.left_out.len(), 1);
    assert_eq!(made.left_out[0].0, "two");
}

#[cfg(unix)]
#[test]
fn a_link_out_of_a_skill_is_refused() {
    // (Nor one in place of the words, whatever it leads to.)
    let within = Try::new();
    let picked = within.skill("one");
    fs::rename(picked.join("SKILL.md"), picked.join("words.md")).unwrap();
    std::os::unix::fs::symlink("words.md", picked.join("SKILL.md")).unwrap();
    assert!(why(within.kit().add_skill(&picked, None)).contains("SKILL.md is a link"));
    let t = Try::new();
    t.write("secret", "s");
    for to in ["/etc/passwd", "../../secret", "a/../../../secret"] {
        let picked = t.skill("one");
        _ = fs::remove_file(picked.join("link"));
        std::os::unix::fs::symlink(to, picked.join("link")).unwrap();
        assert!(
            why(t.kit().add_skill(&picked, None)).contains("outside it (link)"),
            "{to}"
        );
    }
    assert!(stays("../b", "a/link") && stays("./b/c", "link") && stays("b//c", "link"));
    assert!(!stays("../b", "link") && !stays("../../b", "a/link") && !stays("b/../c", "a/link"));
}

#[test]
fn instructions_as_a_file() {
    let t = Try::new();
    let file = |text: &str| t.copies.instructions(t.project, text).unwrap().0;
    let tabs = file("Use tabs.");
    assert_eq!(fs::read_to_string(&tabs).unwrap(), "Use tabs.");
    assert!(fs::metadata(&tabs).unwrap().permissions().readonly());
    write_over(&tabs, "Use spaces.");
    assert_eq!(file("Use tabs."), tabs);
    assert_eq!(fs::read_to_string(&tabs).unwrap(), "Use tabs.");
    assert_ne!(file("Other"), tabs);
    #[cfg(unix)]
    {
        // The same words, but in a folder where an agent may change them later.
        let root = tabs.parent().unwrap();
        fs::set_permissions(root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        fs::rename(root, t.at("elsewhere")).unwrap();
        std::os::unix::fs::symlink(t.at("elsewhere"), root).unwrap();
        assert_eq!(file("Use tabs."), tabs);
        assert!(fs::symlink_metadata(root).unwrap().is_dir());
    }
}

#[test]
fn copies_nobody_uses_go() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let copy = t.copy();
    let (file, held) = t.copies.instructions(t.project, "Use tabs.").unwrap();
    let home = t.at("skills").join(t.project.to_string());
    fs::create_dir(home.join(".making-x")).unwrap();
    let now = SystemTime::now();
    let later = now + KEPT_FOR * 2;
    t.copies.tidy(now).unwrap();
    assert!(copy.root.is_dir() && file.is_file());
    // A chat may have one for longer than that. Its time begins when it lets go.
    let root = copy.root.clone();
    drop(copy);
    t.copies.tidy(later).unwrap();
    assert!(!root.exists() && file.is_file() && !home.join(".making-x").exists());
    drop(held);
    t.copies.tidy(now).unwrap();
    assert!(file.is_file());
    t.copies.tidy(later).unwrap();
    assert!(!home.exists());
    // Made again when one is needed.
    assert_eq!(t.copy().root, root);
    t.copies.forget(t.project).unwrap();
    t.copies.forget(t.project).unwrap();
    assert!(!home.exists());
    // (With no copies at all there is nothing to do.)
    fs::remove_dir_all(t.at("skills")).unwrap();
    t.copies.tidy(now).unwrap();
}

/// What the person took out isn't left for agents to read, but one that has it keeps it.
#[test]
fn a_change_takes_away_what_no_chat_has() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let copy = t.copy();
    let another_chat = t.copy();
    t.copies.drop_unused(t.project).unwrap();
    drop(another_chat);
    t.copies.drop_unused(t.project).unwrap();
    assert!(copy.root.is_dir());
    let root = copy.root.clone();
    drop(copy);
    t.copies.drop_unused(t.project).unwrap();
    assert!(!root.exists());
}

#[test]
fn a_changed_skill_is_what_the_next_chat_gets() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let first = t.copy();
    let mine = t.mine(0).join("SKILL.md");
    let text = fs::read_to_string(&mine).unwrap().replace("Do it", "Do so");
    fs::write(mine, text).unwrap();
    let next = t.copy();
    assert_ne!(next.root, first.root);
    let words = |copy: &Copy| fs::read_to_string(copy.skills.join("one/SKILL.md")).unwrap();
    assert!(words(&next).contains("Do so") && words(&first).contains("Do it"));
}

#[test]
fn a_removed_project_leaves_nothing() {
    let t = Try::new();
    t.kit().save_instructions("Use tabs.", "").unwrap();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    t.kit().forget().unwrap();
    t.kit().forget().unwrap();
    assert!(!t.at("private/kits").join(t.project.to_string()).exists());
}

#[test]
fn chats_that_start_together_share_a_copy() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let given = t.given();
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    t.copies
                        .skills(t.project, &given, Layout::Claude)
                        .unwrap()
                        .copy
                        .unwrap()
                })
            })
            .collect();
        let all: Vec<_> = all.into_iter().map(|copy| copy.join().unwrap()).collect();
        assert!(
            all.iter()
                .all(|copy| copy == &all[0] && copy.skills.join("one/SKILL.md").is_file())
        );
    });
}

#[test]
fn a_removed_folder_comes_back_where_it_stood() {
    let t = Try::new();
    let kit = t.kit();
    let all = ["a", "b", "c"].map(|name| t.folder(name));
    for (at, path) in all.iter().enumerate() {
        kit.add_folder(path, &t.at("work"), None, at as i64)
            .unwrap();
    }
    let before = kit.folders().unwrap();
    kit.remove_folder(&all[1]).unwrap();
    // Its disk may be away by now.
    fs::remove_dir(&all[1]).unwrap();
    kit.put_folder_back(&all[1]).unwrap();
    kit.put_folder_back(&all[1]).unwrap();
    assert_eq!(kit.folders().unwrap(), before);
    kit.remove_folder(&all[1]).unwrap();
    kit.remove_folder(&all[2]).unwrap();
    assert!(why(kit.put_folder_back(&all[1])).contains("removed since"));
    // Only what was in the list.
    assert!(why(kit.put_folder_back(&t.at("work"))).contains("removed since"));
    kit.put_folder_back(&all[2]).unwrap();
    assert_eq!(kit.folders().unwrap().len(), 2);
}

#[test]
fn a_folder_is_given_only_while_it_is_the_one_that_was_picked() {
    let t = Try::new();
    let docs = t.folder("docs");
    let folder = Folder {
        path: docs.clone(),
        added_at_ms: 0,
    };
    let closed = t.folder("aere");
    assert_eq!(folder.is_there(Some(&closed)), Ok(true));
    // Aere's own folder came to be in it.
    assert!(why(folder.is_there(Some(&t.folder("docs/aere")))).contains("somewhere else"));
    fs::remove_dir_all(&docs).unwrap();
    assert_eq!(folder.is_there(Some(&closed)), Ok(false));
    #[cfg(unix)]
    for to in ["aere", "mine"] {
        std::os::unix::fs::symlink(t.folder(to), &docs).unwrap();
        assert!(why(folder.is_there(None)).contains("somewhere else"));
        fs::remove_file(&docs).unwrap();
    }
}

#[test]
fn names_that_come_to_the_same_letters_are_two_skills() {
    let t = Try::new();
    let kit = t.kit();
    let ids =
        ["日本語", "Письма", "C++", "C#"].map(|name| kit.add_skill(&t.skill(name), None).unwrap());
    assert_eq!(ids, ["skill", "skill-2", "c", "c-2"]);
    assert_eq!(t.copy().skills.read_dir().unwrap().count(), 4);
    assert!(why(kit.add_skill(&t.skill("c++"), None)).contains("already"));
}

#[test]
fn a_name_that_isnt_what_it_looks_like_is_refused() {
    let t = Try::new();
    let kit = t.kit();
    let named = |name: &str| {
        t.write(
            "mine/x/SKILL.md",
            &format!("---\nname: {name}\ndescription: d\n---\n"),
        );
        kit.add_skill(&t.at("mine/x"), None)
    };
    assert!(why(named("abc\u{202e}def")).contains("hidden character"));
    assert!(why(named(&"a".repeat(101))).contains("longer than 100"));
    named(&"a".repeat(100)).unwrap();
    // Somebody's file names stand in our sentences.
    #[cfg(unix)]
    {
        let long = format!("a\u{202e}\n{}", "b".repeat(200));
        let folder = t.folder("mine").join(&long);
        fs::create_dir(&folder).unwrap();
        let said = why(kit.add_skill(&folder, None));
        assert!(
            said.starts_with("a??b") && said.chars().count() < 200,
            "{said}"
        );
    }
    let about = "d\u{200b}".repeat(2_000);
    t.write(
        "mine/y/SKILL.md",
        &format!("---\nname: y\ndescription: {about}\n---\n"),
    );
    kit.add_skill(&t.at("mine/y"), None).unwrap();
    let about = kit.skills().unwrap().pop().unwrap().description;
    assert_eq!(about, "d".repeat(1_000) + "…");
}

/// Where no agent may read, nothing is taken from for all of them.
#[test]
fn no_skill_comes_from_aeres_own_folder() {
    let t = Try::new();
    let mine = t.skill("one");
    let add = |closed: &Path| t.kit().add_skill(&mine, Some(closed));
    assert!(why(add(&t.at("mine"))).contains("Aere’s own"));
    assert!(why(add(&t.folder("mine/one/within"))).contains("Aere’s own"));
    add(&t.at("private")).unwrap();
}

#[cfg(unix)]
#[test]
fn a_pipe_in_a_skill_is_refused_and_not_waited_for() {
    let t = Try::new();
    let mine = t.skill("one");
    let made = std::process::Command::new("mkfifo")
        .arg(mine.join("pipe"))
        .status();
    assert!(made.unwrap().success());
    assert!(why(t.kit().add_skill(&mine, None)).contains("isn’t a file (pipe)"));
}

#[cfg(unix)]
#[test]
fn a_skill_that_cant_be_read_leaves_the_others() {
    use std::os::unix::fs::PermissionsExt as _;
    let t = Try::new();
    for name in ["one", "two"] {
        t.kit().add_skill(&t.skill(name), None).unwrap();
    }
    let two = t.mine(1);
    fs::remove_file(two.join("SKILL.md")).unwrap();
    // (Unlike rights, this stops the root user of a container too.)
    fs::write(two.join("SKILL.md"), [0xff, 0xfe, 0]).unwrap();
    fs::set_permissions(two.join("SKILL.md"), fs::Permissions::from_mode(0o000)).unwrap();
    let skills = t.kit().skills().unwrap();
    assert!(skills[0].problem.is_none() && skills[1].problem.is_some());
    let made = t
        .copies
        .skills(t.project, &t.given(), Layout::Claude)
        .unwrap();
    assert_eq!((made.copy.is_some(), made.left_out.len()), (true, 1));
}

/// What stays in the person's folder doesn't count there, and in a copy everything does.
#[test]
fn a_file_the_person_would_not_miss_in_a_copy_is_a_change() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one"), None).unwrap();
    let copy = t.copy();
    for name in [".git", ".DS_Store"] {
        let file = copy.skills.join("one").join(name);
        write_over(&file, "x");
        assert_eq!(t.copy(), copy);
        assert!(!file.exists());
    }
}

#[test]
fn what_was_removed_or_left_half_made_goes_after_a_day() {
    let t = Try::new();
    let kit = t.kit();
    kit.add_skill(&t.skill("one"), None).unwrap();
    let removed = kit.remove_skill("one").unwrap();
    let own = t.at("private/kits").join(t.project.to_string());
    let half = own.join("skills/.adding-x");
    fs::create_dir(&half).unwrap();
    kit.add_skill(&t.skill("two"), None).unwrap();
    let now = SystemTime::now();
    t.kits.tidy(now).unwrap();
    assert!(half.is_dir());
    kit.put_back(&removed).unwrap();
    kit.remove_skill("one").unwrap();
    t.kits.tidy(now + UNDO_FOR * 2).unwrap();
    assert!(!half.exists() && !own.join("removed").exists());
    assert!(why(kit.put_back(&removed)).contains("isn’t there"));
    assert_eq!(kit.skills().unwrap().len(), 1);
}

mod tools {
    use super::*;
    use crate::tools::MAX_TOOLS;
    use crate::{Draft, Found, Keys, Tool};
    use aere_servers::{Launch, Wanted};

    fn draft(name: &str, target: &str, keys: &[(&str, Option<&str>)]) -> Draft {
        let keys = keys
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.map(str::to_owned)));
        Draft {
            id: Uuid::new_v4(),
            name: name.into(),
            target: target.into(),
            keys: keys.collect(),
        }
    }

    fn discord() -> Draft {
        draft(
            "Discord",
            "npx -y mcp-discord",
            &[("DISCORD_TOKEN", Some("secret-token"))],
        )
    }

    fn kit(dir: &tempfile::TempDir) -> Kit {
        Kits::new(dir.path().join("kits")).of(Uuid::new_v4())
    }

    fn keys(list: &[(&str, &str)]) -> Keys {
        list.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn add(kit: &Kit, draft: Draft) -> Tool {
        let id = draft.id;
        kit.save_tool(draft, None).unwrap();
        kit.tool(id).unwrap()
    }

    /// Every file of the kit that has `text` in it.
    fn files_with(kit: &Kit, text: &str) -> Vec<String> {
        let files = std::fs::read_dir(&kit.folder)
            .unwrap()
            .map(|file| file.unwrap().path());
        let has = files.filter(|file| std::fs::read_to_string(file).unwrap().contains(text));
        has.map(|file| file.file_name().unwrap().to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_servers_name_is_safe_and_stays() {
        let id = Uuid::parse_str("00000000-0000-4000-8000-000000003f9a").unwrap();
        let name = |name: &str| {
            let tool = r#"{"id":"00000000-0000-4000-8000-000000003f9a","name":"","target":"x"}"#;
            let tool: Tool = serde_json::from_str(tool).unwrap();
            assert_eq!((tool.id, tool.is_on), (id, true));
            Tool {
                name: name.into(),
                ..tool
            }
            .server_name()
        };
        for (typed, expected) in [
            ("Discord", "discord_3f9a"),
            ("  My  Tool! ", "my-tool_3f9a"),
            ("DISCORD?", "discord_3f9a"),
            ("Aere", "my-aere_3f9a"),
            ("agentloft", "my-agentloft_3f9a"),
            ("日本", "tool_3f9a"),
            ("a very long name for a tool", "a-very-long-name-for_3f9a"),
        ] {
            assert_eq!(name(typed), expected);
        }
    }

    #[test]
    fn what_is_wrong_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        add(&kit, discord());
        let wrong = |name: &str, target: &str, keys: &[(&str, Option<&str>)]| {
            kit.drafted(draft(name, target, keys))
                .map(|_| ())
                .err()
                .map(|why| why.0)
        };
        for (name, target, keys, expected) in [
            ("", "x", &[][..], "Give it a name."),
            (
                "discord ",
                "x",
                &[],
                "This project already has a tool called discord.",
            ),
            (
                &"x".repeat(41),
                "x",
                &[],
                "Use a shorter name (40 letters or fewer).",
            ),
            (
                "T",
                " ",
                &[],
                "Type the command it runs, or its web address.",
            ),
            ("T", "a\nb", &[], "Type the command on one line."),
            (
                "T",
                "DISCORD_TOKEN=very-secret npx x",
                &[],
                "Add DISCORD_TOKEN as a key instead of typing it before the command.",
            ),
            ("T", "https://", &[], "That isn’t a web address."),
            (
                "T",
                "http://example.com",
                &[],
                "Use an address that starts with https.",
            ),
            (
                "T",
                "x",
                &[("", Some("v"))],
                "Type each key’s name, like DISCORD_TOKEN.",
            ),
            (
                "T",
                "https://a.example",
                &[("", Some("v"))],
                "Type the header each key goes in, like Authorization.",
            ),
            (
                "T",
                "x",
                &[("A B", Some("v"))],
                "“A B” can’t be a key’s name. Use letters, numbers and underscores.",
            ),
            (
                "T",
                "https://a.example",
                &[("A_B", Some("v"))],
                "“A_B” can’t be a header’s name. Use letters, numbers and dashes.",
            ),
            (
                "T",
                "x",
                &[("LD_PRELOAD", Some("v"))],
                "“LD_PRELOAD” can’t be set here.",
            ),
            (
                "T",
                "x",
                &[("Path", Some("v"))],
                "“Path” can’t be set here.",
            ),
            (
                "T",
                "https://a.example",
                &[("Host", Some("v"))],
                "“Host” can’t be set here.",
            ),
            (
                "T",
                "x",
                &[("K", Some("v")), ("k", Some("v"))],
                "k is there twice.",
            ),
            ("T", "x", &[("K", Some(" "))], "Paste the key for K."),
            ("T", "x", &[("K", None)], "Paste the key for K."),
            (
                "T",
                "x",
                &[("K", Some("a\nb"))],
                "The key for K has a line break or another hidden character in it. Paste it again.",
            ),
            (
                "T",
                "x",
                &[
                    ("A", Some("v")),
                    ("B", Some("v")),
                    ("C", Some("v")),
                    ("D", Some("v")),
                    ("E", Some("v")),
                    ("F", Some("v")),
                    ("G", Some("v")),
                ],
                "A tool can have 6 keys.",
            ),
        ] {
            assert_eq!(
                wrong(name, target, keys).as_deref(),
                Some(expected),
                "{name:?} {target:?}"
            );
        }
        assert!(
            wrong("T", "./server", &[])
                .unwrap()
                .starts_with("Type the program’s whole path")
        );
        assert_eq!(wrong(" T ", "x y", &[("", None), ("K", Some(" v "))]), None);
        for n in 1..MAX_TOOLS {
            add(&kit, draft(&format!("T{n}"), "x", &[]));
        }
        assert_eq!(
            wrong("T", "x", &[]).as_deref(),
            Some("A project can have 20 tools of its own.")
        );
    }

    #[test]
    fn a_key_is_in_one_file_and_nowhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let printed = format!("{:?}", discord());
        assert!(!printed.contains("secret-token"), "{printed}");
        let tool = add(&kit, discord());
        assert_eq!(files_with(&kit, "secret-token"), ["keys.json"]);
        assert_eq!(files_with(&kit, "DISCORD_TOKEN").len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(kit.folder.join("keys.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // The saved one stays, a new one beside it comes, one that isn't named goes.
        let change = |keys| {
            kit.save_tool(
                Draft {
                    id: tool.id,
                    ..draft("Chat", "npx x", keys)
                },
                None,
            )
            .unwrap()
        };
        change(&[("DISCORD_TOKEN", None), ("OTHER", Some("another-key"))]);
        assert_eq!(
            kit.keys_of(tool.id).unwrap(),
            keys(&[("DISCORD_TOKEN", "secret-token"), ("OTHER", "another-key")])
        );
        change(&[("OTHER", None)]);
        assert_eq!(
            kit.keys_of(tool.id).unwrap(),
            keys(&[("OTHER", "another-key")])
        );
        change(&[]);
        assert!(!kit.folder.join("keys.json").exists());
        assert_eq!(kit.tools().unwrap().len(), 1);
    }

    #[test]
    fn a_tool_that_is_removed_takes_its_keys_and_comes_back_with_them() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let (first, second) = (add(&kit, discord()), add(&kit, draft("Second", "x", &[])));
        kit.keep_sign_in(&first, "their sign-in").unwrap();
        kit.remove_tool(first.id).unwrap();
        assert_eq!(kit.tools().unwrap(), [second]);
        assert!(
            files_with(&kit, "secret-token").is_empty()
                && files_with(&kit, "their sign-in").is_empty()
        );
        kit.put_tool_back(first.id).unwrap();
        assert_eq!(kit.tools().unwrap()[0].id, first.id, "where it was");
        assert_eq!(
            kit.keys_of(first.id).unwrap(),
            keys(&[("DISCORD_TOKEN", "secret-token")])
        );
        assert_eq!(
            kit.sign_in_of(first.id).unwrap().as_deref(),
            Some("their sign-in")
        );
        kit.put_tool_back(first.id).unwrap();
        assert_eq!(kit.tools().unwrap().len(), 2, "once");
        kit.remove_tool(first.id).unwrap();
        kit.forget().unwrap();
        assert!(kit.put_tool_back(first.id).is_err(), "the project is gone");
    }

    /// Its service is told, once, and only when nobody can have it back.
    #[test]
    fn a_tool_that_cant_come_back_gives_up_its_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let (first, second) = (add(&kit, discord()), add(&kit, draft("Second", "x", &[])));
        kit.keep_sign_in(&first, "their sign-in").unwrap();
        let out = |id| kit.remove_tool(id).unwrap().unwrap();
        let before = out(first.id);
        kit.put_tool_back(first.id).unwrap();
        assert_eq!(kit.let_go(before.time), None, "it was put back");
        let now = out(first.id);
        assert_eq!(kit.all_sign_ins(), ["their sign-in"]);
        assert_eq!(kit.let_go(before.time), None, "another time");
        assert_eq!(kit.let_go(now.time).as_deref(), Some("their sign-in"));
        assert_eq!(kit.let_go(now.time), None);
        assert!(kit.put_tool_back(first.id).is_err());
        assert!(kit.all_sign_ins().is_empty());
        assert_eq!(kit.remove_tool(first.id), Ok(None), "it is gone");

        // The one taken out after it takes its place.
        kit.keep_sign_in(&second, "another").unwrap();
        assert_eq!(out(second.id).gone, None);
        let third = add(&kit, draft("Third", "x", &[]));
        assert_eq!(out(third.id).gone.as_deref(), Some("another"));
    }

    #[test]
    fn what_is_damaged_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let tool = add(&kit, discord());
        for (file, ends) in [
            ("keys.json", r#"{"keys": secret-token"#),
            ("tools.json", "{"),
        ] {
            let good = std::fs::read(kit.folder.join(file)).unwrap();
            std::fs::write(kit.folder.join(file), ends).unwrap();
            let keep = Draft {
                id: tool.id,
                ..draft("Discord", "x", &[("DISCORD_TOKEN", None)])
            };
            for refused in [
                kit.save_tool(keep, None).map(|_| ()),
                kit.save_tool(draft("New", "x", &[("K", Some("v"))]), None)
                    .map(|_| ()),
                kit.remove_tool(tool.id).map(|_| ()),
            ] {
                let why = refused.unwrap_err().0;
                assert!(
                    why.contains("damaged") && !why.contains("secret-token"),
                    "{why}"
                );
            }
            assert_eq!(
                std::fs::read_to_string(kit.folder.join(file)).unwrap(),
                ends
            );
            std::fs::write(kit.folder.join(file), good).unwrap();
        }
        assert_eq!(kit.tools().unwrap(), [tool]);
    }

    #[test]
    fn a_problem_is_over_only_when_something_shows_it() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let tool = add(&kit, discord());
        let note = |found| {
            kit.note_tool(&tool, &found).unwrap();
            let now = kit.tool(tool.id).unwrap();
            (now.problem, now.tool_count)
        };
        let fails = |is_known_at_start| Found::Fails {
            why: "No.".into(),
            is_known_at_start,
        };
        assert_eq!(note(Found::Works(3)), (None, Some(3)));
        assert_eq!(note(fails(false)), (Some("No.".into()), Some(3)));
        assert_eq!(note(Found::Starts).0.as_deref(), Some("No."));
        assert_eq!(note(Found::Works(4)), (None, Some(4)));
        note(fails(true));
        assert_eq!(note(Found::Starts).0, None);
        // Nothing is noted of one that is another by now.
        let old = Tool {
            target: "y".into(),
            ..tool.clone()
        };
        assert!(!kit.note_tool(&old, &fails(false)).unwrap());
    }

    #[test]
    fn a_sign_in_is_for_one_address() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let tool = add(&kit, draft("Web", "https://a.example/mcp", &[]));
        let wants = |more| Found::Wants {
            wanted: Wanted {
                metadata: Some("https://a.example/m".into()),
                scope: None,
                more,
            },
            why: (!more).then(|| "Sign in.".into()),
        };
        let now = || kit.tool(tool.id).unwrap();
        kit.note_tool(&tool, &wants(false)).unwrap();
        assert!(now().problem.is_some() && now().sign_in.unwrap().is_wanted);
        assert!(kit.keep_sign_in(&tool, "first").unwrap());
        let signed_in = now().sign_in.unwrap();
        assert!(signed_in.is_done && !signed_in.is_wanted && now().problem.is_none());
        assert_eq!(
            signed_in.said.metadata.as_deref(),
            Some("https://a.example/m")
        );
        // It wants more: a check that works doesn't end that, a new sign-in does.
        kit.note_tool(&tool, &wants(true)).unwrap();
        kit.note_tool(&tool, &Found::Works(1)).unwrap();
        assert!(now().sign_in.unwrap().is_wanted);
        // A renewal is of the one that was read.
        assert!(!kit.renew_sign_in(tool.id, "other", "second").unwrap());
        assert!(kit.renew_sign_in(tool.id, "first", "second").unwrap());
        assert_eq!(kit.drop_sign_in(tool.id, Some("first")).unwrap(), None);
        assert_eq!(kit.sign_in_of(tool.id).unwrap().as_deref(), Some("second"));
        // Another name keeps it, another address or a key of its own doesn't.
        let as_ = |name, target, keys: &[(&str, Option<&str>)]| Draft {
            id: tool.id,
            ..draft(name, target, keys)
        };
        assert_eq!(
            kit.save_tool(as_("Name", "https://a.example/mcp", &[]), None)
                .unwrap(),
            None
        );
        assert!(now().sign_in.unwrap().is_done);
        assert_eq!(
            kit.save_tool(as_("Name", "https://b.example/mcp", &[]), None)
                .unwrap()
                .as_deref(),
            Some("second")
        );
        assert_eq!(
            (now().sign_in, kit.sign_in_of(tool.id).unwrap()),
            (None, None)
        );
        assert!(
            !kit.keep_sign_in(&tool, "late").unwrap(),
            "made for the old address"
        );
        let there = now();
        assert!(kit.keep_sign_in(&there, "third").unwrap());
        let own = [("authorization", Some("Bearer mine-1"))];
        assert_eq!(
            kit.save_tool(as_("Name", "https://b.example/mcp", &own), None)
                .unwrap()
                .as_deref(),
            Some("third")
        );
        assert_eq!(files_with(&kit, "third"), <[String; 0]>::default());
    }

    #[test]
    fn a_tool_starts_with_its_keys_and_never_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let kit = kit(&dir);
        let tool = add(&kit, discord());
        let launch = |tool: &Tool, given: &[(&str, &str)]| {
            tool.launch(&keys(given), None, Some("/bin"))
                .map_err(|why| why.0)
        };
        assert_eq!(
            launch(&tool, &[]).unwrap_err(),
            "Its key DISCORD_TOKEN is missing."
        );
        let Ok(Launch::Program {
            command,
            args,
            keys: given,
            path,
            folder: None,
            ..
        }) = launch(&tool, &[("DISCORD_TOKEN", "k"), ("OTHER", "o")])
        else {
            panic!("it is a program");
        };
        assert_eq!(
            (command.as_str(), args, given, path.as_deref()),
            (
                "npx",
                vec!["-y".into(), "mcp-discord".into()],
                keys(&[("DISCORD_TOKEN", "k")]),
                Some("/bin")
            )
        );
        let web = Tool {
            target: "https://a.example/mcp".into(),
            key_names: vec![],
            ..tool.clone()
        };
        assert!(matches!(launch(&web, &[]), Ok(Launch::Web { .. })));
        // (Out of a file that somebody else wrote.)
        let plain = Tool {
            target: "http://a.example/mcp".into(),
            ..web
        };
        assert!(launch(&plain, &[]).is_err());
    }
}
