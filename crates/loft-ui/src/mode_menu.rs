// Changed for Aere Agents.
//! How much an agent may do without asking, and what its new chats start in
//! (Settings; a chat's own list is in `model_picker.rs`). The modes are the agent's own; where it
//! says nothing about one, Aere has a line for how much it allows.

use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{HarnessId, ModeInfo, PermissionMode, automatic_mode, picked_mode};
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

fn draw(rows: Vec<Row>, on_pick: &OnPick, p: &Palette) -> AnyElement {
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
        let on_pick = on_pick.clone();
        let mode = row.mode.clone();
        list = list.child(
            h_flex()
                .id(("mode", ix))
                .says(name.clone())
                .aria_description(what.clone())
                .picked(row.is_on)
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
                .on_click(move |_, window, cx| on_pick(mode.as_ref(), window, cx)),
        );
    }
    list.into_any_element()
}

/// The modes of `agent`, to pick what its new chats start in.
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
    draw(rows, &on_pick, p)
}

/// One of the modes that new chats of an agent can start in.
pub(crate) struct Usual {
    pub name: SharedString,
    pub what: SharedString,
    pub level: Option<PermissionMode>,
    pub is_on: bool,
}

/// All of them, in the agent's own order; last what the agent does by itself. None until the agent has said which it has.
pub(crate) fn usuals(modes: &[ModeInfo], set: Option<PermissionMode>) -> Vec<Usual> {
    if modes.is_empty() {
        return Vec::new();
    }
    let mut rows = rows(modes, (None, None), set);
    rows.rotate_left(1);
    let usual = |row: Row| {
        let level = row.as_usual(modes)?;
        let (name, what) = match &row.mode {
            Some(mode) => (mode.shown_name().into(), line(mode)),
            None => (crate::workspace::mode_label(None).into(), "".into()),
        };
        Some(Usual {
            name,
            what,
            level,
            is_on: row.is_usual,
        })
    };
    rows.into_iter().filter_map(usual).collect()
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
    fn what_new_chats_can_start_in_is_the_agents_own() {
        use PermissionMode::*;
        let said = |modes: &[ModeInfo], set| -> Vec<String> {
            let one = |it: &Usual| format!("{}{}", if it.is_on { "✓ " } else { "" }, it.name);
            usuals(modes, set).iter().map(one).collect()
        };
        let modes = codex();
        let (own, full) = ("The agent\u{2019}s own default", "Full access");
        // (Not "Mine": how much that one allows isn't known.)
        let wanted = ["Read only", "Ask for approval", "✓ Auto", full, own];
        assert_eq!(said(&modes, Some(Auto)), wanted);
        assert_eq!(said(&modes, None)[4], format!("✓ {own}"));
        // Without an Auto of its own, the next best is what they start in.
        assert_eq!(said(&modes[..2], Some(Auto))[1], "✓ Ask for approval");
        assert!(said(&[], Some(Auto)).is_empty());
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
