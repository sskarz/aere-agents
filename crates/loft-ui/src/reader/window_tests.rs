// Changed for Aere Agents: new here.
//! The whole window as a screen reader gets it: everything that can be pressed has a name, a chat can be read, and what is new is told.

use super::*;
use crate::reader::{Opens, has_read, is_on, sees, words};
use gpui::accesskit::{self, Action, Live, Node, NodeId, Role, TreeUpdate};

/// All that is in the window, each with how it is called.
pub(super) struct Tree(TreeUpdate);

fn name(node: &Node) -> String {
    let name = node.label().or(node.value()).unwrap_or_default();
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Tree {
    fn all(&self) -> impl Iterator<Item = &(NodeId, Node)> {
        self.0.nodes.iter()
    }

    /// The names of all with this role.
    pub(super) fn of(&self, role: Role) -> Vec<String> {
        let all = self.all().filter(|(_, node)| node.role() == role);
        all.map(|(_, node)| name(node)).collect()
    }

    fn names(&self) -> Vec<String> {
        self.all().map(|(_, node)| name(node)).collect()
    }

    fn find(&self, called: &str) -> Option<&(NodeId, Node)> {
        self.all().find(|(_, node)| name(node) == called)
    }

    fn has(&self, called: &str) -> bool {
        self.find(called).is_some()
    }

    /// What can be pressed, typed in or turned, and has no name.
    fn nameless(&self) -> Vec<String> {
        let is_control = |node: &Node| {
            use Role::*;
            let controls = [
                Button,
                CheckBox,
                ComboBox,
                Link,
                MenuItem,
                MultilineTextInput,
                RadioButton,
                Slider,
                SpinButton,
                Switch,
                Tab,
                TextInput,
            ];
            node.supports_action(Action::Click) || controls.contains(&node.role())
        };
        // (What is typed in and what is turned is not pressed.)
        let is_pressed = |node: &Node| {
            use Role::*;
            let turned = [MultilineTextInput, TextInput, Slider, SpinButton];
            node.is_disabled()
                || turned.contains(&node.role())
                || node.supports_action(Action::Click)
        };
        let all = self.all().filter(|(_, node)| is_control(node));
        let is_named = |node: &Node| node.label().is_some_and(|l| !l.trim().is_empty());
        // (gpui-kit's date picker only has what is picked: it stands in a group that says what for, and takes the press.)
        let is_in_named = |id: &NodeId| {
            let mut around = self.all().filter(|(_, node)| node.children().contains(id));
            around.any(|(_, node)| node.role() == Role::Group && is_named(node) && is_pressed(node))
        };
        let all = all.filter(|(id, node)| {
            let is_held = node.role() == Role::ComboBox && is_in_named(id);
            !is_held && !(is_named(node) && is_pressed(node))
        });
        all.map(|(_, node)| format!("{:?} {:?} at {:?}", node.role(), name(node), node.bounds()))
            .collect()
    }

    /// What is told by itself now.
    pub(super) fn told(&self) -> Vec<(Live, String)> {
        let live = self
            .all()
            .filter_map(|(_, node)| Some((node.live()?, name(node))));
        live.filter(|(_, words)| !words.is_empty()).collect()
    }
}

impl Shown<'_> {
    pub(super) fn tree(&mut self) -> Tree {
        self.draws();
        Tree(self.reader().tree())
    }

    /// What has the keyboard, by its name.
    pub(crate) fn has_keys(&mut self) -> String {
        let tree = self.tree();
        let has_keys = tree.all().find(|(id, _)| *id == tree.0.focus);
        name(&has_keys.expect("something has the keyboard").1)
    }

    /// The reader presses it, with what a person's hand does after that.
    pub(super) fn reader_presses(&mut self, called: &str) {
        let tree = self.tree();
        let (target_node, _) = *tree.find(called).unwrap_or_else(|| panic!("no {called}"));
        self.reader().asks(accesskit::ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node,
            data: None,
        });
        self.draws();
    }
}

