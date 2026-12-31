// Changed for Aere Agents.
//! Settings → Shortcuts: every shortcut, its keys, and a way to change them.
//! Click the keys, press the new ones (Esc cancels, ⌫ removes); they're saved
//! under `[ui.keys]` in config.toml and work straight away.

use super::SettingsView;
use crate::buttons;
use crate::keymap::{self, Problem, SHORTCUTS};
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_config::SettingValue;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct ShortcutsPage {
    /// The shortcut waiting for its new keys.
    recording: Option<&'static str>,
    /// Why keys that were pressed aren't a shortcut's now. It stands under that one's row.
    told: Option<Told>,
    /// Takes the next keystroke (before any shortcut can act on it).
    _listening: Option<Subscription>,
}

struct Told {
    id: &'static str,
    words: String,
    /// Another one has these keys: whether they swap.
    swap: Option<(&'static str, String)>,
}

impl ShortcutsPage {
    /// The keys are the window's own again.
    pub(super) fn stops(&mut self) {
        (self.recording, self._listening, self.told) = (None, None, None);
    }
}

/// What several shortcuts have in the file; `None`: nothing, so their default.
type Chosen = BTreeMap<&'static str, Option<String>>;

impl SettingsView {
    /// The next keys that are pressed are for this one, whatever they are: Esc leaves it as it is, ⌫ takes its keys away.
    fn record(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        let listening = cx.intercept_keystrokes(move |event, window, cx: &mut App| {
            let k = &event.keystroke;
            let plain = !k.modifiers.modified();
            let is = |keys: &[&str]| plain && keys.contains(&k.key.as_str());
            let (stops, removes) = (is(&["escape"]), is(&["backspace", "delete"]));
            let keys = keymap::from_keystroke(k, cx);
            // A modifier on its own: wait for the rest.
            if keys.is_none() && !stops && !removes {
                return;
            }
            cx.stop_propagation();
            let _ = view.update(cx, |this, cx| {
                let Some(id) = this.shortcuts.recording.take() else {
                    return;
                };
                // Dropped after this callback returns.
                let listener = this.shortcuts._listening.take();
                cx.defer(move |_| drop(listener));
                match keys {
                    _ if stops => {}
                    _ if removes => this.remove_keys(id, window, cx),
                    Some(keys) => this.give_keys(id, keys, cx),
                    None => {}
                }
                cx.notify();
            });
        });
        self.shortcuts.recording = Some(id);
        self.shortcuts.told = None;
        self.shortcuts._listening = Some(listening);
        cx.notify();
    }

    /// Keys that were pressed for a shortcut: its own now, or refused, or another one's, and nothing changes before the person said so.
    fn give_keys(&mut self, id: &'static str, keys: String, cx: &mut Context<Self>) {
        let Some(problem) = keymap::problem(id, &keys, cx) else {
            self.shortcuts.told = None;
            return self.set_keys(id, SettingValue::Str(keys), cx);
        };
        let words = problem.message(id, &keys, cx);
        let swap = match problem {
            Problem::Taken(other) => Some((other, keys)),
            Problem::TypesText | Problem::Reserved(_) => None,
        };
        crate::reader::notes(words.clone());
        self.shortcuts.told = Some(Told { id, words, swap });
    }

    fn swap_keys(&mut self, cx: &mut Context<Self>) {
        let Some((id, (other, keys))) =
            (self.shortcuts.told.take()).and_then(|t| Some((t.id, t.swap?)))
        else {
            return;
        };
        let mut new = Chosen::new();
        if let Some(theirs) = keymap::swapped(id, other, &keys, cx) {
            new.insert(other, Some(theirs));
        }
        new.insert(id, Some(keys));
        self.write_keys(&new, cx);
    }

    pub(super) fn set_keys(
        &mut self,
        id: &'static str,
        value: SettingValue,
        cx: &mut Context<Self>,
    ) {
        let keys = match value {
            SettingValue::Str(keys) => Some(keys),
            _ => None,
        };
        self.write_keys(&[(id, keys)].into(), cx);
    }

    fn write_keys(&mut self, new: &Chosen, cx: &mut Context<Self>) {
        for (id, keys) in new {
            // Back to the default: no entry at all.
            let default = SHORTCUTS.iter().find(|s| s.id == *id);
            let default = default.map(|s| keymap::normalize(s.default_keys(cx)));
            let keys = keys
                .clone()
                .filter(|keys| default.as_ref() != Some(&keymap::normalize(keys)));
            let value = keys.map_or(SettingValue::Unset, SettingValue::Str);
            if !self.write(&["ui", "keys", id], value, false, cx) {
                return;
            }
        }
    }

