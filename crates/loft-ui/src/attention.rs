// Changed for Aere Agents.
//! Getting the person's attention while they work elsewhere: the Dock badge
//! counts the chats that wait for them, and a notification says which one
//! needs them or is done. A press on it opens that chat, and it goes when it
//! is answered.

use crate::command_text::words_on_a_line;
use crate::store::AppStore;
use gpui_kit::{App, BorrowAppContext as _, Global, WeakEntity};
use loft_protocol::{ProjectId, ThreadId};
use std::collections::HashMap;
use tokio::sync::mpsc;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub(crate) use web::{is_in_front, watch};

/// So long a title and what stands under it may be.
const TITLE: usize = 60;
const BODY: usize = 120;

/// Where a press leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    Thread(ThreadId),
    Project(ProjectId),
}

/// Something to tell the person who isn't looking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Whose it is: a newer one of the same key takes its place.
    pub key: String,
    pub title: String,
    pub body: String,
    pub opens: Opens,
}

struct Shown {
    opens: Opens,
    store: WeakEntity<AppStore>,
    /// The SSH host whose chat it is.
    remote: Option<String>,
}

/// The notifications of this app that are still there.
struct Notices {
    shown: HashMap<String, Shown>,
    post: Box<dyn Post>,
}

impl Global for Notices {}

/// The computer's own notifications.
trait Post {
    /// In the place of the one with this key, if it is still there.
    fn show(&mut self, key: &str, title: &str, body: &str, cx: &App);
    fn withdraw(&mut self, key: &str, cx: &App);
}

/// GPUI's, which it has for the Mac and for Windows (on Linux its can't be taken back).
#[cfg(not(any(target_os = "linux", target_arch = "wasm32")))]
struct Gpui;

#[cfg(not(any(target_os = "linux", target_arch = "wasm32")))]
impl Post for Gpui {
    fn show(&mut self, key: &str, title: &str, body: &str, cx: &App) {
        cx.show_system_notification(gpui_kit::SystemNotification {
            tag: key.to_owned().into(),
            title: title.to_owned().into(),
            body: body.to_owned().into(),
            actions: Vec::new(),
        });
    }

    fn withdraw(&mut self, key: &str, cx: &App) {
        cx.dismiss_system_notification(key);
    }
}

/// As the app starts, before it has a window. Nothing is asked of the person
/// and nothing runs before the first notification.
pub fn init(cx: &mut App) {
    // (Windows wants to know whose they are.)
    cx.set_app_identity("dev.sanskar.aere-agents", "Aere Agents");
    let (pressed, mut presses) = mpsc::unbounded_channel::<String>();
    #[cfg(target_os = "linux")]
    let post = Box::new(linux::Desktop::new(pressed));
    #[cfg(target_arch = "wasm32")]
    let post = Box::new(web::Browser::new(pressed));
    #[cfg(not(any(target_os = "linux", target_arch = "wasm32")))]
    let post = {
        // (A tag that isn't ours is passed over in `press`.)
        cx.on_system_notification_response(move |response, _| {
            _ = pressed.send(response.tag.to_string());
        });
        Box::new(Gpui)
    };
    // (Tests of the window say nothing on the desktop they run on.)
    #[cfg(all(test, feature = "test-support"))]
    let post = {
        drop(post);
        Box::new(testing::Paper::default())
    };
    start(post, cx);
    cx.spawn(async move |cx| {
        while let Some(key) = presses.recv().await {
            cx.update(|cx| press(&key, cx));
        }
    })
    .detach();
}

fn start(post: Box<dyn Post>, cx: &mut App) {
    cx.set_global(Notices {
        shown: HashMap::new(),
        post,
    });
}

/// Tell the person, unless the app is in front of them.
pub fn tell(notice: Notice, store: WeakEntity<AppStore>, remote: Option<String>, cx: &mut App) {
    if crate::windows::is_in_front(cx) || !cx.has_global::<Notices>() {
        return;
    }
    let Notice {
        key,
        title,
        body,
        opens,
    } = notice;
    let title = words_on_a_line(&title, TITLE);
    let body = words_on_a_line(&body, BODY);
    platform::bounce();
    cx.update_global::<Notices, _>(|notices, cx| {
        notices.post.show(&key, &title, &body, cx);
        let shown = Shown {
            opens,
            store,
            remote,
        };
        notices.shown.insert(key, shown);
    });
}

/// What the engine calls `key` in a project, among all that are shown.
pub fn key_in(project: &ProjectId, key: &str) -> String {
    format!("{project}/{key}")
}

