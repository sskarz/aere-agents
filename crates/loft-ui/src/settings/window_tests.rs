// Changed for Aere Agents: new here.
//! Settings as the person goes through them: the sidebar, search, Back, and closing the window with the keys.

use super::*;
use crate::settings::findable;

fn page(cx: &mut TestAppContext, section: Section) -> (Shown<'_>, Entity<SettingsView>) {
    let mut app = Shown::new(cx);
    let engine = app.has_engine();
    // (With an agent there is a mode for its new chats to start in.)
    app.finds(&engine, NONE.map(|(id, _)| (id, READY)));
    let view = app.settings(section);
    app.cx.simulate_resize(size(px(900.), px(640.)));
    app.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.focuses_section(window, cx));
    });
    app.draws();
    (app, view)
}

fn at(app: &mut Shown, view: &Entity<SettingsView>) -> Section {
    view.read_with(app.cx, |view, _| view.section)
}

fn presses(app: &mut Shown, keys: &str) {
    app.cx.simulate_keystrokes(keys);
    app.draws();
}

fn types(app: &mut Shown, words: &str) {
    app.cx.simulate_input(words);
    app.draws();
}

#[gpui::test]
fn the_sidebar_has_today_s_pages_and_more_the_rest(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    let listed = [
        "settings section About & Updates",
        "settings section General",
        "settings section Appearance",
        "settings section Shortcuts",
        "settings section AI Agents",
        "settings section Plugins & Skills",
        "settings section Your Machines",
        "settings section More",
    ];
    for name in listed {
        app.clicks(name);
        assert_eq!(
            format!("settings section {}", at(&mut app, &view).label()),
            name
        );
    }
    let rest = [
        "settings section Chats",
        "settings section Projects",
        "settings section Worktrees",
        "settings section Voice",
        "settings section Browser",
        "settings section Usage",
        "settings section Themes & Fonts",
        "settings section Web Access",
    ];
    for name in rest {
        assert!(app.sees(name), "{name}");
        app.clicks(name);
        assert_eq!(
            format!("settings section {}", at(&mut app, &view).label()),
            name
        );
        // (More is still the one that is chosen, and a way back.)
        app.clicks("settings section More");
    }
}

#[gpui::test]
fn the_arrows_go_from_page_to_page(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    presses(&mut app, "down down");
    assert_eq!(at(&mut app, &view), Section::Shortcuts);
    presses(&mut app, "up up up");
    assert_eq!(at(&mut app, &view), Section::About);
    presses(&mut app, "up");
    assert_eq!(at(&mut app, &view), Section::About);
}

/// They start agents' programs or let a machine ask: not for somebody who is on the way past them.
#[gpui::test]
fn the_arrows_pass_the_pages_that_begin_something(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_engine();
    let view = app.settings(Section::Shortcuts);
    app.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.focuses_section(window, cx));
    });
    app.draws();
    engine.borrow_mut().asked.clear();
    presses(&mut app, "down");
    app.waits(200);
    assert_eq!(at(&mut app, &view), Section::Shortcuts);
    presses(&mut app, "down down down");
    assert_eq!(at(&mut app, &view), Section::More);
    app.waits(1_000);
    assert_eq!(at(&mut app, &view), Section::More);
    assert!(engine.borrow().asked.is_empty());

    // Whoever stays there wants it.
    presses(&mut app, "up up up");
    assert_eq!(at(&mut app, &view), Section::More);
    app.waits(300);
    assert_eq!(at(&mut app, &view), Section::Agents);
    presses(&mut app, "down");
    presses(&mut app, "secondary-f");
    app.waits(1_000);
    assert_eq!(
        at(&mut app, &view),
        Section::Agents,
        "the search has the keys"
    );
}

#[gpui::test]
fn back_leads_where_the_person_was(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    assert!(!app.sees("settings page back"), "nowhere to go yet");
    app.clicks("settings section Appearance");
    app.clicks("settings section More");
    app.clicks("settings section Worktrees");
    app.clicks("settings page back");
    assert_eq!(at(&mut app, &view), Section::More);
    presses(&mut app, "secondary-[");
    assert_eq!(at(&mut app, &view), Section::Appearance);
    presses(&mut app, "secondary-[");
    assert_eq!(at(&mut app, &view), Section::General);
    presses(&mut app, "secondary-[");
    assert_eq!(at(&mut app, &view), Section::General);
    drop(app);

    // Opened from elsewhere, a page leads to the one it belongs to.
    let (mut app, view) = page(cx, Section::Voice);
    app.clicks("settings page back");
    assert_eq!(at(&mut app, &view), Section::More);
}

