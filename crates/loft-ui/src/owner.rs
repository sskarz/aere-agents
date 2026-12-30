// Changed for Aere Agents: new here.
//! Whoever sits at this computer may be somebody else than its owner. Before something of another machine opens here that is as good as
//! sitting at that one too, macOS asks for Touch ID or the login password. Other systems have no question like that which an app can put.

#[cfg(all(not(test), target_os = "macos"))]
use futures::StreamExt as _;
#[cfg(all(not(test), target_os = "macos"))]
use gpui_kit::AsyncApp;
use gpui_kit::{App, AppContext as _, Entity, EventEmitter, Global, Task};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Whether this system can ask.
pub(crate) const CAN_ASK: bool = cfg!(target_os = "macos");

/// What the person chose about other machines' terminals, in every window of the same home alike.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Terminals {
    /// The owner is asked for before one opens.
    pub asks: bool,
    /// How much of a page they take under a chat.
    pub height: f32,
}

impl Default for Terminals {
    fn default() -> Self {
        Self {
            asks: true,
            height: 300.,
        }
    }
}

#[derive(Default)]
struct Kept(HashMap<PathBuf, Terminals>);

impl Global for Kept {}

fn file(home: &Path) -> PathBuf {
    home.join("ui-terminals.json")
}

pub(crate) fn terminals(home: &Path, cx: &mut App) -> Terminals {
    if let Some(kept) = cx.default_global::<Kept>().0.get(home) {
        return *kept;
    }
    let kept = crate::host::read(&file(home)).ok();
    let kept = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let kept = kept.unwrap_or_default();
    cx.global_mut::<Kept>().0.insert(home.to_owned(), kept);
    kept
}

pub(crate) fn keep_terminals(home: &Path, kept: Terminals, cx: &mut App) {
    if terminals(home, cx) == kept {
        return;
    }
    cx.global_mut::<Kept>().0.insert(home.to_owned(), kept);
    if let Ok(json) = serde_json::to_vec_pretty(&kept) {
        _ = crate::host::write(&file(home), &json);
    }
}

/// What answers in the system's place in a test.
#[cfg(test)]
pub(crate) struct StandIn(pub Box<dyn Fn(&str) -> bool>);

#[cfg(test)]
impl Global for StandIn {}

/// Whether it asks at all: a test says so itself.
pub(crate) fn can_ask(cx: &App) -> bool {
    #[cfg(test)]
    return cx.has_global::<StandIn>();
    #[cfg(not(test))]
    {
        _ = cx;
        CAN_ASK
    }
}

/// Asks whoever sits here to show that this computer is theirs. `reason` ends the sentence "Aere is trying to …".
pub(crate) fn is_here(reason: &str, cx: &App) -> Task<bool> {
    #[cfg(test)]
    return Task::ready(
        cx.try_global::<StandIn>()
            .is_none_or(|stand_in| (stand_in.0)(reason)),
    );
    #[cfg(all(not(test), target_os = "macos"))]
    {
        let mut answer = mac::ask(reason);
        cx.background_executor()
            .spawn(async move { answer.next().await == Some(true) })
    }
    #[cfg(all(not(test), not(target_os = "macos")))]
    {
        _ = (reason, cx);
        Task::ready(true)
    }
}

/// Who sits here, as far as the system tells. It says [`Left`] when nobody may be there any more: the screen was locked, the computer
/// sleeps, or it is another person's turn.
pub(crate) struct Seat;

pub(crate) struct Left;

impl EventEmitter<Left> for Seat {}

struct TheSeat(Entity<Seat>);

impl Global for TheSeat {}

/// One for the whole app. Where the system can't ask, nobody has to be watched either.
pub(crate) fn seat(cx: &mut App) -> Entity<Seat> {
    if let Some(seat) = cx.try_global::<TheSeat>() {
        return seat.0.clone();
    }
    let seat = cx.new(|_| Seat);
    #[cfg(all(not(test), target_os = "macos"))]
    {
        let (mut left, seat) = (mac::leaves(), seat.downgrade());
        cx.spawn(async move |cx: &mut AsyncApp| {
            while left.next().await.is_some() {
                if seat.update(cx, |_, cx| cx.emit(Left)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    cx.set_global(TheSeat(seat.clone()));
    seat
}

#[cfg(all(not(test), target_os = "macos"))]
mod mac {
    #![expect(
        unsafe_code,
        reason = "LocalAuthentication has no safe wrapper among our dependencies"
    )]

    use block2::RcBlock;
    use futures::channel::mpsc;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSError, NSNotification, NSNotificationCenter, NSString};
    use std::ptr::NonNull;

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {}

    /// `LAPolicyDeviceOwnerAuthentication`: Touch ID, or the login password.
    const OWNER: isize = 2;

    pub(super) fn ask(reason: &str) -> mpsc::UnboundedReceiver<bool> {
        let (told, answer) = mpsc::unbounded();
        // SAFETY: `new` gives an object that is ours.
        let context: Option<Retained<AnyObject>> = unsafe { msg_send![class!(LAContext), new] };
        let Some(context) = context else {
            return answer;
        };
        let nowhere: *mut *mut NSError = std::ptr::null_mut();
        // SAFETY: an `NSInteger` and an error that may be null, as it is declared.
        let can: Bool = unsafe { msg_send![&*context, canEvaluatePolicy: OWNER, error: nowhere] };
        if !can.as_bool() {
            return answer;
        }
        // (It is let go when that is answered, so the question goes with it.)
        let asked = context.clone();
        let block = RcBlock::new(move |is_here: Bool, _: *mut NSError| {
            let _ = told.unbounded_send(is_here.as_bool());
            let _ = &asked;
        });
        let reason = NSString::from_str(reason);
        // SAFETY: the block takes a `BOOL` and an error, is copied by the context, holds only what may go to another thread, and is
        // called once on a queue of the context's.
        unsafe {
            let _: () = msg_send![&*context, evaluatePolicy: OWNER, localizedReason: &*reason, reply: &*block];
        }
        answer
    }

    pub(super) fn leaves() -> mpsc::UnboundedReceiver<()> {
        let (told, heard) = mpsc::unbounded();
        let follow = |center: &NSNotificationCenter, name: &str| {
            let told = told.clone();
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                let _ = told.unbounded_send(());
            });
            let name = NSString::from_str(name);
            // SAFETY: the block takes the notification and may be called on any thread. The observer is never taken away: it is wanted for as
            // long as the app runs.
            unsafe {
                let observer: Option<Retained<AnyObject>> = msg_send![
                    center,
                    addObserverForName: &*name,
                    object: std::ptr::null::<AnyObject>(),
                    queue: std::ptr::null::<AnyObject>(),
                    usingBlock: &*block
                ];
                std::mem::forget(observer);
            }
        };
        let own = NSWorkspace::sharedWorkspace().notificationCenter();
        follow(&own, "NSWorkspaceWillSleepNotification");
        follow(&own, "NSWorkspaceSessionDidResignActiveNotification");
        // SAFETY: the one that is there for the whole system, a kind of notification center.
        let all: Option<Retained<NSNotificationCenter>> =
            unsafe { msg_send![class!(NSDistributedNotificationCenter), defaultCenter] };
        if let Some(all) = all {
            follow(&all, "com.apple.screenIsLocked");
        }
        heard
    }
}
