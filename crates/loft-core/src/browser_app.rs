// Changed for Aere Agents: new here.
//! Setting up a browser for agents' pages where there is none: Google's own
//! Chrome, downloaded into `<home>/private/chrome` (`aere-chrome`), kept up
//! to date while it is used, and deleted again when the person says so.
//!
//! The first download starts with the person's yes and nothing else: a press
//! in the app on this computer, or their answer there to the card an agent's
//! first page puts up. Only looking for a newer version of a Chrome that was
//! set up and is in use happens by itself (`[browser] keep_updated`).

use crate::agent_limits::refused;
use crate::pages::{self, Installed};
use crate::{Core, CoreResult, lock};
use aere_chrome::{Copies, Error, Job, Platform, Refusal, Source, Step};
use loft_protocol::{
    BrowserApp, BrowserAppAction, BrowserCopy, BrowserSetup, DecisionKind, ErrorBody, ErrorCode,
    RequestId, RequestStatus, Response, RuntimeRequest, SETS_UP_BROWSER, ThreadId,
};
use serde_json::json;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{Notify, watch};

/// An update that couldn't be fetched is tried again no sooner than this, in
/// seconds.
const UPDATE_AGAIN: u64 = 60 * 60;
/// Where the person gets Chrome, where a downloaded one won't run.
const INSTALL: &str = "google.com/chrome";

/// Starts a program once, with a folder for what it writes, and says why it
/// doesn't run. Told to stop it ends the program, and what it says then
/// doesn't matter.
pub type Trial = Arc<dyn Fn(PathBuf, PathBuf, Arc<Stop>) -> Tried + Send + Sync>;
pub type Tried = Pin<Box<dyn Future<Output = Result<(), Unfit>> + Send>>;

/// Why a Chrome that was downloaded doesn't run. In words for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfit {
    pub reason: String,
    /// It is this computer: no other download would do better, an installed
    /// Chrome does.
    pub here: bool,
}

/// What setting up a browser needs of this computer.
#[derive(Clone)]
pub struct BrowserParts {
    pub installed: Installed,
    /// The way to Google. `None`: nothing is downloaded (tests).
    pub source: Option<Arc<dyn Source>>,
    pub platform: Option<Platform>,
    /// Why a downloaded Chrome won't do here.
    pub refused: Option<Refusal>,
    pub trial: Trial,
    /// Seconds since 1970.
    pub clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl Default for BrowserParts {
    fn default() -> Self {
        Self {
            installed: Arc::new(pages::installed_browsers),
            source: None,
            platform: Platform::here(),
            refused: aere_chrome::refused(Path::new("/proc")),
            trial: Arc::new(|program, writes_to, stop| {
                Box::pin(async move { pages::try_browser(&program, &writes_to, &stop).await })
            }),
            clock: Arc::new(unix_now),
        }
    }
}

/// The set-up that runs, if one does, and how it stands.
pub(crate) struct Setup {
    copies: Option<Arc<Copies>>,
    source: Option<Arc<dyn Source>>,
    /// Why none can be set up here, also as it was found out by trying.
    refused: Mutex<Option<String>>,
    trial: Trial,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub(crate) run: Mutex<Option<Run>>,
    /// How many threads are at it: one that was stopped ends a moment later.
    at_work: watch::Sender<usize>,
    /// How many take the browser away just now: until then none is set up.
    /// Changed with `run` held.
    closed: AtomicUsize,
    stands: watch::Sender<BrowserSetup>,
    offers: Mutex<HashMap<ThreadId, Offer>>,
    /// When the last look for a newer version failed.
    update_failed: Mutex<Option<u64>>,
}

pub(crate) struct Run {
    stop: Arc<Stop>,
    /// Asked for by the person, who sees how far it is. An update isn't.
    seen: bool,
}

/// The person doesn't want it any more.
#[derive(Default)]
pub struct Stop {
    now: AtomicBool,
    /// For the trial, which looks at nothing else.
    told: Notify,
}

impl Stop {
    /// Until that is so, for everyone who waits: at once if it is already.
    pub async fn told(&self) {
        // (Before the look: else what comes in between is missed.)
        let told = self.told.notified();
        if !self.now.load(Ordering::SeqCst) {
            told.await;
        }
    }