#[gpui::test]
fn search_goes_to_the_setting_itself(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    presses(&mut app, "secondary-f");
    types(&mut app, "resets");
    assert!(app.sees("settings hit Carry on when the limit resets"));
    assert!(
        !app.sees("settings section General"),
        "in place of the pages"
    );
    presses(&mut app, "enter");
    assert_eq!(at(&mut app, &view), Section::Threads);
    assert!(app.sees("found setting"));

    // What was found stays, to go on with.
    assert!(app.sees("settings hit Carry on when the limit resets"));
    presses(&mut app, "escape");
    assert!(app.sees("settings section General") && !app.sees("found setting"));

    types(&mut app, "zebra");
    assert!(app.sees("settings nothing found"));
    app.clicks("settings search clear");
    assert!(app.sees("settings section General"));
    types(&mut app, "text size");
    presses(&mut app, "down down");
    assert!(app.sees("settings hit Code text size"));
    presses(&mut app, "enter");
    // (A row is pressed when the key is let go.)
    let keystroke = gpui_kit::Keystroke::parse("enter").unwrap();
    app.cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    app.draws();
    assert_eq!(at(&mut app, &view), Section::Themes);
}

/// What search promises is there, and in sight.
#[gpui::test]
fn every_setting_is_where_search_goes(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    for it in findable() {
        // (These are for a page as a whole, or come only with the engine's answer.)
        let is_page = it.label == it.section.label();
        const LATER: [&str; 5] = [
            "Words to spell right",
            "Unload the model",
            "Stay reachable",
            "Start at login",
            crate::settings::machines::KEEP_AWAKE,
        ];
        if is_page || LATER.contains(&it.label) {
            continue;
        }
        app.cx.update(|window, cx| {
            view.update(cx, |view, cx| view.goes_to_findable(it, window, cx));
        });
        app.draws();
        app.draws();
        let bounds = app.cx.debug_bounds("found setting");
        let bounds = bounds.unwrap_or_else(|| panic!("{} › {}", it.section.label(), it.label));
        let (top, bottom) = (bounds.origin.y, bounds.origin.y + bounds.size.height);
        assert!(
            top >= px(50.) && (bottom <= px(640.) || bounds.size.height > px(500.)),
            "{} is out of sight: {bounds:?}",
            it.label
        );
    }
}

/// Kiro is under More as long as it isn't there.
#[gpui::test]
fn every_agent_is_where_search_goes(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    for (_, name) in crate::settings::agents() {
        presses(&mut app, "secondary-f secondary-a");
        types(&mut app, name);
        presses(&mut app, "enter");
        assert_eq!(at(&mut app, &view), Section::Agents);
        app.draws();
        let bounds = app.cx.debug_bounds("found setting").expect(name);
        assert!(
            bounds.top() >= px(50.) && bounds.bottom() <= px(640.),
            "{name}: {bounds:?}"
        );
    }
}

/// The report comes above what was looked for. The page goes there then, and not again.
#[gpui::test]
fn a_setting_under_what_comes_late_is_in_sight(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    let hears = |app: &mut Shown, report| {
        view.update(app.cx, |view, cx| view.hears_of_usage(report, cx));
        app.draws();
        app.draws();
    };
    hears(&mut app, None);
    presses(&mut app, "secondary-f");
    types(&mut app, "plan limits");
    presses(&mut app, "enter");
    assert_eq!(at(&mut app, &view), Section::Usage);
    assert!(!app.sees("found setting"), "it isn't where it will be");

    hears(&mut app, Some(json!({})));
    let top = |app: &mut Shown| app.cx.debug_bounds("found setting").unwrap().origin.y;
    let there = top(&mut app);
    assert!(there > px(50.) && there < px(620.), "{there:?}");

    // More comes above it: the page follows.
    let of = |count: usize| {
        let row = |n: usize| json!({"model": n.to_string(), "tokens": 1, "turns": 1});
        Some(json!({"models": (0..count).map(row).collect::<Vec<_>>()}))
    };
    hears(&mut app, of(40));
    let there = top(&mut app);
    assert!(there > px(50.) && there < px(620.), "{there:?}");

    let wheel = gpui_kit::ScrollEvent {
        position: gpui_kit::point(px(600.), px(400.)),
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(90.))),
        ..Default::default()
    };
    app.cx.simulate_event(wheel);
    app.draws();
    let scrolled = top(&mut app);
    assert!(scrolled > there);
    hears(&mut app, of(80));
    let pushed = top(&mut app);
    assert!(
        pushed > px(640.),
        "it stays where the person went: {pushed:?}"
    );
}

