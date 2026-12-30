// Added for Aere Agents.
//! What the person's iPhone sees and changes of how a project is set up.
//! (Plugins: `market.rs`. Tools: `shared.rs`. The coordinator: `rules/deleted.rs`.)

use super::folders::repo;
use super::given::{ALL, Place};
use super::*;
use loft_protocol::project_kit::{Part, Setup, SetupChange};
use loft_protocol::{Allowed, ContextChange, Stamp, StampInk, StampShape};

impl Place {
    pub(super) async fn sets_up(&self, change: SetupChange) -> crate::CoreResult<()> {
        self.core.change_device_setup(&self.project, change).await
    }

    async fn setup(&self) -> Setup {
        self.core.device_setup(&self.project).await.unwrap()
    }

    /// Path, whether threads have their own copy, and whether it isn't there.
    async fn folders(&self) -> Vec<(String, bool, bool)> {
        let all = self.setup().await.folders.into_iter();
        all.map(|one| (one.folder.path, one.folder.own_copy, one.is_missing))
            .collect()
    }

    async fn says_no(&self, change: SetupChange) -> String {
        self.sets_up(change).await.unwrap_err().message
    }
}

#[tokio::test]
async fn folders_come_and_go_and_say_how_threads_work_in_them() {
    let place = Place::new(ALL).await;
    let (work, more, app) = (place.path("work"), place.path("more"), repo(&place, "app"));
    let add = |path: &String| SetupChange::AddFolder(path.clone());
    for path in [&app, &more, &app] {
        place.sets_up(add(path)).await.unwrap();
    }
    let all = |is_own| {
        vec![
            (work.clone(), false, false),
            (app.clone(), is_own, false),
            (more.clone(), false, false),
        ]
    };
    assert_eq!(place.folders().await, all(true));
    for on in [false, false, true] {
        let own = SetupChange::OwnCopy(app.clone(), on);
        place.sets_up(own).await.unwrap();
        assert_eq!(place.folders().await, all(on));
    }
    let own = |path: &str, on| place.says_no(SetupChange::OwnCopy(path.into(), on));
    assert_eq!(
        own(&more, true).await,
        "Only a git project can have a copy for each thread."
    );
    assert_eq!(
        own("/nowhere", true).await,
        "That folder isn\u{2019}t in the project any more."
    );

    // One that isn't there is said to be missing, and stays until it is taken out.
    std::fs::remove_dir_all(&more).unwrap();
    assert_eq!(place.folders().await[2], (more.clone(), false, true));
    for _ in 0..2 {
        let remove = SetupChange::RemoveFolder(more.clone());
        place.sets_up(remove).await.unwrap();
        assert_eq!(place.folders().await, all(true)[..2]);
    }
    // What Aere keeps for itself isn't given to agents from there either.
    let private = place.path("aere/private");
    std::fs::create_dir_all(&private).unwrap();
    place.says_no(add(&private)).await;
    assert_eq!(place.folders().await.len(), 2);
}

#[tokio::test]
async fn skills_what_is_allowed_and_the_icon() {
    let place = Place::new(ALL).await;
    let path = place.path("skills/letters");
    let there = place.gives(ContextChange::AddSkill { path }).await;
    let skill = Part::Skill(there.skills[0].id.clone());
    for is_on in [false, true] {
        let turn = SetupChange::Turn(skill.clone(), is_on);
        place.sets_up(turn).await.unwrap();
        assert_eq!(place.setup().await.context.skills[0].is_on, is_on);
    }
    for _ in 0..2 {
        let remove = SetupChange::Remove(skill.clone());
        place.sets_up(remove).await.unwrap();
        assert!(place.setup().await.context.skills.is_empty());
    }
    for part in [skill, Part::Tool("x".into()), Part::Plugin("../x".into())] {
        let gone = "The project doesn\u{2019}t have that any more.";
        assert_eq!(place.says_no(SetupChange::Turn(part, true)).await, gone);
    }

    for what in [Allowed::Edit, Allowed::Read] {
        (place.core).allow_here(&place.project, what, None).unwrap();
    }
    for _ in 0..2 {
        let ask = SetupChange::Disallow(Allowed::Edit);
        place.sets_up(ask).await.unwrap();
        assert_eq!(place.setup().await.allowed, [Allowed::Read]);
    }

    let stamp = Stamp {
        shape: StampShape::Star,
        ink: StampInk::ALL[2],
    };
    place.sets_up(SetupChange::Icon(stamp)).await.unwrap();
    let project = place.core.project(&place.project).unwrap();
    assert_eq!((project.stamp, project.icon), (stamp, None));
}

/// Nor is anything of the chats outside projects.
#[tokio::test]
async fn a_project_that_is_put_away_isnt_set_up() {
    let place = Place::new(ALL).await;
    place.core.archive_project(&place.project, true).unwrap();
    let chats = place.core.chats_place().unwrap();
    for project in [&place.project, &chats, &ProjectId("gone".into())] {
        assert!(place.core.device_setup(project).await.is_err());
        for change in [
            SetupChange::AddFolder(place.path("more")),
            SetupChange::Disallow(Allowed::Edit),
            SetupChange::NewCoordinator(ThreadId("x".into())),
        ] {
            let done = place.core.change_device_setup(project, change);
            assert!(done.await.is_err());
        }
    }
}
