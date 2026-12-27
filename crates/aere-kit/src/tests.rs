use super::*;
use crate::copies::{KEPT_FOR, stays};
use crate::skills::read_front;
use std::fs;
use std::time::SystemTime;

struct Try {
    home: tempfile::TempDir,
    kits: Kits,
    copies: Copies,
    project: Uuid,
}

impl Try {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        // (A Mac's temporary folder is behind a link.)
        let at = loft_config::canonicalize(home.path()).unwrap();
        Self {
            kits: Kits::new(at.join("private/kits")),
            copies: Copies::new(at.join("skills")),
            project: Uuid::from_u128(7),
            home,
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        loft_config::canonicalize(self.home.path())
            .unwrap()
            .join(path)
    }

    fn kit(&self) -> Kit {
        self.kits.of(self.project)
    }

    fn folder(&self, path: &str) -> PathBuf {
        let folder = self.at(path);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn write(&self, path: &str, text: &str) {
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

    fn given(&self) -> Vec<(String, PathBuf)> {
        let skills = self.kit().skills().unwrap();
        let on = skills.into_iter().filter(|skill| skill.is_on);
        on.map(|skill| (skill.id, skill.folder)).collect()
    }

    fn copy(&self) -> Copy {
        let made = self
            .copies
            .skills(self.project, &self.given(), Layout::Claude);
        made.unwrap().copy.unwrap()
    }
}

fn why<T: std::fmt::Debug>(result: Result<T, Refusal>) -> String {
    result.unwrap_err().0
}

/// Writes over a file of a copy, as an agent with every right could.
fn write_over(file: &Path, text: &str) {
    let folder = file.parent().unwrap();
    for path in [folder, file] {
        #[cfg(unix)]
        if path.exists() {
            fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        }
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
    assert_eq!(kit.add_skill(&picked).unwrap(), "write-posts");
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
    assert!(why(kit.add_skill(&t.skill("Write posts"))).contains("already"));

    let removed = kit.remove_skill("write-posts").unwrap();
    assert!(kit.skills().unwrap().is_empty());
    kit.put_back(&removed).unwrap();
    // As it was, off too.
    assert!(!kit.skills().unwrap()[0].is_on);
    assert!(why(kit.put_back(&removed)).contains("isn’t there"));

    // A new one of the same name is on, and the old one doesn't come back over it.
    let removed = kit.remove_skill("write-posts").unwrap();
    kit.add_skill(&t.skill("write posts")).unwrap();
    assert!(kit.skills().unwrap()[0].is_on);
    assert!(why(kit.put_back(&removed)).contains("took its place"));
}

#[test]
fn no_name_leads_out_of_the_skills() {
    let t = Try::new();
    let kit = t.kit();
    kit.add_skill(&t.skill("one")).unwrap();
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
        why(kit.add_skill(&t.at(&format!("mine/{name}"))))
    };
    assert!(why(kit.add_skill(&t.folder("mine/empty"))).contains("empty has no SKILL.md"));
    assert!(why(kit.add_skill(&t.at("mine/gone"))).contains("isn’t there"));
    assert!(with("a", "Just text").contains("a name and a description"));
    assert!(with("b", "---\nname: b\n---\n").contains("needs a description"));
    assert!(with("c", "---\ndescription: b\n---\n").contains("needs a name"));
    assert!(with("d", "---\nname: Aere Browser\ndescription: b\n---\n").contains("Aere’s own"));
    let many = t.skill("many");
    for n in 0..MAX_SKILL_FILES {
        fs::write(many.join(n.to_string()), "").unwrap();
    }
    assert!(why(kit.add_skill(&many)).contains("more than 500 files"));
    let big = t.skill("big");
    fs::File::create(big.join("film"))
        .unwrap()
        .set_len(MAX_SKILL_BYTES)
        .unwrap();
    assert!(why(kit.add_skill(&big)).contains("bigger than 20 MB"));
    for n in 0..MAX_SKILLS {
        kit.add_skill(&t.skill(&format!("skill {n}"))).unwrap();
    }
    assert!(why(kit.add_skill(&t.skill("one more"))).contains("20 skills"));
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
        ("within/SKILL.md", program.replace("---js", "--- js")),
    ] {
        t.write(&format!("mine/one/{file}"), &text);
        assert!(why(t.kit().add_skill(&skill)).contains("is a program"));
        fs::remove_dir_all(skill.join("within")).unwrap();
    }
    #[cfg(unix)]
    {
        t.write("mine/one/within/notes.txt", program);
        std::os::unix::fs::symlink("notes.txt", skill.join("within/SKILL.md")).unwrap();
        assert!(why(t.kit().add_skill(&skill)).contains("is a program"));
        fs::remove_dir_all(skill.join("within")).unwrap();
    }
    for text in ["", "---", "---  \r\nname: x\r\n---\r\n", "Words --- only"] {
        t.write("mine/one/within/SKILL.md", text);
        assert!(
            copies::check(&skill, copies::Limits::SKILL).is_ok(),
            "{text:?}"
        );
    }
    t.kit().add_skill(&skill).unwrap();
    // One that became so later isn't given to anyone.
    fs::write(t.given()[0].1.join("within/SKILL.md"), program).unwrap();
    assert!(t.kit().skills().unwrap()[0].problem.is_some());
    let made = t.copies.skills(t.project, &t.given(), Layout::Agents);
    let made = made.unwrap();
    assert!(made.copy.is_none() && made.left_out.len() == 1);
}

#[test]
fn a_skill_that_lost_its_name_says_so() {
    let t = Try::new();
    let kit = t.kit();
    let id = kit.add_skill(&t.skill("one")).unwrap();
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
    t.kit().add_skill(&t.skill("one")).unwrap();
    t.kit().add_skill(&t.skill("two")).unwrap();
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
    t.kit().add_skill(&picked).unwrap();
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
    t.kit().add_skill(&t.skill("one")).unwrap();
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
    t.kit().add_skill(&t.skill("one")).unwrap();
    let copy = t.copy();
    // The same files, but where an agent may change them later.
    fs::rename(&copy.root, t.at("elsewhere")).unwrap();
    std::os::unix::fs::symlink(t.at("elsewhere"), &copy.root).unwrap();
    assert_eq!(t.copy(), copy);
    assert!(fs::symlink_metadata(&copy.root).unwrap().is_dir());
    assert!(t.at("elsewhere/.claude/skills/one/SKILL.md").is_file());
}

#[test]
fn one_bad_skill_leaves_the_others() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one")).unwrap();
    t.kit().add_skill(&t.skill("two")).unwrap();
    let two = t.given()[1].1.clone();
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
    let t = Try::new();
    t.write("secret", "s");
    for to in ["/etc/passwd", "../../secret", "a/../../../secret"] {
        let picked = t.skill("one");
        _ = fs::remove_file(picked.join("link"));
        std::os::unix::fs::symlink(to, picked.join("link")).unwrap();
        assert!(
            why(t.kit().add_skill(&picked)).contains("outside it (link)"),
            "{to}"
        );
    }
    assert!(stays("../b", "a/link") && stays("./b/c", "link") && stays("b//c", "link"));
    assert!(!stays("../b", "link") && !stays("../../b", "a/link") && !stays("b/../c", "a/link"));
}

