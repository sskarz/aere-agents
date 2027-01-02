// Changed for Aere Agents: new here.
//! Agents go on once the app is closed. They are the engine's, so nothing here keeps them alive: this keeps the person told. On a Mac, quitting
//! while an agent works closes the windows and takes the app out of the Dock, and its mark stands in the menu bar until they are done. With
//! the switch in Settings ▸ Your Machines off, and with "Quit Aere" in that menu, the engine goes with the app, unless another one is open on
//! it. "Quit and Stop Agents" ends it for all.
//!
//! Everything here follows what the engine says ([`Work`]); without a change nothing runs but one timer, once the last agent is done.

use crate::attention;
use crate::store::{AppStore, Before};
use crate::windows::{self, AppEnv};
use gpui_kit::{
    ActivityGuard, App, AppContext as _, BorrowAppContext as _, Entity, Global, Subscription, Task,
};
use loft_protocol::waits::{self, Work, quoted};
use loft_protocol::{ProjectId, ShutdownReason, Thread, ThreadId, ThreadStatus};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
// Tests have a desk on paper in its place.
#[cfg_attr(all(test, feature = "test-support"), allow(dead_code))]
mod mac;
#[cfg(all(test, feature = "test-support"))]
mod tests;

/// So long nothing may be at work before the app goes: longer than a coordinator waits before it reads its threads' reports.
const IDLE: Duration = Duration::from_secs(180);
/// Work that comes and goes at once isn't shown.
const SETTLES: Duration = Duration::from_millis(300);
/// The notification is on its way for a moment.
const TOLD: Duration = Duration::from_secs(1);
/// So long the engine has to say what goes on.
const ANSWERS: Duration = Duration::from_secs(10);

const DONE: &str = "aere.done";
/// So many chats have an "Answer" of their own, with so much of their name.
const MOST_ANSWERS: usize = 5;
const NAME: usize = 40;

/// What the mark shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Shown {
    work: Work,
    waiting: Vec<(ThreadId, String)>,
    /// An agent works right now, or waits for something here.
    is_at_work: bool,
}

/// A line of its menu. (Only a Mac has a place for it so far.)
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Says(String),
    Press(String, Pressed),
    Between,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pressed {
    Open,
    Answer(ThreadId),
    /// The engine goes with it. `stops`: also from another app that is open on it, so that the agents stop.
    Quit {
        stops: bool,
    },
}

impl Shown {
    fn of(store: &AppStore) -> Self {
        // (In a project that was put away nothing goes on by itself.)
        let is_away = |id: &ProjectId| {
            let mut all = store.workspace.projects.iter();
            all.any(|project| project.id == *id && project.is_archived)
        };
        let works =
            |thread: &&Thread| thread.status == ThreadStatus::Running || thread.is_waiting();
        let threads = (store.workspace.threads.iter())
            .filter(|one| works(one) || waits::asks_you(one) || !is_away(&one.project_id));
        let is_shared = store.machines.lets_in == Some(true);
        let waiting = threads.clone().filter(|thread| waits::asks_you(thread));
        let name = |thread| quoted(&store.title_of(thread), NAME).unwrap_or("a chat".into());
        Shown {
            is_at_work: threads.clone().any(|one| works(&one)),
            work: Work::of(threads, is_shared),
            waiting: (waiting.take(MOST_ANSWERS))
                .map(|thread| (thread.id.clone(), name(thread)))
                .collect(),
        }
    }

    /// Something to stay for.
    fn stays(&self) -> bool {
        self.work.is_any() || self.work.is_shared
    }