/// Else every letter would be taken for the shortcut.
#[gpui::test]
fn search_ends_the_wait_for_a_shortcut(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Shortcuts);
    // (Only a window in front hears of its fields' focus.)
    app.cx.update(|window, _| window.activate_window());
    app.draws();
    app.clicks("shortcut new_chat");
    assert!(app.sees("a shortcut waits"));
    app.clicks("settings search");
    assert!(!app.sees("a shortcut waits"));
    types(&mut app, "resets");
    assert!(app.sees("settings hit Carry on when the limit resets"));

    presses(&mut app, "escape");
    app.clicks("shortcut new_chat");
    app.clicks("settings section General");
    app.clicks("settings section Shortcuts");
    assert!(!app.sees("a shortcut waits"), "nor behind another page");
}

/// The search may have the keys already as the wait begins: a click there comes without them going to it.
#[gpui::test]
fn a_click_into_the_search_ends_the_wait_too(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Shortcuts);
    app.cx.update(|window, _| window.activate_window());
    app.draws();
    app.clicks("settings search");
    app.clicks("shortcut new_chat");
    assert!(app.sees("a shortcut waits"));
    app.clicks("settings search");
    assert!(!app.sees("a shortcut waits"));
}

/// Also when the keys were somewhere else.
#[gpui::test]
fn the_arrows_go_on_from_what_was_clicked(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::General);
    app.clicks("settings section Shortcuts");
    presses(&mut app, "up");
    assert_eq!(at(&mut app, &view), Section::Appearance);
    app.clicks("settings page back");
    assert_eq!(at(&mut app, &view), Section::Shortcuts);
    presses(&mut app, "up");
    assert_eq!(at(&mut app, &view), Section::Appearance);

    app.clicks("settings search");
    types(&mut app, "text size");
    assert!(app.sees("settings hit Text size") && app.sees("settings hit Code text size"));
    app.clicks("settings hit Text size");
    assert_eq!(at(&mut app, &view), Section::Appearance);
    assert!(view.update_in(app.cx, |view, window, _| view.is_in_sidebar(window)));
    presses(&mut app, "down enter");
    // (A row is pressed when the key is let go.)
    let keystroke = gpui_kit::Keystroke::parse("enter").unwrap();
    app.cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    app.draws();
    assert_eq!(at(&mut app, &view), Section::Themes);
}

/// The press leaves the keys in the field, and the field goes with its page.
#[gpui::test]
fn what_is_typed_for_an_agent_is_kept_when_its_page_is_left(cx: &mut TestAppContext) {
    let ways = ["settings section General", "settings page back"];
    for (at, way) in ways.into_iter().enumerate() {
        let (mut app, view) = page(cx, Section::Agents);
        let agents = [("codex", 0), ("claude", 1)];
        for (agent, _) in agents {
            app.opens_agent(&view, agent);
        }
        let words = format!("--garden{at}");
        app.types_for_agent(&view, 1, &words);
        app.clicks(way);
        app.draws();
        let has = kept(&mut app).harness;
        assert_eq!(has.claude.extra_args, [words], "{way}");
        // Back came to the other one's page: none of it is that one's.
        assert!(has.codex.extra_args.is_empty(), "{way}");
    }
}