#[track_caller]
fn all_named(app: &mut Shown, page: &str) -> Tree {
    let tree = app.tree();
    let nameless = tree.nameless();
    assert!(nameless.is_empty(), "{page}: {}", nameless.join("\n"));
    tree
}

#[gpui::test]
fn a_chat_can_be_read(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 9);
    app.opens("chat");
    let tree = all_named(&mut app, "a chat");
    let words = tree.of(Role::Label);
    let place = |words_of: &str| {
        let at = words.iter().position(|it| it == words_of);
        at.unwrap_or_else(|| panic!("{words_of} isn't in {words:#?}"))
    };
    // In their order, and the person's own say so.
    assert!(place("You: Question 2") < place("Answer 2, with a word or two."));
    assert!(place("Answer 2, with a word or two.") < place("You: Question 3"));
    for control in ["New chat", "Settings", "Stop"] {
        assert!(tree.has(control), "{control}: {:#?}", tree.of(Role::Button));
    }
    assert_eq!(tree.of(Role::MultilineTextInput), ["Message"]);
}

/// Opened by its hook in a chat, and something that is there only then.
///
/// (Not a terminal: its library isn't everywhere these tests run.)
const PAGES: [(&str, &str); 11] = [
    ("details", "Show the folder"),
    ("history", "Try again"),
    ("models", "Ask for its models again"),
    ("palette", "Copy thread ID"),
    ("newproject", "Project name"),
    ("changes", "Changes: vs origin"),
    ("browser", "Reload"),
    ("device", "Another device"),
    ("file:/etc/hosts", "Close hosts"),
    ("automations:new", "Each run in a new worktree"),
    ("card:0", "Dismiss"),
];

#[gpui::test]
fn on_each_page_of_a_chat_what_can_be_pressed_has_a_name(cx: &mut TestAppContext) {
    let mut nameless = vec![];
    for (page, there) in PAGES {
        let mut app = Shown::listening(cx);
        app.cx.update(|_, cx| cx.set_reduce_motion(true));
        let project = json!({"id": "p", "name": "Garden", "root_path": "/", "created_at_ms": 0});
        app.store.update(app.cx, |store, _| {
            store.workspace.projects = vec![serde_json::from_value(project).unwrap()];
        });
        app.has_extras(true);
        app.gets("chat", 9);
        app.opens("chat");
        assert!(!app.tree().has(there), "{page}");
        let state = app.state("chat");
        app.view.update_in(app.cx, |view, window, cx| {
            view.apply_dev_tab(page, &state, window, cx);
            cx.notify();
        });
        app.draws();
        let tree = app.tree();
        assert!(tree.has(there), "{page}: {:#?}", tree.names());
        let found = tree.nameless();
        nameless.extend(found.into_iter().map(|it| format!("{page}: {it}")));
    }
    assert!(nameless.is_empty(), "{}", nameless.join("\n"));
}

#[gpui::test]
fn in_settings_what_can_be_pressed_has_a_name(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    let mut nameless = vec![];
    for section in crate::settings::Section::all() {
        app.settings(section);
        let tree = app.tree();
        nameless.extend(
            tree.nameless()
                .into_iter()
                .map(|it| format!("{section:?}: {it}")),
        );
    }
    assert!(nameless.is_empty(), "{}", nameless.join("\n"));
}

