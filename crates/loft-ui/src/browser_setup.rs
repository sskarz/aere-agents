//! Setting up a browser where the daemon's computer has none: what the
//! Browser tab (`panel/page/setup.rs`) and Settings ▸ Browser show of it.
//! The daemon does the work (`Request::BrowserApp`); this asks how far it is
//! while it goes on, and not at all otherwise.

use crate::store::{AppStore, StoreEvent};
use crate::theme::Palette;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    Task, div, px, relative,
};
use loft_protocol::{
    BrowserApp, BrowserAppAction, BrowserSetup, DecisionKind, ErrorBody, Request, Response,
    RuntimeRequest,
};
use std::time::Duration;

/// Where the person gets Chrome, where a downloaded one won't run.
pub(crate) const INSTALL: &str = "https://www.google.com/chrome/";
const ASK_EVERY: Duration = Duration::from_millis(250);

/// What this window knows of the browser.
#[derive(Default)]
pub struct BrowserState {
    /// `None` until the daemon was asked.
    pub app: Option<BrowserApp>,
    /// Counts the answers that there is a browser to use.
    pub ready: u64,
    /// The last question wasn't answered: the connection may have gone.
    lost: bool,
    /// Asks again in a moment.
    asking: Option<Task<()>>,
    /// Set up from the chat, where nothing else shows how far it is.
    toast: bool,
}

/// How much of the bar is full.
fn share(setup: &BrowserSetup) -> f32 {
    match setup {
        BrowserSetup::Downloading { done, total } if *total > 0 => {
            0.9 * (*done as f64 / *total as f64) as f32
        }
        BrowserSetup::Unpacking => 0.93,
        BrowserSetup::Starting => 0.98,
        _ => 0.0,
    }
}

/// Whether this window may give that answer: a browser signed in to that
/// computer says no to setting one up there, never yes.
pub(crate) fn may_answer(request: &RuntimeRequest, decision: DecisionKind) -> bool {
    use DecisionKind::{AllowOnce, AllowSession};
    let is_yes = matches!(decision, AllowOnce | AllowSession);
    !(crate::host::IS_WEB && is_yes && request.sets_up_a_browser())
}

impl AppStore {
    /// Ask the daemon about the browser, or to do something about it.
    pub fn browser_app(&mut self, action: BrowserAppAction, cx: &mut Context<Self>) {
        // Not for a browser signed in to that computer to decide.
        if crate::host::IS_WEB {
            return;
        }
        self.request_result(
            Request::BrowserApp { action },
            cx,
            move |store, result, cx| {
                store.on_browser_app(action, result, cx);
            },
        );
    }

    /// The person said yes to the card in a chat.
    pub(crate) fn browser_allowed(&mut self, cx: &mut Context<Self>) {
        self.browser_setup.toast = true;
        cx.emit(StoreEvent::Progress {
            message: Some("Setting up a browser…".into()),
        });
        self.browser_app(BrowserAppAction::Status, cx);
    }

    fn on_browser_app(
        &mut self,
        action: BrowserAppAction,
        result: Result<Response, ErrorBody>,
        cx: &mut Context<Self>,
    ) {
        let app = match result {
            Ok(Response::BrowserApp { app }) => app,
            Ok(_) => return,
            Err(err) => {
                self.browser_setup.app = None;
                self.browser_setup.lost = true;
                self.end_browser_toast(cx);
                if action != BrowserAppAction::Status {
                    self.fail(err.message, cx);
                    // How it stands now.
                    self.browser_app(BrowserAppAction::Status, cx);
                }
                cx.notify();
                return;
            }
        };
        let state = &mut self.browser_setup;
        state.lost = false;
        let was_busy = state.app.as_ref().is_some_and(|app| app.setup.is_busy());
        let busy = app.setup.is_busy();
        let ended = was_busy && !busy;
        let set_up = app.copy.clone().filter(|_| ended && app.program.is_some());
        let failed = match &app.setup {
            BrowserSetup::Failed { reason } if state.toast => Some(reason.clone()),
            _ => None,
        };
        let there = !busy && app.program.is_some();
        state.ready += u64::from(there);
        let changed = there || state.app.as_ref() != Some(&app);
        state.app = Some(app);
        if busy {
            state.asking = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ASK_EVERY).await;
                let _ = this.update(cx, |store, cx| {
                    store.browser_app(BrowserAppAction::Status, cx)
                });
            }));
        } else {
            self.end_browser_toast(cx);
        }
        if let Some(copy) = set_up {
            cx.emit(StoreEvent::Notify {
                message: format!("Chrome {} is set up, from {}.", copy.version, copy.from),
                error: false,
            });
        }
        if let Some(reason) = failed {
            self.fail(reason, cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// Connected again: what was under way goes on there without us.
    pub(crate) fn browser_after_reconnect(&mut self, cx: &mut Context<Self>) {
        let state = &self.browser_setup;
        if state.lost || state.app.as_ref().is_some_and(|app| app.setup.is_busy()) {
            self.browser_app(BrowserAppAction::Status, cx);
        }
    }

    fn end_browser_toast(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.browser_setup.toast) {
            cx.emit(StoreEvent::Progress { message: None });
        }
    }
}

/// How far it is, and a way to stop it.
pub(crate) fn progress(
    id: &'static str,
    setup: &BrowserSetup,
    store: &Entity<AppStore>,
    p: &Palette,
) -> AnyElement {
    let store = store.clone();
    h_flex()
        .gap_3()
        .items_center()
        .child(
            div()
                .w(px(160.))
                .h(px(4.))
                .rounded_full()
                .bg(p.border)
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(p.accent)
                        .w(relative(share(setup))),
                ),
        )
        .child(
            Button::new(id)
                .cursor_pointer()
                .ghost()
                .small()
                .label("Cancel")
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, cx| s.browser_app(BrowserAppAction::Cancel, cx));
                }),
        )
        .into_any_element()
}

/// The button that starts it.
pub(crate) fn set_up_button(
    id: &'static str,
    label: impl Into<SharedString>,
    store: &Entity<AppStore>,
) -> Button {
    let store = store.clone();
    Button::new(id)
        .cursor_pointer()
        .small()
        .label(label)
        .on_click(move |_, _, cx| {
            store.update(cx, |s, cx| s.browser_app(BrowserAppAction::SetUp, cx));
        })
}

/// For a computer that takes only an installed browser.
pub(crate) fn install_button(id: &'static str) -> Button {
    Button::new(id)
        .cursor_pointer()
        .small()
        .label("Get Google Chrome")
        .on_click(|_, _, cx| crate::file_links::open_outside(INSTALL, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_only_grows() {
        let fetched = |done| BrowserSetup::Downloading { done, total: 100 };
        let shares: Vec<f32> = [
            BrowserSetup::Downloading { done: 0, total: 0 },
            fetched(50),
            fetched(100),
            BrowserSetup::Unpacking,
            BrowserSetup::Starting,
        ]
        .iter()
        .map(share)
        .collect();
        assert!(shares.is_sorted_by(|a, b| a < b), "{shares:?}");
        assert_eq!((shares[0], shares[1]), (0.0, 0.45));
        assert!(shares[4] < 1.0);
    }
}