/// The same for a variable. The page that comes knows none, and Claude's is what it falls back to.
#[gpui::test]
fn no_agent_loses_its_variables_as_a_page_is_left(cx: &mut TestAppContext) {
    use loft_config::SettingValue;
    for agent in ["codex", "claude"] {
        let mut app = Shown::new(cx);
        app.has_engine();
        let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
        for of in ["codex", "claude"] {
            let has = SettingValue::Map(vec![("GARDEN".into(), of.into())]);
            loft_config::write_setting(&paths, &["harness", of, "env"], has).unwrap();
        }
        let view = app.settings(Section::Agents);
        app.cx.simulate_resize(size(px(900.), px(640.)));
        app.opens_agent(&view, agent);
        let field = view.read_with(app.cx, |view, _| view.agent_variable());
        field.update_in(app.cx, |it, window, cx| it.focus(window, cx));
        app.draws();
        presses(&mut app, "end");
        types(&mut app, "-green");
        app.clicks("settings section General");
        app.draws();
        app.draws();
        let has = kept(&mut app).harness;
        for (of, now) in [("codex", has.codex.env), ("claude", has.claude.env)] {
            let typed = if of == agent { "-green" } else { "" };
            let now = now.get("GARDEN").map(String::as_str);
            assert_eq!(now, Some(&*format!("{of}{typed}")), "from {agent}'s page");
        }
    }
}

/// Look again looks with the path as it stands there.
#[gpui::test]
fn what_is_typed_for_an_agent_is_kept_as_it_is_looked_for(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::Agents);
    app.opens_agent(&view, "claude");
    app.types_for_agent(&view, 0, "/garden/claude");
    app.clicks("agent recheck");
    assert_eq!(kept(&mut app).harness.claude.path, "/garden/claude");
}

/// What is typed for one side or one theme is never the other's.
#[gpui::test]
fn a_colour_that_is_typed_stays_on_its_side(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::Themes);
    let fields = view.update_in(app.cx, |view, window, cx| view.makes_theme(window, cx));
    fields[1].update_in(app.cx, |it, window, cx| it.focus(window, cx));
    app.draws();
    presses(&mut app, "secondary-a");
    types(&mut app, "#123456");
    let sides = |app: &mut Shown| view.read_with(app.cx, |view, _| view.first_colors());
    let before = sides(&mut app);
    view.update_in(app.cx, |view, window, cx| view.turns_theme(window, cx));
    app.draws();
    app.draws();
    let after = sides(&mut app);
    let changed = (0..2).filter(|at| before[*at] != after[*at]).count();
    assert_eq!(changed, 1, "{before:?} {after:?}");
}

impl Shown<'_> {
    fn opens_agent(&mut self, view: &Entity<SettingsView>, agent: &'static str) {
        view.update_in(self.cx, |view, window, cx| {
            view.goes_to((Section::Agents, Some(agent)), window, cx)
        });
        self.draws();
    }

    fn types_for_agent(&mut self, view: &Entity<SettingsView>, field: usize, words: &str) {
        let field = view.read_with(self.cx, |view, _| view.agent_fields()[field].clone());
        field.update_in(self.cx, |it, window, cx| it.focus(window, cx));
        self.draws();
        self.cx.simulate_input(words);
        self.draws();
    }
}

/// While nobody types nothing is drawn.
#[gpui::test]
fn the_caret_rests_once_nobody_types(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::Worktrees);
    let field = view.read_with(app.cx, |view, _| {
        view.input(crate::settings::Field::BranchPrefix)
    });
    let blinks = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = blinks.clone();
    let _told = (app.cx).update(|_, cx| cx.observe(&field, move |_, _| count.set(count.get() + 1)));
    let in_seconds = |app: &mut Shown, seconds| {
        blinks.take();
        (0..seconds * 10).for_each(|_| app.waits(100));
        blinks.get()
    };
    field.update_in(app.cx, |it, window, cx| it.focus(window, cx));
    assert!(in_seconds(&mut app, 5) >= 5);
    in_seconds(&mut app, 6);
    assert_eq!(in_seconds(&mut app, 30), 0);
    types(&mut app, "a");
    assert!(in_seconds(&mut app, 5) >= 5);
}

/// It takes them from every window.
#[gpui::test]
fn a_shortcut_waits_only_in_the_window_in_front(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Shortcuts);
    app.cx.update(|window, _| window.activate_window());
    app.draws();
    app.clicks("shortcut new_chat");
    app.draws();
    assert!(app.sees("a shortcut waits"));
    app.cx.deactivate_window();
    app.draws();
    assert!(!app.sees("a shortcut waits"));
}

#[gpui::test]
fn tab_goes_from_the_search_to_the_pages(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::Appearance);
    presses(&mut app, "secondary-f tab");
    // (On the first of them: from the search itself the arrow leads to the page that is open.)
    presses(&mut app, "down");
    assert_eq!(at(&mut app, &view), Section::General);
}