    /// Beside the mark: how many work or wait.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn count(&self) -> String {
        match self.work.working + self.work.needs_you {
            0 => String::new(),
            many => many.to_string(),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn rows(&self) -> Vec<Row> {
        let answer = |(id, name): &(ThreadId, String)| {
            Row::Press(format!("Answer {name}"), Pressed::Answer(id.clone()))
        };
        let quit = match self.work.is_any() {
            true => "Quit and Stop Agents",
            false => "Quit Aere",
        };
        (std::iter::once(Row::Says(self.work.line())))
            .chain(self.waiting.iter().map(answer))
            .chain([
                Row::Between,
                Row::Press("Open Aere".into(), Pressed::Open),
                Row::Press(
                    quit.into(),
                    Pressed::Quit {
                        stops: self.work.is_any(),
                    },
                ),
            ])
            .collect()
    }
}

/// The computer's part.
trait Desk {
    /// It has a place for the mark.
    fn has_mark(&self) -> bool;
    fn shows(&mut self, shown: Option<&Shown>);
    /// The app leaves the Dock, and whatever was in front before it is again.
    fn leaves(&mut self, cx: &mut App);
    fn comes_back(&mut self, cx: &mut App);
    fn quits(&mut self, cx: &mut App);
    /// The engine and its agents end too.
    fn stops_engine(&mut self, why: ShutdownReason, cx: &mut App);
}

/// Whether the app is out of the person's sight: they quit it and it stayed
/// for its agents, or the login item opened it quietly.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Away {
    InSight,
    Quit,
    AtLogin,
}

struct KeepWorking {
    desk: Box<dyn Desk>,
    away: Away,
    /// Agents worked since then, so there is something to tell when they are done.
    had_work: bool,
    /// "Your agents are done" may be there, also from before this start.
    may_have_told: bool,
    /// Pressed in the mark's menu: the engine goes with the app.
    stops: Option<ShutdownReason>,
    /// How the chats stood in the last window.
    stood: HashMap<ThreadId, Before>,
    /// What the engine says while there is no window.
    behind: Option<(Entity<AppStore>, Subscription)>,
    shown: Option<Shown>,
    settles: Option<Task<()>>,
    ends: Option<Task<()>>,
    /// The engine has to say what goes on.
    answers: Option<Task<()>>,
    /// Without a window macOS slows an app down. (The computer may still sleep.)
    awake: Option<ActivityGuard>,
}

impl Global for KeepWorking {}

pub(crate) fn init(cx: &mut App) {
    let (pressed, mut presses) = mpsc::unbounded_channel();
    #[cfg(all(test, feature = "test-support"))]
    let desk = {
        drop(pressed);
        tests::Paper::default()
    };
    #[cfg(not(all(test, feature = "test-support")))]
    let desk = Computer::new(pressed);
    start(Box::new(desk), cx);
    cx.spawn(async move |cx| {
        while let Some(what) = presses.recv().await {
            cx.update(|cx| press(what, cx));
        }
    })
    .detach();
    cx.on_window_closed(|cx, _| cx.defer(look)).detach();
    cx.on_app_quit(|cx| {
        let pressed = cx.global::<KeepWorking>().stops;
        if let Some(why) = pressed.or((!is_wanted(cx)).then_some(ShutdownReason::AppEnds)) {
            at_desk(cx, |desk, cx| desk.stops_engine(why, cx));
        }
        async {}
    })
    .detach();
}

/// The login item opened the app: come up out of sight with the engine on,
/// and let the mark say what goes on (on a Mac; elsewhere no mark shows).
pub(crate) fn comes_up_away(cx: &mut App) {
    if !cx.has_global::<KeepWorking>() {
        return;
    }
    cx.global_mut::<KeepWorking>().away = Away::AtLogin;
    at_desk(cx, |desk, cx| desk.leaves(cx));
    let Some((runtime, paths)) = cx
        .try_global::<AppEnv>()
        .map(|env| (env.runtime.clone(), env.paths.clone()))
    else {
        return;
    };
    cx.spawn(async move |cx| {
        // (The app's warm-up starts the daemon too; make sure it is up before
        // the store that stands in for the windows connects, which does not spawn.)
        let connected = crate::host::connect(
            runtime,
            paths,
            None,
            crate::store::BUILD,
            Some(crate::host::Behind::Again),
        )
        .await
        .is_ok();
        cx.update(|cx| {
            if !cx.has_global::<KeepWorking>() {
                return;
            }
            let waiting = cx.global::<KeepWorking>().behind.is_none();
            if connected && waiting && is_wanted(cx) && !finds_no_engine(cx) {
                follow(cx);
            }
            cx.defer(look);
        });
    })
    .detach();
}

