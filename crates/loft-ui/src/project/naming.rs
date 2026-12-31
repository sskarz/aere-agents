// Changed for Aere Agents: new here.
//! A name typed over where it stands: a thread's in the list and over its chat, a project's in its header. Return or a press elsewhere keeps it,
//! Esc doesn't, and an empty one is none.

use crate::its_window::ItsWindow as _;
use crate::press::ClaimsPress as _;
use crate::theme::Palette;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, px,
};
use std::time::Duration;

/// A name has room for this much, as the engine keeps it.
const LONGEST: usize = 200;
/// A menu that closes gives the keyboard back to where it was opened, so long after its press.
const MENU_CLOSES: Duration = Duration::from_millis(60);

/// It is over, with another name or without one. Said once.
pub(crate) struct Named(pub Option<String>);

pub(crate) struct NameField {
    input: Entity<InputState>,
    was: String,
    size: f32,
    is_over: bool,
    /// The keyboard has been here.
    is_reached: bool,
    _watch: Subscription,
}

impl EventEmitter<Named> for NameField {}

impl NameField {
    pub fn new(name: String, size: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let was = name.clone();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(name, window, cx);
            input
        });
        let watch = cx.subscribe(&input, |this, _, event, cx| match event {
            InputEvent::PressEnter { .. } => this.end(true, cx),
            InputEvent::Focus => this.is_reached = true,
            InputEvent::Blur if this.is_reached => this.end(true, cx),
            _ => {}
        });
        let mut this = Self {
            input,
            was,
            size,
            is_over: false,
            is_reached: false,
            _watch: watch,
        };
        this.take_keys(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(MENU_CLOSES).await;
            _ = this.update_here(cx, |this, window, cx| {
                if !this.is_over && !this.has_keys(window, cx) {
                    this.take_keys(window, cx);
                }
            });
        })
        .detach();
        this
    }

    fn take_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..input.value().len(), cx);
        });
    }

    pub fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn end(&mut self, keeps: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_over, true) {
            return;
        }
        let typed = self.input.read(cx).value();
        cx.emit(Named(kept(&typed, &self.was).filter(|_| keeps)));
    }
}

/// The name that was typed, if it is one and another than before.
fn kept(typed: &str, was: &str) -> Option<String> {
    let words = typed.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = words.chars().take(LONGEST).collect();
    let name = name.trim_end();
    (!name.is_empty() && name != was).then(|| name.to_owned())
}

impl Render for NameField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let place = div().id("name");
        #[cfg(all(test, feature = "test-support"))]
        let place = place.debug_selector(|| "name field".into());
        place
            .key_context(super::KEY_CONTEXT)
            // A press elsewhere is as good as Return, also where nothing takes the keyboard.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.end(true, cx)))
            // (A press in it is no press on what it stands in.)
            .claims_press()
            .on_click(|_, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                cx.stop_propagation();
                this.end(false, cx);
            }))
            .w_full()
            .h(px(22.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .bg(p.muted)
            .child(
                Input::new(&self.input)
                    .appearance(false)
                    .text_size(px(self.size)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{LONGEST, kept};

    #[test]
    fn only_another_name_is_kept() {
        assert_eq!(
            kept("  Fix\n the  export ", "Old").as_deref(),
            Some("Fix the export")
        );
        assert_eq!(kept("   ", "Old"), None);
        assert_eq!(kept(" Old ", "Old"), None);
        assert_eq!(
            kept(&"é".repeat(1000), "Old").unwrap().chars().count(),
            LONGEST
        );
    }
}