#[test]
fn instructions_as_a_file() {
    let t = Try::new();
    let file = t.copies.instructions(t.project, "Use tabs.").unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "Use tabs.");
    write_over(&file, "Use spaces.");
    assert_eq!(t.copies.instructions(t.project, "Use tabs.").unwrap(), file);
    assert_eq!(fs::read_to_string(&file).unwrap(), "Use tabs.");
    assert_ne!(t.copies.instructions(t.project, "Other").unwrap(), file);
}

#[test]
fn copies_nobody_uses_go() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one")).unwrap();
    let (copy, file) = (
        t.copy(),
        t.copies.instructions(t.project, "Use tabs.").unwrap(),
    );
    let home = t.at("skills").join(t.project.to_string());
    fs::create_dir(home.join(".making-x")).unwrap();
    let now = SystemTime::now();
    t.copies.tidy(now).unwrap();
    assert!(copy.root.is_dir() && file.is_file());
    t.copies.tidy(now + KEPT_FOR * 2).unwrap();
    assert!(!home.exists());
    // Made again when one is needed.
    assert_eq!(t.copy(), copy);
    t.copies.forget(t.project).unwrap();
    t.copies.forget(t.project).unwrap();
    assert!(!home.exists());
    // (With no copies at all there is nothing to do.)
    fs::remove_dir_all(t.at("skills")).unwrap();
    t.copies.tidy(now).unwrap();
}

#[test]
fn a_removed_project_leaves_nothing() {
    let t = Try::new();
    t.kit().save_instructions("Use tabs.", "").unwrap();
    t.kit().add_skill(&t.skill("one")).unwrap();
    t.kit().forget().unwrap();
    t.kit().forget().unwrap();
    assert!(!t.at("private/kits").join(t.project.to_string()).exists());
}

#[test]
fn chats_that_start_together_share_a_copy() {
    let t = Try::new();
    t.kit().add_skill(&t.skill("one")).unwrap();
    let given = t.given();
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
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