#[gpui::test]
fn on_a_projects_page_what_can_be_pressed_has_a_name(cx: &mut TestAppContext) {
    use super::project::{COORDINATOR, helper};
    use crate::panel::Tab;
    let mut app = Shown::listening(cx);
    app.has_project(9, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.gets_card(super::project::question());
    let mut nameless = vec![];
    for (tab, there) in [
        (Tab::Threads, "Filter threads"),
        (Tab::Context, "New thread"),
    ] {
        app.view.update_in(app.cx, |view, window, cx| {
            view.open_tab(tab.clone(), window, cx)
        });
        app.draws();
        app.waits(1_000);
        let tree = app.tree();
        assert!(tree.has(there), "{there}: {:?}", tree.names());
        nameless.extend(
            tree.nameless()
                .into_iter()
                .map(|it| format!("{tab:?}: {it}")),
        );
    }
    assert!(nameless.is_empty(), "{}", nameless.join("\n"));
}

/// What isn't drawn again because nothing in it changed is still there for a reader.
#[gpui::test]
fn a_projects_page_stays_there_when_something_else_changes(cx: &mut TestAppContext) {
    use super::project::{COORDINATOR, helper};
    use crate::panel::Tab;
    let mut app = Shown::listening(cx);
    app.has_project(9, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.view.update_in(app.cx, |view, window, cx| {
        view.open_tab(Tab::Threads, window, cx)
    });
    app.draws();
    app.waits(1_000);
    for _ in 0..3 {
        // (Not `draws`: it draws everything again.)
        app.view.update(app.cx, |_, cx| cx.notify());
        app.reader().draws();
        let tree = Tree(app.reader().tree());
        let is_there = tree.names().iter().any(|it| it.starts_with("Fix it, "));
        assert!(is_there, "{:?}", tree.names());
    }
}

/// The words told by themselves, those that wait for the person first.
fn told(app: &mut Shown) -> Vec<String> {
    let mut told = app.tree().told();
    told.sort_by_key(|(live, _)| *live != Live::Assertive);
    told.into_iter().map(|(_, words)| words).collect()
}

/// A window with an open chat whose agent asks this.
fn that_asks<'a>(cx: &'a mut TestAppContext, kind: &str, detail: Value) -> Shown<'a> {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.opens("chat");
    assert_eq!(told(&mut app), [""; 0]);
    app.asks_for("chat", "r1", kind, detail);
    app
}

#[gpui::test]
fn what_asks_is_told_at_once_and_has_its_answers(cx: &mut TestAppContext) {
    let plan = json!({"plan": "1. Look\n2. Mend"});
    let secret = json!({"name": "KEY", "why": "to sign in"});
    let kinds = [
        (
            "tool_approval",
            json!({"tool": "Bash", "input": {"command": "ls -l"}}),
            "Echo asks: ls -l",
            ["Allow", "Deny"],
        ),
        (
            "question",
            which(),
            "Echo asks: Which?",
            ["1. One", "2. Two"],
        ),
        (
            "plan",
            plan,
            "Echo made a plan",
            ["Approve", "Keep planning"],
        ),
        (
            "secret",
            secret,
            "Echo asks for a secret",
            ["Cancel", "Submit secret"],
        ),
    ];
    for (kind, detail, says, answers) in kinds {
        let mut app = that_asks(cx, kind, detail);
        let tree = all_named(&mut app, kind);
        let [(Live::Assertive, words)] = &tree.told()[..] else {
            panic!("{kind}: {:?}", tree.told())
        };
        assert!(words.starts_with(says), "{words}");
        for answer in answers {
            let buttons = tree.of(Role::Button);
            assert!(buttons.contains(&answer.into()), "{kind}: {buttons:?}");
        }
        app.hears("chat", "r1");
        assert_eq!(told(&mut app), [""; 0], "{kind} was answered");
    }
}

#[gpui::test]
fn a_reader_can_answer(cx: &mut TestAppContext) {
    let mut app = that_asks(cx, "tool_approval", json!({"command": "ls"}));
    // (Not in the moment it comes: that press was for something else.)
    app.reader_presses("Allow");
    assert_eq!(app.answered("chat"), 0);
    app.waits(1_000);
    app.reader_presses("Allow");
    assert_eq!(app.answered("chat"), 1);
}

#[gpui::test]
fn the_choice_the_keys_go_to_is_told(cx: &mut TestAppContext) {
    let mut app = that_asks(cx, "question", which());
    app.waits(1_000);
    for (key, says) in [
        ("down", "1. One"),
        ("down", "2. Two"),
        ("up", "1. One"),
        ("2", "2. Two"),
    ] {
        app.cx.simulate_keystrokes(key);
        assert_eq!(told(&mut app), ["Echo asks: Which?", says], "{key}");
    }
}

