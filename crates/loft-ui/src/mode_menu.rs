//! How much an agent may do without asking: the mode under the message, its
//! menu, and what new chats start in. The modes are the agent's own; where it
//! says nothing about one, Aere has a line for how much it allows.

use crate::store::AppStore;
use crate::theme::{self, Palette};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    HarnessId, ModeInfo, PermissionMode, ThreadId, automatic_mode, mode_of, picked_mode,
};
use std::rc::Rc;

/// How a mode looks: an eye reads, a hand asks, a pen edits, a shield checks,
/// an open lock is free.
pub fn icon(mode: Option<&ModeInfo>) -> IconName {
    let Some(mode) = mode else {
        return IconName::Settings;
    };
    // Works in its folder, and asks for the rest: the asking is what counts.
    let asks = mode.name.to_lowercase().starts_with("ask");
    match mode.level.filter(|_| !mode.at_least) {
        None => IconName::CircleQuestionMark,
        Some(PermissionMode::FullAccess) => IconName::LockOpen,
        Some(_) if asks => IconName::Hand,
        Some(level) => crate::model_picker::mode_icon(Some(level)),
    }
}

/// What a mode comes to, in a line.
fn line(mode: &ModeInfo) -> SharedString {
    if let Some(own) = &mode.description {
        return own.clone().into();
    }
    match mode.level.filter(|_| !mode.at_least) {
        None => "How much it allows isn't known",
        Some(PermissionMode::ReadOnly) => "Changes nothing",
        Some(PermissionMode::AskAll) => "Asks before it acts",
        Some(PermissionMode::AcceptEdits) => "Edits files, asks for the rest",
        Some(PermissionMode::Auto) => "Works by itself, checks what is risky",
        Some(PermissionMode::FullAccess) => "Everything on this computer, never asks",
    }
    .into()
}

/// The color of a mode: one that never asks stands out.
pub fn color(level: Option<PermissionMode>, p: &Palette) -> Hsla {
    if level == Some(PermissionMode::FullAccess) {
        p.red
    } else {
        p.foreground
    }
}

/// One mode to pick.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// `None`: what the agent does by itself.
    mode: Option<ModeInfo>,
    is_on: bool,
    /// New chats start in it.
    is_usual: bool,
}

impl Row {
    /// What the setting for new chats says for it, if it can: that goes by
    /// how much a mode allows, so it has to be the agent's first for that.
    fn as_usual(&self, modes: &[ModeInfo]) -> Option<Option<PermissionMode>> {
        let Some(mode) = &self.mode else {
            return Some(None);
        };
        let level = mode.level.filter(|_| !mode.at_least)?;
        (picked_mode(modes, Some(level), None) == Some(mode)).then_some(Some(level))
    }
}

/// `(level, id)`: the mode that is on, which the agent may not have any more.
/// `usual`: what new chats are set to start in.
fn rows(
    modes: &[ModeInfo],
    (level, id): (Option<PermissionMode>, Option<&str>),
    usual: Option<PermissionMode>,
) -> Vec<Row> {
    let on = picked_mode(modes, level, id);
    let starts_in = match usual {
        // Nothing else was picked: the agent's own for working by itself.
        Some(PermissionMode::Auto) => automatic_mode(modes),
        level => picked_mode(modes, level, None),
    };
    let own = Row {
        mode: None,
        is_on: level.is_none(),
        is_usual: usual.is_none(),
    };
    let row = |mode: &ModeInfo| Row {
        mode: Some(mode.clone()),
        is_on: on == Some(mode),
        is_usual: starts_in == Some(mode),
    };
    std::iter::once(own).chain(modes.iter().map(row)).collect()
}

type OnPick = Rc<dyn Fn(Option<&ModeInfo>, &mut Window, &mut App)>;
type OnUsual = Rc<dyn Fn(Option<PermissionMode>, &mut Window, &mut App)>;