/// As on a phone.
#[gpui::test]
fn in_a_narrow_window_back_leads_to_the_list(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Voice);
    app.cx.simulate_resize(size(px(390.), px(700.)));
    app.draws();
    app.clicks("settings page back");
    assert!(app.sees("settings section Usage"), "the page it is under");
    app.clicks("settings page back");
    assert!(app.sees("settings search") && app.sees("settings section General"));
}

fn count(app: &mut Shown) -> usize {
    app.cx.update(|_, cx| cx.windows().len())
}

/// Settings in the window of its own, as the gear opens it.
fn opened(app: &mut Shown, section: Option<Section>) -> gpui_kit::VisualTestContext {
    let store = app.store.clone();
    app.cx
        .update(|_, cx| crate::settings::open(store, section, cx));
    app.draws();
    let settings = app.cx.update(|_, cx| *cx.windows().last().unwrap());
    let window = gpui_kit::VisualTestContext::from_window(settings, app.cx);
    window.run_until_parked();
    window
}

fn types_in(
    window: &mut gpui_kit::VisualTestContext,
    field: impl FnOnce(&SettingsView) -> Entity<gpui_kit::component::input::InputState>,
    words: &str,
) {
    window.update(|window, cx| {
        let view = crate::settings::shown(cx).unwrap();
        let field = field(view.read(cx));
        field.update(cx, |it, cx| it.focus(window, cx));
    });
    window.run_until_parked();
    window.simulate_input(words);
}

fn kept(app: &mut Shown) -> loft_config::Config {
    let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
    loft_config::Config::load(&paths).unwrap()
}

/// How a window is closed.
enum Closes {
    Keys(&'static str),
    Button,
}

fn closes(app: &mut Shown, mut window: gpui_kit::VisualTestContext, how: &Closes) {
    match how {
        Closes::Keys(keys) => window.simulate_keystrokes(keys),
        Closes::Button => {
            assert!(window.simulate_close());
            window.update(|window, _| window.remove_window());
        }
    }
    window.run_until_parked();
    assert!(app.cx.update(|_, cx| crate::settings::shown(cx).is_none()));
}

#[gpui::test]
fn what_is_typed_is_kept_however_the_window_closes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_engine();
    let before = count(&mut app);
    let ways = [
        Closes::Keys("secondary-w"),
        Closes::Keys("secondary-shift-w"),
        Closes::Button,
    ];
    for (at, how) in ways.iter().enumerate() {
        let mut window = opened(&mut app, Some(Section::Worktrees));
        assert_eq!(count(&mut app), before + 1);
        let field = |view: &SettingsView| view.input(crate::settings::Field::BranchPrefix);
        let words = format!("garden{at}");
        types_in(&mut window, field, &words);
        closes(&mut app, window, how);
        assert_eq!(count(&mut app), before);
        assert!(kept(&mut app).worktrees.branch_prefix.contains(&words));

        let store = app.store.clone();
        app.cx
            .update(|_, cx| crate::settings::open_agent(store, "claude", cx));
        let mut window = opened(&mut app, None);
        let words = format!("--garden{at}");
        types_in(&mut window, |view| view.agent_fields()[1].clone(), &words);
        closes(&mut app, window, how);
        let args = kept(&mut app).harness.claude.extra_args.concat();
        assert!(args.contains(&words), "{args}");
    }
}

fn is_open(app: &mut Shown) -> bool {
    app.cx.update(|_, cx| crate::settings::shown(cx).is_some())
}