#[gpui::test]
fn an_answer_is_told_when_the_agent_is_done(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.opens("chat");
    app.writes("chat", 3);
    assert_eq!(told(&mut app), [""; 0]);
    app.ends("chat");
    let [(Live::Polite, words)] = &app.tree().told()[..] else {
        panic!("it says so once")
    };
    assert_eq!(
        words,
        "Echo: Answer 1, with a word or two. And a line. more more more"
    );
}

#[gpui::test]
fn another_chat_that_needs_the_person_is_told(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.gets("other", 3);
    app.opens("chat");
    app.hears_of("other", |thread| {
        thread.status = loft_protocol::ThreadStatus::WaitingApproval
    });
    assert_eq!(told(&mut app), ["other needs you"]);
}

#[gpui::test]
fn a_press_leaves_the_keyboard_where_it_is(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 9);
    app.opens("chat");
    app.reader_presses("Message");
    assert_eq!(app.has_keys(), "Message");
    app.reader_presses("Hide the sidebar");
    app.waits(1_000);
    assert!(!app.tree().has("Settings"));
    assert_eq!(app.has_keys(), "Message");
}

#[gpui::test]
fn messages_out_of_sight_are_a_press_away(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 60);
    app.opens("chat");
    let (first, later) = ("You: Question 0", "Later messages");
    assert!(!app.tree().has(first) && !app.tree().has(later));
    for _ in 0..30 {
        if app.tree().has(first) {
            break;
        }
        app.reader_presses("Earlier messages");
    }
    let tree = app.tree();
    assert!(tree.has(first) && tree.has(later));
    assert!(!tree.has("Earlier messages"), "that was the first");
}

#[gpui::test]
fn a_notice_in_the_corner_is_told_each_time(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.opens("chat");
    let mut before = String::new();
    for _ in 0..2 {
        app.store.update(app.cx, |store, cx| {
            store.toast_error("It is away".into(), cx)
        });
        let tree = app.tree();
        let live = tree.all().filter(|(_, node)| node.live().is_some());
        let said: Vec<_> = live.filter_map(|(_, node)| node.value()).collect();
        let said = said.into_iter().find(|it| it.trim() == "It is away");
        let said = said.expect("it is told").to_owned();
        // (A reader says what changed.)
        assert_ne!(said, before);
        before = said;
    }
}

/// It costs nothing while no reader is on: no words are made for it, and nothing more is drawn.
#[gpui::test]
fn without_a_reader_there_are_no_words_for_it(cx: &mut TestAppContext) {
    has_read();
    let mut app = Shown::new(cx);
    app.gets("chat", 9);
    app.opens("chat");
    app.asks("chat", "r1");
    app.cx.update(|window, _| {
        assert!(!is_on(window));
        sees(window);
    });
    let opens: Opens = std::sync::Arc::new(|_, _, _| {});
    assert!(words("a", None, "Words", opens).is_none());
    assert!(!has_read());
}

/// From the box to its choices, the sidebar, what is over the chat and the messages, and around.
#[gpui::test]
fn tab_goes_through_the_window_and_back(cx: &mut TestAppContext) {
    const WAY: [&str; 14] = [
        "Message",
        "Add files, images or folders",
        "Agent: Echo",
        "Model: Default model",
        "Stop",
        "Hide the sidebar",
        "Search",
        "New chat",
        "New project",
        "New chat with Cue",
        "Settings",
        "Automations",
        "Copy message",
        "Copy message",
    ];
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.opens("chat");
    app.reader_presses("Message");
    for next in WAY.iter().cycle().skip(1).take(WAY.len()) {
        app.cx.simulate_keystrokes("tab");
        assert_eq!(app.has_keys(), *next);
    }
    for before in WAY.iter().rev().take(WAY.len() - 1) {
        app.cx.simulate_keystrokes("shift-tab");
        assert_eq!(app.has_keys(), *before);
    }
}