/// All that its engine said of this project.
pub fn withdraw_all_of(project: &ProjectId, cx: &mut App) {
    let start = key_in(project, "");
    let keys = |notices: &Notices| {
        let its = notices.shown.keys().filter(|key| key.starts_with(&start));
        its.cloned().collect::<Vec<_>>()
    };
    let keys = cx.try_global::<Notices>().map(keys).unwrap_or_default();
    for key in keys {
        withdraw(&key, cx);
    }
}

/// The chats of which `store` told, each with the key of that.
pub fn chats_told_by(store: gpui_kit::EntityId, cx: &App) -> Vec<(String, ThreadId)> {
    let shown = cx.try_global::<Notices>().map(|notices| &notices.shown);
    let its = (shown.into_iter().flatten()).filter(|(_, one)| one.store.entity_id() == store);
    its.filter_map(|(key, one)| match &one.opens {
        Opens::Thread(id) => Some((key.clone(), id.clone())),
        Opens::Project(_) => None,
    })
    .collect()
}

/// It is answered, seen or gone.
pub fn withdraw(key: &str, cx: &mut App) {
    if !(cx.try_global::<Notices>()).is_some_and(|notices| notices.shown.contains_key(key)) {
        return;
    }
    cx.update_global::<Notices, _>(|notices, cx| {
        notices.shown.remove(key);
        notices.post.withdraw(key, cx);
    });
}

/// Something of the app itself, which leads nowhere: a press on it opens the app.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn say(key: &str, title: &str, body: &str, cx: &mut App) {
    if cx.has_global::<Notices>() {
        cx.update_global::<Notices, _>(|notices, cx| notices.post.show(key, title, body, cx));
    }
}

/// Also one that was said before this start of the app.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn take_back(key: &str, cx: &mut App) {
    if cx.has_global::<Notices>() {
        cx.update_global::<Notices, _>(|notices, cx| notices.post.withdraw(key, cx));
    }
}

/// The person pressed one: its chat, in the window that told of it, or another that shows the same engine.
fn press(key: &str, cx: &mut App) {
    let pressed = (cx.try_global::<Notices>())
        .and_then(|notices| notices.shown.get(key))
        .map(|shown| {
            (
                shown.opens.clone(),
                shown.store.clone(),
                shown.remote.clone(),
            )
        });
    let Some((opens, store, remote)) = pressed else {
        return;
    };
    withdraw(key, cx);
    if let Some(store) = crate::windows::bring_to_front(&store, remote, cx) {
        store.update(cx, |store, cx| store.opens(opens, cx));
    }
}

/// Show `count` on the Dock icon (`0` clears it).
pub fn set_badge(count: usize) {
    platform::set_badge(count);
}

/// On web, request browser Notification permission once on a user gesture.
pub fn request_browser_permission() {
    #[cfg(target_arch = "wasm32")]
    web::request_permission();
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
    use objc2_foundation::NSString;

    pub fn set_badge(count: usize) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
        NSApplication::sharedApplication(mtm)
            .dockTile()
            .setBadgeLabel(label.as_deref());
    }

    pub fn bounce() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        NSApplication::sharedApplication(mtm)
            .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    pub fn set_badge(count: usize) {
        #[cfg(target_arch = "wasm32")]
        super::web::set_badge(count);
        let _ = count;
    }

    pub fn bounce() {}
}

/// Stands in for the computer's own notifications.
#[cfg(all(test, feature = "test-support"))]
pub(crate) mod testing {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What there is to see: the key, the title and what stands under it.
    pub(crate) type Seen = Rc<RefCell<Vec<(String, String, String)>>>;

    thread_local! {
        static SHOWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// How many were shown in this test, those in the place of another too.
    pub(crate) fn shown() -> usize {
        SHOWN.get()
    }

    #[derive(Default)]
    pub(super) struct Paper(Seen);

    impl Post for Paper {
        fn show(&mut self, key: &str, title: &str, body: &str, cx: &App) {
            self.withdraw(key, cx);
            SHOWN.set(SHOWN.get() + 1);
            let notice = (key.to_owned(), title.to_owned(), body.to_owned());
            self.0.borrow_mut().push(notice);
        }

        fn withdraw(&mut self, key: &str, _: &App) {
            self.0.borrow_mut().retain(|(shown, ..)| shown != key);
        }
    }

    pub(crate) fn on_paper(cx: &mut App) -> Seen {
        let seen = Seen::default();
        start(Box::new(Paper(seen.clone())), cx);
        seen
    }

    pub(crate) fn press(key: &str, cx: &mut App) {
        super::press(key, cx);
    }
}