    /// For what looks at it now and then.
    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.now
    }

    pub(crate) fn stop(&self) {
        self.now.store(true, Ordering::SeqCst);
        self.told.notify_waiters();
    }
}

/// While it lives no browser is set up.
struct Closed<'a>(&'a Setup);

impl Drop for Closed<'_> {
    fn drop(&mut self) {
        let _run = lock(&self.0.run);
        self.0.closed.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What became of asking a thread's person.
enum Offer {
    /// It goes on; how it ended comes here.
    Open(watch::Receiver<Option<Result<(), ErrorBody>>>),
    /// Not again in this turn.
    Declined,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl Setup {
    pub fn new(parts: &BrowserParts, dir: Option<PathBuf>) -> Self {
        let should_clear = dir.as_ref().is_some_and(|d| d.is_dir());
        let copies = dir
            .zip(parts.platform)
            .map(|(dir, platform)| Arc::new(Copies::new(dir, platform)));
        if should_clear && let Some(copies) = copies.clone() {
            // Usually a look at one folder.
            std::thread::spawn(move || copies.clear());
        }
        Self {
            copies,
            source: parts.source.clone(),
            refused: Mutex::new(parts.refused.map(|refusal| refusal.to_string())),
            trial: parts.trial.clone(),
            clock: parts.clock.clone(),
            run: Mutex::default(),
            at_work: watch::channel(0).0,
            closed: AtomicUsize::new(0),
            stands: watch::channel(BrowserSetup::Idle).0,
            offers: Mutex::default(),
            update_failed: Mutex::default(),
        }
    }

    pub fn copies(&self) -> Option<&Arc<Copies>> {
        self.copies.as_ref()
    }

    /// Why none can be set up here.
    pub(crate) fn impossible(&self) -> Option<String> {
        if let Some(why) = &*lock(&self.refused) {
            return Some(why.clone());
        }
        (self.source.is_none() || self.copies.is_none())
            .then(|| "No browser can be downloaded here.".to_owned())
    }

    /// Start setting up the newest Chrome, unless that goes on already.
    fn begin(self: &Arc<Self>, seen: bool) {
        let (Some(copies), Some(source)) = (self.copies.clone(), self.source.clone()) else {
            return;
        };
        let stop = Arc::new(Stop::default());
        {
            let mut run = lock(&self.run);
            if self.closed.load(Ordering::Relaxed) > 0 {
                return;
            }
            if let Some(on) = &*run {
                if on.seen || !seen {
                    return;
                }
                // The person comes before an update.
                on.stop.stop();
            }
            *run = Some(Run {
                stop: stop.clone(),
                seen,
            });
            if seen {
                self.stands
                    .send_replace(BrowserSetup::Downloading { done: 0, total: 0 });
            }
            self.at_work.send_modify(|threads| *threads += 1);
        }
        let setup = self.clone();
        let runtime = tokio::runtime::Handle::current();
        // A thread of its own: the daemon doesn't wait for it to end.
        let started = std::thread::Builder::new()
            .name("browser-setup".into())
            .spawn({
                let stop = stop.clone();
                move || {
                    let done = setup.work(&copies, &*source, &stop, seen, &runtime);
                    setup.ended(&stop, done);
                }
            });
        if let Err(err) = started {
            self.ended(&stop, Err(Error::Disk(err)));
        }
    }

    fn work(
        &self,
        copies: &Copies,
        source: &dyn Source,
        stop: &Arc<Stop>,
        seen: bool,
        runtime: &tokio::runtime::Handle,
    ) -> Result<(), Error> {
        let newest = aere_chrome::newest(source)?;
        let job = Job {
            source,
            stop: &stop.now,
            heard: &|step| {
                self.say(
                    stop,
                    match step {
                        Step::Fetching { done, size } => {
                            BrowserSetup::Downloading { done, total: size }
                        }
                        Step::Unpacking => BrowserSetup::Unpacking,
                        Step::Starting => BrowserSetup::Starting,
                    },
                );
            },
            start: &|program, writes_to| {
                let (program, writes_to) = (program.to_owned(), writes_to.to_owned());
                let tried = (self.trial)(program, writes_to, stop.clone());
                runtime.block_on(tried).map_err(|unfit| {
                    if unfit.here {
                        *lock(&self.refused) = Some(unfit.reason.clone());
                    }
                    unfit.reason
                })
            },
        };
        let done = if seen {
            copies.set_up(newest, &job).map(Some)
        } else {
            copies.update(newest, &job)
        };
        // Else tomorrow again: every try may be the whole download.
        if !matches!(done, Err(Error::Stopped | Error::Unreachable(_))) {
            copies.looked((self.clock)());
        }
        if let Some(copy) = done? {
            tracing::info!(version = %copy.version, "a browser was set up");
        }
        Ok(())
    }

    /// Whether `stop` is that of the set-up that runs, seen by the person.
    fn is_seen(run: &Option<Run>, stop: &Arc<Stop>) -> bool {
        run.as_ref()
            .is_some_and(|on| on.seen && Arc::ptr_eq(&on.stop, stop))
    }

    fn say(&self, stop: &Arc<Stop>, stands: BrowserSetup) {
        let run = lock(&self.run);
        if Self::is_seen(&run, stop) {
            self.stands.send_replace(stands);
        }
    }

    fn ended(&self, stop: &Arc<Stop>, done: Result<(), Error>) {
        if let Err(err) = &done {
            tracing::warn!(%err, "no browser was set up");
        }
        let failed = !matches!(done, Ok(()) | Err(Error::Stopped));
        let mut run = lock(&self.run);
        if Self::is_seen(&run, stop) {
            self.stands.send_replace(match done {
                Ok(()) | Err(Error::Stopped) => BrowserSetup::Idle,
                Err(err) => BrowserSetup::Failed {
                    reason: err.to_string(),
                },
            });
        } else if failed {
            *lock(&self.update_failed) = Some((self.clock)());
        }
        // Not one that began since.
        if run.as_ref().is_some_and(|on| Arc::ptr_eq(&on.stop, stop)) {
            *run = None;
        }
        self.at_work.send_modify(|threads| *threads -= 1);
    }

    /// Stop what runs. The person sees it end at once, also while it waits
    /// for a server.
    pub fn cancel(&self) {
        let mut run = lock(&self.run);
        self.stop(&mut run);
    }

    fn stop(&self, run: &mut Option<Run>) {
        if let Some(run) = run.take() {
            run.stop.stop();
        }
        self.stands.send_replace(BrowserSetup::Idle);
    }

    /// Stop what runs, and wait until nothing is at it any more.
    async fn close(&self) -> Closed<'_> {
        let closed = {
            let mut run = lock(&self.run);
            self.stop(&mut run);
            self.closed.fetch_add(1, Ordering::Relaxed);
            Closed(self)
        };
        let mut at_work = self.at_work.subscribe();
        // Its sender is ours, so this ends in no other way.
        let _ = at_work.wait_for(|threads| *threads == 0).await;
        closed
    }

    /// How it stands once nothing the person sees is under way.
    async fn stood(&self) -> BrowserSetup {
        let mut stands = self.stands.subscribe();
        let stands = stands.wait_for(|stands| !stands.is_busy()).await;
        stands.map(|stands| stands.clone()).unwrap_or_default()
    }

    /// Whether to look for a newer version now.
    fn update_due(&self) -> bool {
        let now = (self.clock)();
        let failed = *lock(&self.update_failed);
        !failed.is_some_and(|at| at <= now && now - at < UPDATE_AGAIN)
            && self.copies().is_some_and(|c| c.look_due(now))
    }

    pub fn turn_ended(&self, thread: &ThreadId) {
        let mut offers = lock(&self.offers);
        if matches!(offers.get(thread), Some(Offer::Declined)) {
            offers.remove(thread);
        }
    }
}

impl Core {
    /// `Request::BrowserApp`.
    pub(crate) async fn browser_app(
        self: &Arc<Self>,
        action: BrowserAppAction,
    ) -> CoreResult<Response> {
        match action {
            BrowserAppAction::Status => {}
            BrowserAppAction::SetUp => {
                if let Some(why) = self.setup.impossible() {
                    return Err(ErrorBody::new(ErrorCode::Unsupported, why));
                }
                self.begin_browser();
                self.answer_browser_cards().await;
            }
            BrowserAppAction::Cancel => self.setup.cancel(),
            BrowserAppAction::Remove => {
                // Before the pages are kept waiting.
                let _closed = self.setup.close().await;
                self.pages.remove_copy().await.map_err(|err| {
                    crate::internal(format!("The browser couldn't be deleted: {err}"))
                })?;
            }
        }
        Ok(Response::BrowserApp {
            app: self.browser_app_now(),
        })
    }

    fn browser_app_now(&self) -> BrowserApp {
        let configured = self.config().browser.executable;
        let program = self.pages.programs().current(configured.as_deref());
        let copies = self.setup.copies();
        let used = matches!((&program, copies), (Ok(p), Some(copies)) if copies.holds(p));
        BrowserApp {
            problem: match &program {
                Err(err) if err.code != ErrorCode::NoBrowser => Some(err.message.clone()),
                _ => None,
            },
            program: program.ok().map(|p| p.display().to_string()),
            copy: copies.and_then(|c| c.current()).map(|copy| BrowserCopy {
                version: copy.version.to_string(),
                from: aere_chrome::FROM.to_owned(),
                used,
            }),
            setup: self.setup.stands.borrow().clone(),
            refused: self.setup.impossible(),
        }
    }

    /// Whether there is a browser to use, as far as is known.
    fn has_browser(&self) -> bool {
        let configured = self.config().browser.executable;
        let program = self.pages.programs().current(configured.as_deref());
        program.is_ok()
    }

    /// The person said yes. One may have been installed or set up since
    /// they were asked.
    pub(crate) fn begin_browser(self: &Arc<Self>) {
        if self.has_browser() {
            return;
        }
        self.setup.begin(true);
        // Another chat's agent may ask just as this begins: once there is a
        // browser, nothing is left to ask about.
        let core = self.clone();
        tokio::spawn(async move {
            core.setup.stood().await;
            if core.has_browser() {
                core.answer_browser_cards().await;
            }
        });
    }

    /// The person said yes, in the app or on a card: that answers all cards
    /// that ask, whichever chats they are in.
    pub(crate) async fn answer_browser_cards(self: &Arc<Self>) {
        let open = self.with_store(|s| s.open_requests()).unwrap_or_default();
        for request in open.into_iter().filter(sets_up_a_browser) {
            // Answered or gone meanwhile is as good. It begins nothing: the
            // person may have stopped what they just began.
            let (thread, yes) = (request.thread_id, DecisionKind::AllowOnce);
            let _ = self
                .respond(&thread, request.id, yes, None, None, false)
                .await;
        }
    }

    /// Whether a yes to this request, which is open, sets up a browser.
    pub(crate) fn asks_for_a_browser(
        &self,
        thread: &ThreadId,
        request: &RequestId,
    ) -> CoreResult<bool> {
        let requests = self.with_store(|s| s.requests(thread))?;
        Ok(requests
            .iter()
            .any(|r| r.id == *request && r.status == RequestStatus::Open && sets_up_a_browser(r)))
    }

    /// An agent of `thread` wants a page and there is no browser: ask the
    /// person, and set one up if they say yes. Once for however many of its
    /// commands wait; full access is asked too.
    pub(crate) async fn offer_browser(self: &Arc<Self>, thread: &ThreadId) -> CoreResult<()> {
        if let Some(why) = self.setup.impossible() {
            return Err(ErrorBody::new(
                ErrorCode::NoBrowser,
                format!(
                    "There is no browser that works on this computer, and none can be set up \
                     by itself. {why} Ask the user to install Google Chrome ({INSTALL}) there, \
                     then try again."
                ),
            ));
        }
        let declined = || {
            refused(
                "The user declined setting up a browser, so there are no pages. Don't try \
                 another way; ask them what they want instead."
                    .into(),
            )
        };
        let mut ended = {
            let mut offers = lock(&self.setup.offers);
            match offers.get(thread) {
                Some(Offer::Declined) => return Err(declined()),
                Some(Offer::Open(ended)) => ended.clone(),
                None => {
                    let (say, ended) = watch::channel(None);
                    offers.insert(thread.clone(), Offer::Open(ended.clone()));
                    // A task of its own: the answer counts, and the download
                    // goes on, whoever stops waiting for it.
                    let (core, thread) = (self.clone(), thread.clone());
                    tokio::spawn(async move {
                        let done = core.set_up_if_allowed(&thread).await;
                        let mut offers = lock(&core.setup.offers);
                        let done = match done {
                            Some(done) => {
                                offers.remove(&thread);
                                done
                            }
                            None => {
                                offers.insert(thread, Offer::Declined);
                                Err(declined())
                            }
                        };
                        drop(offers);
                        say.send_replace(Some(done));
                    });
                    ended
                }
            }
        };
        match ended.wait_for(Option::is_some).await.as_deref() {
            Ok(Some(done)) => done.clone(),
            _ => Err(crate::internal("setting up a browser was cut short")),
        }
    }

    /// `None`: the person said no.
    async fn set_up_if_allowed(self: &Arc<Self>, thread: &ThreadId) -> Option<CoreResult<()>> {
        // While one is being set up there is nothing left to ask.
        if !self.setup.stands.borrow().is_busy() {
            let detail = json!({
                "decision_reason": "Downloads Google's own Chrome, about 200 MB, for agents' \
                                    pages. Your browser stays as it is.",
                SETS_UP_BROWSER: true,
            });
            let options = vec![DecisionKind::AllowOnce, DecisionKind::Deny];
            let title = "set up a browser".to_owned();
            match self
                .ask_agent_with(thread, title, detail, options, |_| ())
                .await
            {
                Ok(Some(DecisionKind::AllowOnce)) => {}
                Ok(Some(_)) => return None,
                Ok(None) => return Some(Err(crate::internal("the turn ended"))),
                Err(err) => return Some(Err(err)),
            }
        }
        // It began with the yes (`begin_browser`), and never here: it may
        // have been stopped since.
        let done = match self.setup.stood().await {
            _ if self.has_browser() => Ok(()),
            BrowserSetup::Failed { reason } => Err(reason),
            _ => Err("The download was stopped.".to_owned()),
        };
        Some(done.map_err(|why| {
            ErrorBody::new(
                ErrorCode::NoBrowser,
                format!("The browser couldn't be set up. {why} Tell the user."),
            )
        }))
    }

    /// Look for a newer version of the Chrome that was set up, if it is the
    /// one in use and a day has gone by.
    pub(crate) fn update_browser(&self) {
        let config = self.config().browser;
        if self.setup.source.is_none() || !config.keep_updated() || !self.setup.update_due() {
            return;
        }
        let program = self.pages.programs().current(config.executable.as_deref());
        if let (Ok(program), Some(copies)) = (program, self.setup.copies())
            && copies.holds(&program)
        {
            self.setup.begin(false);
        }
    }

    pub(crate) fn browser_thread_deleted(&self, thread: &ThreadId) {
        lock(&self.setup.offers).remove(thread);
    }
}

fn sets_up_a_browser(request: &RuntimeRequest) -> bool {
    request.sets_up_a_browser()
}
