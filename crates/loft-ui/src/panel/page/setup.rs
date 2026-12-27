//! What a tab shows when the daemon's computer has no browser for it: a
//! button that sets one up, and how far that is.

use super::PageView;
use crate::browser_setup::{install_button, progress, set_up_button};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _, div};
use loft_protocol::{BrowserAppAction, BrowserSetup};

impl PageView {
    /// The daemon said there is none.
    pub(super) fn has_no_browser(&mut self, cx: &mut Context<Self>) {
        self.no_browser = Some(self.store.read(cx).browser_setup.ready);
        self.store
            .update(cx, |s, cx| s.browser_app(BrowserAppAction::Status, cx));
    }

    /// The store changed: open the page once a browser was set up.
    pub(super) fn follow_setup(&mut self, cx: &mut Context<Self>) {
        let Some(since) = self.no_browser else {
            return;
        };
        if self.store.read(cx).browser_setup.ready != since {
            self.no_browser = None;
            self.note = None;
        }
        cx.notify();
    }

    pub(super) fn setup_card(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let app = self.store.read(cx).browser_setup.app.clone();
        let setup = app
            .as_ref()
            .map(|app| app.setup.clone())
            .unwrap_or_default();
        let refused = app.and_then(|app| app.refused);
        let again = Button::new("browser-again")
            .cursor_pointer()
            .small()
            .label("Try again")
            .on_click(cx.listener(|this, _, _, cx| {
                this.no_browser = None;
                this.note = None;
                cx.notify();
            }));
        let (title, detail, control) = if crate::host::IS_WEB {
            let detail = "Set one up in the app on that computer.".to_owned();
            (
                "No browser there yet",
                Some(detail),
                again.into_any_element(),
            )
        } else if refused.is_some() {
            let buttons = h_flex()
                .gap_2()
                .child(install_button("browser-install").primary())
                .child(again.ghost());
            (
                "Install Google Chrome to see pages here",
                None,
                buttons.into_any_element(),
            )
        } else if setup.is_busy() {
            let bar = progress("browser-cancel", &setup, &self.store, p);
            ("Setting up a browser", None, bar)
        } else if let BrowserSetup::Failed { reason } = setup {
            let button = set_up_button("browser-set-up", "Try again", &self.store);
            (
                "The browser couldn't be set up",
                Some(reason),
                button.into_any_element(),
            )
        } else {
            let detail =
                "Downloads Google's Chrome (about 200 MB). Your own browser stays as it is.";
            let button = set_up_button("browser-set-up", "Set up browser", &self.store).primary();
            (
                "No browser yet",
                Some(detail.to_owned()),
                button.into_any_element(),
            )
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .child(
                Icon::new(IconName::Globe)
                    .large()
                    .text_color(p.faint_foreground),
            )
            .child(div().text_sm().text_color(p.foreground).child(title))
            .children(detail.map(|detail| {
                div()
                    .text_xs()
                    .text_center()
                    .text_color(p.muted_foreground)
                    .child(detail)
            }))
            .child(control)
            .into_any_element()
    }
}