/// It would be lost without a word. Whoever closes a second time wants that.
#[gpui::test]
fn what_isnt_taken_is_said_before_the_window_closes(cx: &mut TestAppContext) {
    use crate::settings::Field;
    use loft_config::SettingValue;
    let mut app = Shown::new(cx);
    app.has_engine();
    let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
    let has = [
        (["web", "port"], SettingValue::Int(4999)),
        (
            ["threads", "delete_archived_after_days"],
            SettingValue::Int(9),
        ),
        (
            ["browser", "search"],
            SettingValue::Str("https://example.com/?q=%s".into()),
        ),
    ];
    for (key, value) in has {
        loft_config::write_setting(&paths, &key, value).unwrap();
    }
    let before = std::fs::read_to_string(paths.config_file()).unwrap();
    let fields = [
        (Section::Web, Field::WebPort, "80a"),
        (Section::Web, Field::WebPort, "0"),
        (Section::Web, Field::WebPort, "70000"),
        (
            Section::Browser,
            Field::BrowserSearch,
            "https://example.com",
        ),
        (Section::Threads, Field::ArchiveDays, "abc"),
    ];
    for (section, field, words) in fields {
        let mut window = opened(&mut app, Some(section));
        types_in(&mut window, |view| view.input(field), "");
        window.simulate_keystrokes("secondary-a");
        window.simulate_input(words);
        assert!(!window.simulate_close(), "{words}");
        window.simulate_keystrokes("secondary-w");
        window.run_until_parked();
        assert!(!is_open(&mut app), "{words}: the person was told");
        let now = std::fs::read_to_string(paths.config_file()).unwrap();
        assert_eq!(now, before, "{words}");
    }

    let mut window = opened(&mut app, Some(Section::Web));
    types_in(&mut window, |view| view.input(Field::WebPort), "a");
    window.simulate_keystrokes("secondary-w");
    window.run_until_parked();
    assert!(is_open(&mut app));
    // Something else that isn't one either is said again.
    window.simulate_input("b");
    window.simulate_keystrokes("secondary-w");
    window.run_until_parked();
    assert!(is_open(&mut app));
    window.simulate_keystrokes("secondary-a");
    window.simulate_input("5001");
    closes(&mut app, window, &Closes::Keys("secondary-w"));
    assert_eq!(kept(&mut app).web.port, 5001);
}

#[gpui::test]
fn a_theme_that_is_typed_is_kept_as_the_window_closes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_engine();
    let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
    let has = |words: &str| {
        let themes = crate::themes::all(&paths.home);
        let mut own = themes.iter().filter(|it| it.custom);
        own.any(|it| {
            let file = &it.file;
            [&file.name, &file.light.background, &file.dark.background].contains(&&words.to_owned())
        })
    };
    for (at, words) in ["Garden", "#123456"].into_iter().enumerate() {
        let mut window = opened(&mut app, Some(Section::Themes));
        let fields = window.update(|window, cx| {
            let view = crate::settings::shown(cx).unwrap();
            view.update(cx, |view, cx| view.makes_theme(window, cx))
        });
        types_in(&mut window, |_| fields[at].clone(), "");
        window.simulate_keystrokes("secondary-a");
        if at == 1 {
            window.simulate_input("#12");
            window.simulate_keystrokes("secondary-w");
            window.run_until_parked();
            assert!(is_open(&mut app), "no colour");
            window.simulate_keystrokes("secondary-a");
        }
        window.simulate_input(words);
        assert!(!has(words));
        closes(&mut app, window, &Closes::Keys("secondary-w"));
        assert!(has(words), "{words}");
    }
}

/// Else the app goes on saying that the agent isn't there.
#[gpui::test]
fn an_agent_is_looked_for_where_it_is_now(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_engine();
    let store = app.store.clone();
    app.cx
        .update(|_, cx| crate::settings::open_agent(store, "claude", cx));
    let mut window = opened(&mut app, None);
    types_in(
        &mut window,
        |view| view.agent_fields()[0].clone(),
        "/opt/claude",
    );
    engine.borrow_mut().asked.clear();
    closes(&mut app, window, &Closes::Keys("secondary-w"));
    let asked = engine.borrow().asked.clone();
    let read = (asked.iter()).position(|it| matches!(it, Request::ReloadConfig));
    let after = &asked[read.expect("the settings are read again")..];
    assert!(
        after.iter().any(
            |it| matches!(it, Request::ProbeHarness { harness } if harness.as_str() == "claude")
        )
    );
}