fn start(desk: Box<dyn Desk>, cx: &mut App) {
    cx.set_global(KeepWorking {
        desk,
        away: Away::InSight,
        had_work: false,
        may_have_told: true,
        stops: None,
        stood: HashMap::new(),
        behind: None,
        shown: None,
        settles: None,
        ends: None,
        answers: None,
        awake: None,
    });
}

fn at_desk<R>(cx: &mut App, acts: impl FnOnce(&mut dyn Desk, &mut App) -> R) -> R {
    cx.update_global::<KeepWorking, _>(|it, cx| acts(&mut *it.desk, cx))
}

/// The switch in Settings. (Settings that can't be read stop nobody's agents.)
fn is_wanted(cx: &App) -> bool {
    let env = cx.try_global::<AppEnv>();
    let config = env.map(|env| crate::host::load_config(&env.paths));
    !matches!(config, Some(Ok(config)) if !config.threads.keep_working)
}

/// What the engine says. `None`: it hasn't said yet.
fn known(store: &Entity<AppStore>, cx: &App) -> Option<Shown> {
    let it = cx.global::<KeepWorking>();
    let store = store.read(cx);
    if !store.has_workspace() {
        return None;
    }
    let shown = Shown::of(store);
    // (An engine from before an update never says whether another device may come in.)
    let is_enough = it.shown.is_some() || it.had_work || shown.work.is_any();
    (is_enough || store.machines.lets_in.is_some()).then_some(shown)
}

fn known_behind(cx: &App) -> Option<Shown> {
    let (store, _) = cx.global::<KeepWorking>().behind.as_ref()?;
    known(store, cx)
}

/// Nothing runs here that could have anything at work.
fn finds_no_engine(cx: &App) -> bool {
    let behind = cx.global::<KeepWorking>().behind.as_ref();
    behind.is_some_and(|(store, _)| store.read(cx).finds_no_engine())
}

/// The last window is about to go.
pub(crate) fn goes(cx: &mut App) {
    let stood = windows::store_here(cx).map(|store| store.read(cx).all_stood());
    cx.global_mut::<KeepWorking>().stood = stood.unwrap_or_default();
}

/// The person quits. (Whoever has something unsaved was asked before.) The Dock's own Quit, logging out and a restart don't come by here:
/// then the app goes, and only the engine's agents go on.
pub(crate) fn quit(cx: &mut App) {
    let here = match windows::store_here(cx) {
        Some(store) => known(&store, cx),
        None => known_behind(cx),
    };
    let stays = cx.global::<KeepWorking>().desk.has_mark()
        && is_wanted(cx)
        && !finds_no_engine(cx)
        && here.as_ref().is_none_or(Shown::stays);
    if !stays {
        at_desk(cx, |desk, cx| desk.quits(cx));
        return;
    }
    windows::save_session(cx);
    goes(cx);
    let it = cx.global_mut::<KeepWorking>();
    // (It may end before what stands in for the windows hears of it.)
    it.had_work = here.is_some_and(|shown| shown.work.is_any());
    it.away = Away::Quit;
    for window in cx.windows() {
        _ = window.update(cx, |_, window, _| window.remove_window());
    }
    at_desk(cx, |desk, cx| desk.leaves(cx));
    let answers = cx.background_executor().timer(ANSWERS);
    let answers = cx.spawn(async move |cx| {
        answers.await;
        cx.update(|cx| {
            let it = cx.global::<KeepWorking>();
            if it.away == Away::Quit && it.shown.is_none() {
                at_desk(cx, |desk, cx| desk.quits(cx));
            }
        });
    });
    cx.global_mut::<KeepWorking>().answers = Some(answers);
    cx.defer(look);
}

