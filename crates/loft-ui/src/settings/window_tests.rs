// Changed for Aere Agents: new here.
//! Settings as the person goes through them: the sidebar, search, Back, and closing the window with the keys.

use super::*;
use crate::settings::findable;

fn page(cx: &mut TestAppContext, section: Section) -> (Shown<'_>, Entity<SettingsView>) {
    let mut app = Shown::new(cx);
    app.has_engine();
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
        "settings section About",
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
        // (A page of its own kind, and one that only comes with the engine's answer.)
        if matches!(it.section, Section::Plugins | Section::Machines) || it.label == "Pairing link"
        {
            continue;
        }
        app.cx.update(|_, cx| {
            view.update(cx, |view, cx| view.goes_to_findable(it, cx));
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

#[gpui::test]
fn the_keys_close_the_window_and_keep_what_was_typed(cx: &mut TestAppContext) {
    for keys in ["secondary-w", "secondary-shift-w"] {
        let mut app = Shown::new(cx);
        app.has_engine();
        let store = app.store.clone();
        let count = |app: &mut Shown| app.cx.update(|_, cx| cx.windows().len());
        let before = count(&mut app);
        app.cx
            .update(|_, cx| crate::settings::open(store, Some(Section::Worktrees), cx));
        app.draws();
        assert_eq!(count(&mut app), before + 1);
        let settings = app.cx.update(|_, cx| *cx.windows().last().unwrap());
        let mut window = gpui_kit::VisualTestContext::from_window(settings, app.cx);
        window.run_until_parked();
        let field = window.update(|_, cx| {
            let view = crate::settings::shown(cx).unwrap();
            view.read(cx).input(crate::settings::Field::BranchPrefix)
        });
        window.update(|window, cx| field.update(cx, |it, cx| it.focus(window, cx)));
        window.run_until_parked();
        window.simulate_input("garden");
        window.simulate_keystrokes(keys);
        window.run_until_parked();
        assert_eq!(count(&mut app), before, "{keys}");
        let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
        let kept = loft_config::Config::load(&paths).unwrap();
        assert!(kept.worktrees.branch_prefix.contains("garden"));
        cx.update(|cx| cx.shutdown());
    }
}