/// While the app runs. But a page that starts agents' programs or lets a machine ask opens only for somebody who chose it.
#[gpui::test]
fn settings_open_where_they_were(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_engine();
    let shown = |app: &mut Shown| {
        app.cx
            .update(|_, cx| crate::settings::shown(cx).unwrap().read(cx).section)
    };
    let before = count(&mut app);
    let mut window = opened(&mut app, None);
    assert_eq!(shown(&mut app), Section::General);
    window.simulate_keystrokes("secondary-f");
    window.simulate_input("resets");
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    assert_eq!(shown(&mut app), Section::Threads);

    // Open already: the same window, and what was looked for is over.
    let mut window = opened(&mut app, Some(Section::Usage));
    assert_eq!(count(&mut app), before + 1);
    assert_eq!(shown(&mut app), Section::Usage);
    assert!(window.debug_bounds("settings section General").is_some());
    window.simulate_keystrokes("secondary-[");
    window.run_until_parked();
    assert_eq!(shown(&mut app), Section::Threads);

    closes(&mut app, window, &Closes::Keys("secondary-w"));
    let window = opened(&mut app, None);
    assert_eq!(shown(&mut app), Section::Threads);
    closes(&mut app, window, &Closes::Keys("secondary-w"));
    let begin = [
        Section::Machines,
        Section::Agents,
        Section::Plugins,
        Section::Usage,
        Section::Web,
    ];
    for section in begin {
        let window = opened(&mut app, Some(section));
        assert_eq!(shown(&mut app), section);
        closes(&mut app, window, &Closes::Keys("secondary-w"));
        let window = opened(&mut app, None);
        assert_eq!(shown(&mut app), Section::General);
        closes(&mut app, window, &Closes::Keys("secondary-w"));
    }
}

fn keys_of(app: &mut Shown, id: &str) -> Option<String> {
    app.cx.read(|cx| crate::keymap::keys_for(id, cx))
}

fn as_kept(keys: &str) -> Option<String> {
    Some(crate::keymap::normalize(keys))
}

/// ⌫ takes the keys away, and what types text or belongs to the system is refused.
#[gpui::test]
fn a_shortcut_is_recorded_removed_and_brought_back(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Shortcuts);
    app.cx.update(|window, _| window.activate_window());
    app.draws();
    let records = |app: &mut Shown, keys: &str| {
        app.clicks("shortcut search");
        assert!(app.sees("a shortcut waits"));
        presses(app, keys);
        assert!(!app.sees("a shortcut waits"), "{keys}");
    };
    let default = keys_of(&mut app, "search");
    for keys in [
        "escape",
        "e",
        "shift-e",
        "tab",
        "secondary-c",
        "secondary-q",
    ] {
        records(&mut app, keys);
        assert_eq!(keys_of(&mut app, "search"), default, "{keys}");
        assert!(!app.sees("reset search"), "{keys}");
    }
    records(&mut app, "secondary-u");
    assert_eq!(keys_of(&mut app, "search"), as_kept("secondary-u"));
    assert!(app.sees("reset search"));
    records(&mut app, "f5");
    assert_eq!(keys_of(&mut app, "search"), as_kept("f5"));
    records(&mut app, "backspace");
    assert_eq!(keys_of(&mut app, "search"), None);
    app.clicks("undo shortcut");
    assert_eq!(keys_of(&mut app, "search"), as_kept("f5"));
    // By the keyboard on a row's button.
    let mut tabs = 0;
    while keys_of(&mut app, "new_chat").is_some() {
        tabs += 1;
        assert!(tabs < 60, "Tab never gets there");
        presses(&mut app, "tab");
        presses(&mut app, "backspace");
    }
    app.clicks("undo shortcut");
    assert!(keys_of(&mut app, "new_chat").is_some());
    // In its row's menu, the last.
    let at = app.hovers("shortcut search");
    let (right, plain) = (gpui::MouseButton::Right, gpui::Modifiers::default());
    app.cx.simulate_mouse_down(at, right, plain);
    app.cx.simulate_mouse_up(at, right, plain);
    app.draws();
    presses(&mut app, "up enter");
    assert_eq!(keys_of(&mut app, "search"), None);
    app.clicks("undo shortcut");
    assert_eq!(keys_of(&mut app, "search"), as_kept("f5"));
    app.clicks("reset search");
    assert_eq!(keys_of(&mut app, "search"), default);
    assert!(!app.sees("reset search"));
    app.clicks("undo shortcut");
    assert_eq!(keys_of(&mut app, "search"), as_kept("f5"));
    app.clicks("reset all shortcuts");
    assert_eq!(keys_of(&mut app, "search"), default);
}