fn press(what: Pressed, cx: &mut App) {
    match what {
        Pressed::Open => windows::come_back(cx),
        Pressed::Answer(id) => {
            let behind = cx.global::<KeepWorking>().behind.as_ref();
            let Some(store) = behind.map(|(store, _)| store.downgrade()) else {
                return;
            };
            if let Some(shows) = windows::bring_to_front(&store, None, cx) {
                shows.update(cx, |store, cx| {
                    store.opens(attention::Opens::Thread(id), cx)
                });
            }
        }
        Pressed::Quit { stops } => {
            cx.global_mut::<KeepWorking>().stops = Some(match stops {
                true => ShutdownReason::User,
                false => ShutdownReason::AppEnds,
            });
            at_desk(cx, |desk, cx| desk.quits(cx));
        }
    }
}

/// The person is back: whatever stood in for the windows goes.
pub(crate) fn comes_back(cx: &mut App) {
    let it = cx.global_mut::<KeepWorking>();
    (it.behind, it.settles, it.awake) = (None, None, None);
    (it.ends, it.answers) = (None, None);
    it.stood.clear();
    it.had_work = false;
    let was_shown = it.shown.take().is_some();
    let was_away = !matches!(
        std::mem::replace(&mut it.away, Away::InSight),
        Away::InSight
    );
    let may_have_told = std::mem::take(&mut it.may_have_told);
    let has_mark = it.desk.has_mark();
    if was_shown {
        at_desk(cx, |desk, _| desk.shows(None));
    }
    if was_away {
        at_desk(cx, |desk, cx| desk.comes_back(cx));
    }
    if may_have_told && has_mark {
        attention::take_back(DONE, cx);
    }
}

/// Brings the mark in line with what goes on.
pub(crate) fn look(cx: &mut App) {
    if !cx.has_global::<KeepWorking>() {
        return;
    }
    if !cx.windows().is_empty() {
        comes_back(cx);
        return;
    }
    let it = cx.global_mut::<KeepWorking>();
    it.settles = None;
    let is_away = it.away != Away::InSight;
    let is_quit = it.away == Away::Quit;
    let at_login = it.away == Away::AtLogin;
    if it.behind.is_none() {
        windows::all_closed(cx);
        let may_show = cx.global::<KeepWorking>().desk.has_mark();
        // (At login `comes_up_away` starts the engine itself first.)
        if !at_login && may_show && (is_away || is_wanted(cx)) {
            follow(cx);
        }
        return;
    }
    let Some(now) = known_behind(cx) else {
        return;
    };
    let (stays, is_any) = (now.stays(), now.work.is_any());
    let is_at_work = now.is_at_work;
    let reason = "Agents work while Aere is closed";
    // (Not for one that waits for the person, or for days until its plan's limit resets.)
    let nap = is_at_work.then(|| cx.background_executor().clone());
    let it = cx.global_mut::<KeepWorking>();
    if is_quit && !stays && it.shown.is_none() && !it.had_work {
        at_desk(cx, |desk, cx| desk.quits(cx));
        return;
    }
    it.had_work |= is_quit && is_any;
    it.awake = nap.map(|nap| match it.awake.take() {
        Some(awake) => awake,
        None => nap.prevent_app_nap(reason),
    });
    let next = (is_away || stays).then_some(now);
    let looks = |shown: &Option<Shown>| shown.clone().map(|shown| (shown.work, shown.waiting));
    let is_other = looks(&next) != looks(&it.shown);
    it.shown.clone_from(&next);
    if is_other {
        it.desk.shows(next.as_ref());
    }
    if !is_quit || stays {
        it.ends = None;
        // (It began again just as the app went.)
        if std::mem::take(&mut it.may_have_told) {
            attention::take_back(DONE, cx);
        }
    } else if it.ends.is_none() {
        let ends = cx.spawn(async move |cx| finish(cx).await);
        cx.global_mut::<KeepWorking>().ends = Some(ends);
    }
}

