// Changed for Aere Agents: new here.
//! Settings ▸ General: whether agentloft's own tools show by themselves (`[ui] extras`). Off, the window has at first look what
//! today's Aere Agents has, and the command bar has the rest.

use super::SettingsView;
use crate::theme::Palette;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, div,
};
use loft_config::{SettingValue, UiConfig};

impl SettingsView {
    pub(super) fn general(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let switch = Switch::new("ui-extras")
            .accessibility_label("Show all tools")
            .cursor_pointer()
            .checked(self.config.ui.extras)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let value = match *on == UiConfig::default().extras {
                    true => SettingValue::Unset,
                    false => SettingValue::Bool(*on),
                };
                this.write(&["ui", "extras"], value, false, cx);
            }));
        let words = format!(
            "Files, changes, terminal, branches, pull requests, pins and dictation. Off, they are in the command bar ({}).",
            crate::keymap::hint("command_center", cx)
        );
        let switch = div()
            .debug_selector(|| "show all tools".into())
            .child(switch);
        v_flex()
            .child(self.toggle_row("Show all tools", &words, switch.into_any_element(), p))
            .into_any_element()
    }
}