    /// Changes them at once, and Undo is offered.
    fn change_keys(
        &mut self,
        said: String,
        new: Chosen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shortcuts.told = None;
        let now = |ids: &Chosen, cx: &App| -> Chosen {
            let all = keymap::chosen(cx);
            ids.keys().map(|id| (*id, all.get(*id).cloned())).collect()
        };
        let before = now(&new, cx);
        self.write_keys(&new, cx);
        let after = now(&new, cx);
        cx.notify();
        if before == after {
            return;
        }
        let view = cx.entity().downgrade();
        let undo = move |cx: &mut App| {
            _ = view.update(cx, |this, cx| {
                if now(&after, cx) != after {
                    this.error =
                        Some("Those keys were changed since, so they stay as they are.".into());
                    return cx.notify();
                }
                this.write_keys(&before, cx);
            });
        };
        let what = "shortcuts".to_owned();
        crate::project::shared::says_with_undo(said, what, "undo shortcut", undo, window, cx);
    }

    fn remove_keys(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let said = format!("Removed the shortcut for {}", label(id));
        self.change_keys(said, [(id, Some(String::new()))].into(), window, cx);
    }

    fn reset_keys(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // (Whatever was given its keys in a swap gives them back.)
        let mut new: Chosen = [(id, None)].into();
        new.extend(
            keymap::holds_default_of(id, cx)
                .into_iter()
                .map(|id| (id, None)),
        );
        let said = format!("Reset the shortcut for {}", label(id));
        self.change_keys(said, new, window, cx);
    }

    fn reset_all_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let custom = SHORTCUTS
            .iter()
            .filter(|s| s.is_shown(cx) && keymap::is_custom(s.id, cx));
        let new = custom.map(|s| (s.id, None)).collect();
        self.change_keys("Reset every shortcut".into(), new, window, cx);
    }

    pub(super) fn shortcuts_page(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let any_custom = SHORTCUTS
            .iter()
            .any(|s| s.is_shown(cx) && keymap::is_custom(s.id, cx));
        let narrow = self.narrow;
        let reset = buttons::flat("keys-reset-all", cx)
            .label("Reset All")
            .debug_selector(|| "reset all shortcuts".into())
            .disabled(!any_custom)
            .on_click(cx.listener(|this, _, window, cx| this.reset_all_keys(window, cx)))
            .into_any_element();
        let how = "Click a shortcut, then press the new keys. ⌫ removes it.";
        let how = super::look::row(how, "", reset, p);
        let mut page = self.boxes(p).child(how);
        for group in keymap::GROUPS {
            let fixed = keymap::FIXED.iter().filter(|(g, ..)| g == group);
            let fixed: Vec<_> = fixed.collect();
            let all = SHORTCUTS.iter().filter(|s| s.group == *group);
            let all: Vec<_> = all.filter(|s| s.is_shown(cx)).collect();
            if fixed.is_empty() && all.is_empty() {
                continue;
            }
            page = page.part(*group);
            for (_, label, keys) in fixed {
                let row = shortcut_row(label, None, fixed_keys(keys, narrow, p), narrow);
                page = page.child(self.lit(label, row.into_any_element(), p));
            }
            for s in all {
                page = page.child(self.editable_row(s, p, cx));
            }
        }
        page.into_any_element()
    }

    pub(super) fn editable_row(
        &self,
        s: &'static keymap::Shortcut,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = s.id;
        let recording = self.shortcuts.recording == Some(id);
        let keys = keymap::keys_for(id, cx);
        let custom = keymap::is_custom(id, cx);

        let narrow = self.narrow;
        let cap = h_flex()
            .id(SharedString::from(format!("keys-{id}")))
            .debug_selector(move || match recording {
                true => "a shortcut waits".into(),
                false => format!("shortcut {id}"),
            })
            .min_w(px(if narrow { 72. } else { 96. }))
            .h(px(28.))
            .px_2()
            .justify_center()
            .items_center()
            .rounded(px(7.))
            .border_1()
            .text_size(px(13.))
            .cursor_pointer()
            .map(|d| {
                if recording {
                    // The red cursor: it listens.
                    d.border_color(p.foreground)
                        .gap(px(6.))
                        .text_color(p.muted_foreground)
                        .child(div().w(px(3.)).h(px(16.)).bg(p.red))
                        .child("Type shortcut…")
                } else {
                    match &keys {
                        Some(k) => d
                            .border_color(p.border)
                            .bg(p.elevated)
                            .hover(|d| d.border_color(p.accent.opacity(0.6)))
                            .font_weight(FontWeight::MEDIUM)
                            .child(keymap::display(k)),
                        None => d
                            .border_color(p.border)
                            .border_dashed()
                            .text_color(p.muted_foreground)
                            .hover(|d| d.text_color(p.foreground))
                            .child("None"),
                    }
                }
            })
            .says(match (recording, &keys) {
                (true, _) => format!("{}: type the shortcut", s.label),
                (_, Some(keys)) => format!("{}: {}", s.label, keymap::display(keys)),
                _ => format!("{}: none", s.label),
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.shortcuts.recording == Some(id) {
                    this.shortcuts.stops();
                    cx.notify();
                } else {
                    this.record(id, cx);
                }
            }))
            // With the keyboard on it: Return records, as a press does.
            .on_key_down(
                cx.listener(move |this, e: &gpui_kit::KeyDownEvent, window, cx| {
                    let is_delete = matches!(e.keystroke.key.as_str(), "backspace" | "delete");
                    if is_delete && !e.keystroke.modifiers.modified() && !e.is_held {
                        cx.stop_propagation();
                        this.remove_keys(id, window, cx);
                    }
                }),
            );

