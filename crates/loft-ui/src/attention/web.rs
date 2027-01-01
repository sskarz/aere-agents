// Changed for Aere Agents: new here.
//! Notifications of a browser tab: the browser's own.

use super::Post;
use gpui_kit::App;
use std::collections::HashMap;
use tokio::sync::mpsc::UnboundedSender;
use wasm_bindgen::{JsCast as _, closure::Closure};
use web_sys::{Notification, NotificationOptions, NotificationPermission};

/// How the tab is called without a count.
const NAME: &str = "Aere Agents";

/// With what a press on it runs, which must live as long.
type Shown = (Notification, Closure<dyn FnMut()>);

pub(super) struct Browser {
    pressed: UnboundedSender<String>,
    shown: HashMap<String, Shown>,
}

impl Browser {
    pub(super) fn new(pressed: UnboundedSender<String>) -> Self {
        Self {
            pressed,
            shown: HashMap::new(),
        }
    }
}

impl Post for Browser {
    fn show(&mut self, key: &str, title: &str, body: &str, cx: &App) {
        if Notification::permission() != NotificationPermission::Granted {
            return;
        }
        self.withdraw(key, cx);
        let options = NotificationOptions::new();
        options.set_body(body);
        options.set_tag(key);
        // (A browser on a phone has them only for a page that is installed.)
        let Ok(notice) = Notification::new_with_options(title, &options) else {
            return;
        };
        let (pressed, own) = (self.pressed.clone(), key.to_owned());
        let press = Closure::<dyn FnMut()>::new(move || {
            if let Some(window) = web_sys::window() {
                _ = window.focus();
            }
            _ = pressed.send(own.clone());
        });
        notice.set_onclick(Some(press.as_ref().unchecked_ref()));
        self.shown.insert(key.to_owned(), (notice, press));
    }

    fn withdraw(&mut self, key: &str, _: &App) {
        if let Some((notice, _press)) = self.shown.remove(key) {
            notice.set_onclick(None);
            notice.close();
        }
    }
}

pub(super) fn set_badge(count: usize) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    if count > 0 {
        document.set_title(&format!("({count}) {NAME}"));
    } else {
        document.set_title(NAME);
    }
}

pub(super) fn request_permission() {
    if Notification::permission() == NotificationPermission::Default {
        _ = Notification::request_permission();
    }
}

/// Whether the person looks at this tab.
pub(crate) fn is_in_front() -> bool {
    let document = web_sys::window().and_then(|w| w.document());
    document.is_some_and(|d| !d.hidden() && d.has_focus().unwrap_or(false))
}

/// `tell` runs whenever the tab may have come to the front or left it, for as long as the page is there.
pub(crate) fn watch(tell: impl Fn() + 'static) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let tell = Closure::<dyn Fn()>::new(tell);
    let run = tell.as_ref().unchecked_ref();
    _ = window.add_event_listener_with_callback("focus", run);
    _ = window.add_event_listener_with_callback("blur", run);
    if let Some(document) = window.document() {
        _ = document.add_event_listener_with_callback("visibilitychange", run);
    }
    // The page's own, and gone with it.
    tell.forget();
}