/// The keyboard stays in the field of the command bar: the row that the arrow keys go to is told.
#[gpui::test]
fn the_row_the_keys_go_to_is_told(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("one", 1);
    app.gets("two", 1);
    app.opens("one");
    let (view, store) = (app.view.clone(), app.store.clone());
    (app.cx).update(|window, cx| crate::palette::open(view, &store, window, cx));
    let marked = |app: &mut Shown| {
        let tree = all_named(app, "the command bar");
        let mut on = tree
            .all()
            .filter(|(_, node)| node.is_selected() == Some(true));
        let (_, on) = on.next().expect("a row has the mark");
        assert!(told(app).contains(&name(on)), "{:?}", told(app));
        name(on)
    };
    app.draws();
    let first = marked(&mut app);
    app.cx.simulate_keystrokes("down");
    assert_ne!(marked(&mut app), first);
}

/// A menu opens for a reader too, and its rows are there.
#[gpui::test]
fn a_reader_opens_a_menu(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.opens("chat");
    app.reader_presses("Add files, images or folders");
    let tree = all_named(&mut app, "the menu of +");
    assert!(tree.has("Attach images"), "{:?}", tree.names());
}

/// Tab goes on from the head of a group among a project's threads, and comes back to where it began.
#[gpui::test]
fn tab_goes_through_a_projects_page(cx: &mut TestAppContext) {
    use super::project::{COORDINATOR, helper};
    let mut app = Shown::listening(cx);
    app.has_project(9, vec![helper(json!({}))]);
    app.opens(COORDINATOR);
    app.view.update_in(app.cx, |view, window, cx| {
        view.open_tab(crate::panel::Tab::Threads, window, cx)
    });
    app.draws();
    app.waits(1_000);
    app.reader_presses("Reply in Coordinator");
    let mut way = vec![];
    for _ in 0..60 {
        app.cx.simulate_keystrokes("tab");
        way.push(app.has_keys());
        if way.last().is_some_and(|it| it == "Reply in Coordinator") {
            break;
        }
    }
    let stops = |called: &str| way.iter().filter(|it| *it == called).count();
    for once in [
        "Filter threads",
        "Idle, 1",
        "Side panel",
        "Reply in Coordinator",
    ] {
        assert_eq!(stops(once), 1, "{once}: {way:?}");
    }
}

/// Tab stops once at the names of the pages; the arrows go through them.
#[gpui::test]
fn arrows_go_through_the_pages_of_settings(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.gets("chat", 3);
    app.settings(crate::settings::Section::General);
    app.cx.simulate_keystrokes("tab");
    assert_eq!(app.has_keys(), "General");
    for (key, page) in [
        ("down", "Appearance"),
        ("down", "Agents"),
        ("up", "Appearance"),
        ("up", "General"),
        ("up", "General"),
    ] {
        app.cx.simulate_keystrokes(key);
        assert_eq!(app.has_keys(), page);
    }
    app.cx.simulate_keystrokes("tab");
    assert_eq!(app.has_keys(), "Show all tools");
    app.cx.simulate_keystrokes("shift-tab");
    assert_eq!(app.has_keys(), "General");
}

/// What Tab went to is pressed with Return and with Space.
#[gpui::test]
fn return_and_space_press_what_has_the_keyboard(cx: &mut TestAppContext) {
    for key in ["enter", "space"] {
        let mut app = Shown::listening(cx);
        app.gets("chat", 3);
        app.opens("chat");
        app.reader_presses("Message");
        for _ in 0..11 {
            app.cx.simulate_keystrokes("tab");
        }
        assert_eq!(app.has_keys(), "Automations");
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        let down = gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        };
        app.cx.update(|window, cx| {
            window.dispatch_event(gpui::PlatformInput::KeyDown(down), cx);
            let up = gpui::KeyUpEvent { keystroke };
            window.dispatch_event(gpui::PlatformInput::KeyUp(up), cx);
        });
        let tree = app.tree();
        assert!(!tree.has("Message"), "{key}: {:?}", tree.names());
    }
}