fn draw(
    rows: Vec<Row>,
    modes: &[ModeInfo],
    on_pick: &OnPick,
    on_usual: Option<&OnUsual>,
    p: &Palette,
) -> AnyElement {
    let mut list = v_flex().gap(px(2.));
    for (ix, row) in rows.into_iter().enumerate() {
        let level = row.mode.as_ref().and_then(|m| m.level);
        let (name, what) = match &row.mode {
            Some(mode) => (mode.shown_name().into(), line(mode)),
            None => (
                SharedString::from("Its own default"),
                "As the agent's own settings say".into(),
            ),
        };
        let usual = (on_usual.filter(|_| row.is_on && !row.is_usual)).zip(row.as_usual(modes));
        let on_pick = on_pick.clone();
        let mode = row.mode.clone();
        list = list.child(
            h_flex()
                .id(("mode", ix))
                .gap(px(10.))
                .items_center()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(9.))
                .cursor_pointer()
                .when(row.is_on, |d| d.bg(p.selected))
                .when(!row.is_on, |d| d.hover(|d| d.bg(p.hover)))
                .child(
                    Icon::new(icon(row.mode.as_ref()))
                        .small()
                        .text_color(color(level, p)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(color(level, p))
                                .child(name),
                        )
                        .child(div().text_xs().text_color(p.muted_foreground).child(what)),
                )
                .when(row.is_usual && on_usual.is_some(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child("New chats"),
                    )
                })
                .when_some(usual, |d, (on_usual, level)| {
                    use gpui_kit::component::button::Button;
                    let on_usual = on_usual.clone();
                    d.child(
                        Button::new("mode-usual")
                            .cursor_pointer()
                            .outline()
                            .xsmall()
                            .label("Use for new chats")
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                on_usual(level, window, cx);
                            }),
                    )
                })
                .on_click(move |_, window, cx| on_pick(mode.as_ref(), window, cx)),
        );
    }
    list.into_any_element()
}

/// The menu for `thread_id`. It stays open after a pick, so that the pick can
/// be made the usual one.
pub fn menu(
    store: &Entity<AppStore>,
    thread_id: &ThreadId,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let p = Palette::of(cx);
    let read = store.read(cx);
    let thread = read.threads.get(thread_id);
    let Some(thread) = thread.and_then(|t| t.read(cx).model.as_ref().map(|m| m.thread.clone()))
    else {
        return div().into_any_element();
    };
    let modes = read.modes_of(&thread).to_vec();
    let agent = thread.harness.clone();
    // An agent the person added has no such setting, and another computer's
    // are set there.
    let usual = read.usual_modes.get(agent.as_str()).copied();
    let usual = usual.filter(|_| !read.is_elsewhere());
    let rows = rows(&modes, mode_of(&thread, &modes), usual.flatten());
    let on_pick: OnPick = {
        let (store, thread_id, agent) = (store.clone(), thread_id.clone(), agent.clone());
        Rc::new(move |mode, _, cx| {
            let level = mode.and_then(|m| m.level.filter(|_| !m.at_least));
            let id = mode.and_then(|m| m.id.clone());
            store.update(cx, |s, cx| {
                s.set_permission_mode(thread_id.clone(), level, id, agent.clone(), cx);
            });
        })
    };
    let on_usual = usual.is_some().then(|| -> OnUsual {
        let (store, agent) = (store.clone(), agent.clone());
        Rc::new(move |level, _, cx| {
            store.update(cx, |s, cx| s.set_usual_mode(&agent, level, cx));
        })
    });
    let name = crate::workspace::harness_name(&agent);
    v_flex()
        .w(theme::popover_width(window, 360.))
        .p(px(6.))
        .gap(px(4.))
        .child(
            div()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(2.))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.muted_foreground)
                .child(format!("What {name} may do")),
        )
        .child(
            div()
                .id("mode-list")
                .max_h(window.viewport_size().height * 0.6)
                .overflow_y_scroll()
                .child(draw(rows, &modes, &on_pick, on_usual.as_ref(), &p)),
        )
        .into_any_element()
}