        let reset = (custom && !recording).then(|| {
            buttons::flat(SharedString::from(format!("keys-reset-{id}")), cx)
                .label("Reset")
                .accessibility_label(format!("Reset {}", s.label))
                .debug_selector(move || format!("reset {id}"))
                .on_click(cx.listener(move |this, _, window, cx| this.reset_keys(id, window, cx)))
        });
        let controls = h_flex().gap_2().items_center().children(reset).child(cap);
        let told = self.shortcuts.told.as_ref().filter(|told| told.id == id);
        let told = told.map(|told| self.told_row(told, p, cx));
        let view = cx.entity().downgrade();
        let has_keys = keys.is_some();
        let row = shortcut_row(s.label, told, controls.into_any_element(), narrow)
            .id(SharedString::from(format!("shortcut-row-{id}")))
            .context_menu(move |menu, _, _| {
                let does = |act: fn(&mut Self, &'static str, &mut Window, &mut Context<Self>)| {
                    let view = view.clone();
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                        let view = view.clone();
                        // (After the menu, which has the keys until it is gone.)
                        window.defer(cx, move |window, cx| {
                            _ = view.update(cx, |this, cx| act(this, id, window, cx));
                        });
                    }
                };
                menu.item(
                    PopupMenuItem::new("Record New Keys…")
                        .on_click(does(|this, id, _, cx| this.record(id, cx))),
                )
                .item(
                    PopupMenuItem::new("Reset")
                        .disabled(!custom)
                        .on_click(does(Self::reset_keys)),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Remove Shortcut")
                        .disabled(!has_keys)
                        .on_click(does(Self::remove_keys)),
                )
            });
        self.lit(s.label, row.into_any_element(), p)
    }

    /// Why the keys weren't taken, and what can be done about it.
    fn told_row(&self, told: &Told, p: &Palette, cx: &Context<Self>) -> AnyElement {
        #[cfg(all(test, feature = "test-support"))]
        let words = div().debug_selector({
            let words = told.words.clone();
            move || words
        });
        #[cfg(not(all(test, feature = "test-support")))]
        let words = div();
        let answers = told.swap.is_some().then(|| {
            let swap = buttons::flat("keys-swap", cx)
                .label("Swap")
                .debug_selector(|| "swap keys".into())
                .on_click(cx.listener(|this, _, _, cx| this.swap_keys(cx)));
            let keep = buttons::flat("keys-keep", cx)
                .label("Keep Current")
                .debug_selector(|| "keep keys".into())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.shortcuts.told = None;
                    cx.notify();
                }));
            h_flex().gap_2().child(swap).child(keep)
        });
        v_flex()
            .gap_1p5()
            .pb_1()
            .text_size(px(12.))
            .text_color(p.muted_foreground)
            .child(
                words
                    .id("keys-told")
                    .reads(told.words.clone())
                    .child(told.words.clone()),
            )
            .children(answers)
            .into_any_element()
    }
}

fn label(id: &str) -> &'static str {
    let shortcut = SHORTCUTS.iter().find(|s| s.id == id);
    shortcut.map_or("", |s| s.label)
}

fn fixed_keys(keys: &str, narrow: bool, p: &Palette) -> AnyElement {
    h_flex()
        .gap_1()
        .items_center()
        .when(!narrow, |d| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.faint_foreground)
                    .mr_1()
                    .child("Built in"),
            )
        })
        .child(
            h_flex()
                .min_w(px(if narrow { 72. } else { 96. }))
                .h(px(28.))
                .px_2()
                .justify_center()
                .items_center()
                .rounded(px(7.))
                .bg(p.muted)
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted_foreground)
                .child(keymap::display(keys)),
        )
        .into_any_element()
}

/// `told` stands under it.
fn shortcut_row(
    label: &str,
    told: Option<AnyElement>,
    control: AnyElement,
    narrow: bool,
) -> gpui_kit::Div {
    let row = h_flex()
        .gap(if narrow { px(12.) } else { px(24.) })
        .items_center()
        .min_h(px(42.))
        .py(px(6.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .child(label.to_owned()),
        )
        .child(div().flex_shrink_0().child(control));
    v_flex().child(row).children(told)
}