/// A connection of its own: the windows' followed the chats that were open in them.
fn follow(cx: &mut App) {
    let env = cx.global::<AppEnv>();
    let (runtime, paths) = (env.runtime.clone(), env.paths.clone());
    let stood = std::mem::take(&mut cx.global_mut::<KeepWorking>().stood);
    let store = cx.new(|cx| AppStore::behind(runtime, paths, stood, cx));
    let hears = cx.observe(&store, |_, cx| changed(cx));
    cx.global_mut::<KeepWorking>().behind = Some((store, hears));
}

/// The engine said something: mostly nothing that shows.
fn changed(cx: &mut App) {
    let it = cx.global::<KeepWorking>();
    if it.settles.is_some() {
        return;
    }
    if it.away != Away::InSight && finds_no_engine(cx) {
        at_desk(cx, |desk, cx| desk.quits(cx));
        return;
    }
    let now = known_behind(cx);
    if now.is_none() || now == it.shown {
        return;
    }
    // (The first time there is nothing it could take the place of.)
    if it.shown.is_none() {
        cx.defer(look);
        return;
    }
    let settles = cx.background_executor().timer(SETTLES);
    let settles = cx.spawn(async move |cx| {
        settles.await;
        cx.update(|cx| cx.defer(look));
    });
    cx.global_mut::<KeepWorking>().settles = Some(settles);
}

/// The agents are done, and the person quit long ago.
async fn finish(cx: &mut gpui_kit::AsyncApp) {
    cx.background_executor().timer(IDLE).await;
    cx.update(|cx| {
        let it = cx.global_mut::<KeepWorking>();
        if it.had_work {
            it.may_have_told = true;
            let body = "Aere has quit now too. Open it to read what they did.";
            attention::say(DONE, "Your agents are done", body, cx);
        }
    });
    cx.background_executor().timer(TOLD).await;
    cx.update(|cx| match known_behind(cx) {
        Some(now) if now.stays() => cx.defer(look),
        _ => at_desk(cx, |desk, cx| desk.quits(cx)),
    });
}

/// This computer.
#[cfg(not(all(test, feature = "test-support")))]
struct Computer {
    #[cfg(target_os = "macos")]
    mark: Option<mac::Mark>,
}

#[cfg(not(all(test, feature = "test-support")))]
impl Computer {
    #[cfg(target_os = "macos")]
    fn new(pressed: mpsc::UnboundedSender<Pressed>) -> Self {
        let mark = mac::Mark::new(pressed);
        Computer { mark }
    }

    #[cfg(not(target_os = "macos"))]
    fn new(_: mpsc::UnboundedSender<Pressed>) -> Self {
        Computer {}
    }
}

#[cfg(not(all(test, feature = "test-support")))]
impl Desk for Computer {
    fn has_mark(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.mark.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    fn shows(&mut self, shown: Option<&Shown>) {
        #[cfg(target_os = "macos")]
        if let Some(mark) = &mut self.mark {
            mark.shows(shown);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = shown;
    }

    fn leaves(&mut self, cx: &mut App) {
        cx.hide();
        cx.set_activation_policy(gpui_kit::ActivationPolicy::Accessory);
    }

    fn comes_back(&mut self, cx: &mut App) {
        cx.set_activation_policy(gpui_kit::ActivationPolicy::Regular);
        #[cfg(target_os = "macos")]
        mac::unhides();
    }

    fn quits(&mut self, cx: &mut App) {
        cx.quit();
    }

    /// Asked over a line of its own: at the app's end the windows' may be gone already.
    fn stops_engine(&mut self, why: ShutdownReason, cx: &mut App) {
        /// So long the app waits at its end.
        const HEARS: Duration = Duration::from_secs(2);
        let Some(env) = cx.try_global::<AppEnv>() else {
            return;
        };
        let paths = env.paths.clone();
        let (heard, hears) = std::sync::mpsc::channel();
        env.runtime.spawn(async move {
            let kind = loft_protocol::ClientKind::LocalUi;
            let stops = loft_client::Client::stop_daemon(&paths, kind, crate::store::BUILD, why);
            if let Err(err) = stops.await {
                tracing::info!(%err, "the engine goes on");
            }
            _ = heard.send(());
        });
        _ = hears.recv_timeout(HEARS);
    }
}