/// The same modes, to pick what new chats of `agent` start in.
pub fn usual(
    store: &Entity<AppStore>,
    agent: &HarnessId,
    set: Option<PermissionMode>,
    p: &Palette,
    on_usual: impl Fn(Option<PermissionMode>, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let modes = store.read(cx).modes.get(agent).cloned();
    // Until the agent has said which it has, those any of them may have.
    let modes = modes.filter(|m| !m.is_empty()).unwrap_or_else(|| {
        crate::model_picker::MODES
            .into_iter()
            .flatten()
            .map(|level| ModeInfo {
                name: crate::workspace::mode_label(Some(level)).into(),
                level: Some(level),
                ..Default::default()
            })
            .collect()
    });
    let rows: Vec<Row> = rows(&modes, (None, None), set)
        .into_iter()
        .filter(|row| row.as_usual(&modes).is_some())
        .map(|row| Row {
            is_on: row.is_usual,
            ..row
        })
        .collect();
    let levels = modes.clone();
    let on_pick: OnPick = Rc::new(move |mode, window, cx| {
        let row = Row {
            mode: mode.cloned(),
            is_on: false,
            is_usual: false,
        };
        if let Some(level) = row.as_usual(&levels) {
            on_usual(level, window, cx);
        }
    });
    draw(rows, &modes, &on_pick, None, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(name: &str, level: Option<PermissionMode>) -> ModeInfo {
        ModeInfo {
            id: Some(name.to_lowercase()),
            name: name.into(),
            level,
            ..Default::default()
        }
    }

    fn codex() -> Vec<ModeInfo> {
        use PermissionMode::*;
        [
            ("Read only", Some(ReadOnly)),
            ("Ask for approval", Some(AcceptEdits)),
            ("Auto", Some(Auto)),
            ("Full access", Some(FullAccess)),
            ("Mine", None),
        ]
        .map(|(name, level)| mode(name, level))
        .into()
    }

    fn usual_of(rows: &[Row]) -> Vec<Option<&str>> {
        let usual = rows.iter().filter(|r| r.is_usual);
        usual.map(|r| r.mode.as_ref().map(|m| &*m.name)).collect()
    }

    #[test]
    fn the_mode_new_chats_start_in_is_marked() {
        use PermissionMode::*;
        let modes = codex();
        let all = rows(&modes, (Some(AcceptEdits), None), Some(Auto));
        assert_eq!(all.len(), 6);
        assert_eq!(usual_of(&all), [Some("Auto")]);
        let on: Vec<bool> = all.iter().map(|r| r.is_on).collect();
        assert_eq!(on, [false, false, true, false, false, false]);
        // An agent without an Auto starts in the next best.
        let less = rows(&modes[..2], (None, None), Some(Auto));
        assert_eq!(usual_of(&less), [Some("Ask for approval")]);
        // Set to what the agent does by itself.
        let own = rows(&modes, (None, None), None);
        assert_eq!(usual_of(&own), [None]);
        assert!(own[0].is_on);
    }

    #[test]
    fn a_mode_the_agent_has_no_more_marks_no_other() {
        use PermissionMode::*;
        let modes = codex();
        let gone = (Some(Auto), Some("gone"));
        assert!(rows(&modes, gone, Some(Auto)).iter().all(|r| !r.is_on));
        // Nor does a usual one that this agent doesn't have.
        let all = rows(&modes, gone, Some(AskAll));
        assert!(usual_of(&all).is_empty());
        // The person's own, picked by its name.
        let mine = rows(&modes, (Some(FullAccess), Some("mine")), None);
        let on: Vec<_> = mine.iter().filter(|r| r.is_on).collect();
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].mode.as_ref().map(|m| &*m.name), Some("Mine"));
    }

    /// It may do more than its level says.
    #[test]
    fn a_mode_of_unsure_reach_says_so_and_cannot_be_the_usual_one() {
        let sure = mode("Auto", Some(PermissionMode::Auto));
        let unsure = ModeInfo {
            at_least: true,
            ..sure.clone()
        };
        assert_eq!(line(&sure), "Works by itself, checks what is risky");
        assert_eq!(line(&unsure), "How much it allows isn't known");
        assert_eq!(icon(Some(&unsure)).path(), icon_of_unknown());
        let all = rows(std::slice::from_ref(&unsure), (None, None), None);
        assert_eq!(all[1].as_usual(&[unsure]), None);
    }

    fn icon_of_unknown() -> SharedString {
        IconName::CircleQuestionMark.path()
    }

    #[test]
    fn only_a_mode_whose_reach_is_known_can_be_the_usual_one() {
        use PermissionMode::*;
        let mut modes = codex();
        modes.push(mode("Auto too", Some(Auto)));
        let all = rows(&modes, (None, None), Some(Auto));
        let can: Vec<_> = all.iter().map(|r| r.as_usual(&modes)).collect();
        assert_eq!(
            can,
            [
                Some(None),
                Some(Some(ReadOnly)),
                Some(Some(AcceptEdits)),
                Some(Some(Auto)),
                Some(Some(FullAccess)),
                None,
                None,
            ]
        );
    }

    #[test]
    fn a_modes_symbol_says_who_decides() {
        let modes = codex();
        let icons: Vec<_> = modes.iter().map(|m| icon(Some(m)).path()).collect();
        let expected = [
            IconName::Eye,
            IconName::Hand,
            IconName::ShieldCheck,
            IconName::LockOpen,
            IconName::CircleQuestionMark,
        ];
        assert_eq!(icons, expected.map(|i| i.path()));
    }
}