/// Keys of another shortcut: nothing changes before the person said so.
#[gpui::test]
fn taken_keys_are_asked_about(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Shortcuts);
    app.cx.update(|window, _| window.activate_window());
    app.draws();
    let before = ["search", "new_chat"].map(|id| keys_of(&mut app, id));
    let asks = |app: &mut Shown| {
        app.clicks("shortcut search");
        presses(app, "secondary-n");
        assert!(app.sees("swap keys") && app.sees("keep keys"));
    };
    asks(&mut app);
    assert_eq!(
        ["search", "new_chat"].map(|id| keys_of(&mut app, id)),
        before
    );
    app.clicks("keep keys");
    assert!(!app.sees("swap keys"));
    assert_eq!(
        ["search", "new_chat"].map(|id| keys_of(&mut app, id)),
        before
    );
    asks(&mut app);
    app.clicks("swap keys");
    let [search, new_chat] = before.clone();
    assert_eq!(keys_of(&mut app, "search"), new_chat);
    assert_eq!(keys_of(&mut app, "new_chat"), search);
    // One of them back: the other gives back what isn't its own.
    app.clicks("reset search");
    assert_eq!(
        ["search", "new_chat"].map(|id| keys_of(&mut app, id)),
        before
    );
}

/// Aere Agents' tools have a row only while they are there.
#[gpui::test]
fn shortcuts_of_tools_come_with_them(cx: &mut TestAppContext) {
    let (mut app, view) = page(cx, Section::Shortcuts);
    let listed = |app: &mut Shown| {
        view.read_with(app.cx, |_, cx| {
            let all = crate::keymap::SHORTCUTS.iter().filter(|s| s.is_shown(cx));
            all.map(|s| s.id).collect::<Vec<_>>()
        })
    };
    let few = listed(&mut app);
    assert!(few.contains(&"new_chat") && !few.contains(&"new_pane"));
    app.has_extras(true);
    let all = listed(&mut app);
    assert!(all.contains(&"new_pane") && all.len() > few.len());
}

/// Appearance ▸ Motion turns motion down, and back to the system's own.
#[gpui::test]
fn reduce_motion_toggle_is_kept_and_applied(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Appearance);
    app.cx.update(|_, cx| cx.set_reduce_motion(false));
    app.draws();
    assert!(app.sees("settings-page-header"));
    app.clicks("appearance reduce motion");
    assert!(kept(&mut app).ui.reduce_motion);
    assert!(app.cx.read(|cx| cx.reduce_motion()));
    app.clicks("appearance reduce motion");
    assert!(!kept(&mut app).ui.reduce_motion);
    assert!(!app.cx.read(|cx| cx.reduce_motion()));
}

/// The new lists of AI Agents are there, and what can be pressed is named.
#[gpui::test]
fn agents_shows_running_activity_apps_and_limits(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let engine = app.has_engine();
    app.finds(&engine, NONE.map(|(id, _)| (id, READY)));
    let view = app.settings(Section::Agents);
    let hit = crate::settings::findable()
        .find(|it| it.label == "Running now")
        .expect("Running now is findable");
    view.update_in(app.cx, |view, window, cx| {
        view.goes_to_findable(hit, window, cx);
    });
    app.draws();
    app.draws();
    let tree = app.tree();
    for label in ["Running now", "Activity log", "Connect automatically"] {
        assert!(tree.has(label), "{label}: {:#?}", tree.names());
    }
    assert!(app.sees("agents-connect-automatically"));
}

/// Connect automatically is a real switch, kept in config.toml.
#[gpui::test]
fn connect_automatically_can_be_turned_off_and_on(cx: &mut TestAppContext) {
    let (mut app, _view) = page(cx, Section::Agents);
    app.cx.simulate_resize(size(px(1000.), px(2400.)));
    app.draws();
    app.clicks("agents-more");
    app.draws();
    app.clicks("agents-connect-automatically");
    assert!(!kept(&mut app).agents.connect_automatically);
    app.clicks("agents-connect-automatically");
    assert!(kept(&mut app).agents.connect_automatically);
}

/// About & Updates has the version, real update rows and a problem report, and a check reports up to date.
#[gpui::test]
fn about_shows_updates_without_calling_out(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let engine = app.has_engine();
    app.finds(&engine, NONE.map(|(id, _)| (id, READY)));
    app.settings(Section::About);
    app.draws();
    let tree = app.tree();
    for label in [
        "About & Updates",
        "Check for Updates…",
        "Updates",
        "Automatic Update Checks",
        "Report a Problem",
        "Report a Problem…",
    ] {
        assert!(tree.has(label), "{label}: {:#?}", tree.names());
    }
    assert!(app.sees("about-check-updates"));
    app.reader_presses("Check for Updates…");
    app.draws();
    assert!(app.tree().has("You’re up to date as of 2027-01-01."));
}
