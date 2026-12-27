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
    Request, RequestId, Response, ThreadId,
};
use serde_json::json;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// An update that couldn't be fetched is tried again no sooner than this.
const UPDATE_AGAIN: Duration = Duration::from_secs(60 * 60);
/// Where the person gets Chrome, where a downloaded one won't run.
const INSTALL: &str = "google.com/chrome";
/// What a card's `detail` says when a yes sets up a browser.
const SETS_UP: &str = "sets_up";

/// Starts a program once: why it doesn't run.
pub type Trial =
    Arc<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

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
}

impl Default for BrowserParts {
    fn default() -> Self {
        Self {
            installed: Arc::new(pages::installed_browsers),
            source: None,
            platform: Platform::here(),
            refused: aere_chrome::refused(Path::new("/proc")),
            trial: Arc::new(|program| Box::pin(async move { pages::try_browser(&program).await })),
        }
    }
}

/// The set-up that runs, if one does, and how it stands.
pub(crate) struct Setup {
    copies: Option<Arc<Copies>>,
    source: Option<Arc<dyn Source>>,
    refused: Option<Refusal>,
    trial: Trial,
    pub(crate) run: Mutex<Option<Run>>,
    stands: watch::Sender<BrowserSetup>,
    offers: Mutex<HashMap<ThreadId, Offer>>,
    /// When the last look for a newer version failed.
    update_failed: Mutex<Option<Instant>>,
}

pub(crate) struct Run {
    stop: Arc<AtomicBool>,
    /// Asked for by the person, who sees how far it is. An update isn't.
    seen: bool,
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
        let copies = dir
            .zip(parts.platform)
            .map(|(dir, platform)| Arc::new(Copies::new(dir, platform)));
        if let Some(copies) = copies.clone() {
            // Usually a look at one folder.
            std::thread::spawn(move || copies.clear());
        }
        Self {
            copies,
            source: parts.source.clone(),
            refused: parts.refused,
            trial: parts.trial.clone(),
            run: Mutex::default(),
            stands: watch::channel(BrowserSetup::Idle).0,
            offers: Mutex::default(),
            update_failed: Mutex::default(),
        }
    }

    pub fn copies(&self) -> Option<&Arc<Copies>> {
        self.copies.as_ref()
    }

    /// Why none can be set up here.
    fn impossible(&self) -> Option<String> {
        if let Some(refusal) = self.refused {
            return Some(refusal.to_string());
        }
        (self.source.is_none() || self.copies.is_none())
            .then(|| "No browser can be downloaded here.".to_owned())
    }

    /// Start setting up the newest Chrome, unless that goes on already.
    fn begin(self: &Arc<Self>, seen: bool) {
        let (Some(copies), Some(source)) = (self.copies.clone(), self.source.clone()) else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut run = lock(&self.run);
            if let Some(on) = &*run {
                if on.seen || !seen {
                    return;
                }
                // The person comes before an update.
                on.stop.store(true, Ordering::Relaxed);
            }
            *run = Some(Run {
                stop: stop.clone(),
                seen,
            });
            if seen {
                self.stands
                    .send_replace(BrowserSetup::Downloading { done: 0, total: 0 });
            }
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
        stop: &Arc<AtomicBool>,
        seen: bool,
        runtime: &tokio::runtime::Handle,
    ) -> Result<(), Error> {
        let newest = aere_chrome::newest(source)?;
        if !seen && copies.current().is_some_and(|c| c.version >= newest) {
            copies.looked(unix_now());
            return Ok(());
        }
        let job = Job {
            source,
            stop,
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
            start: &|program| runtime.block_on((self.trial)(program.to_owned())),
        };
        let done = copies.set_up(newest, &job);
        match &done {
            // Tomorrow again: every try is the whole download.
            Ok(_) | Err(Error::Damaged(_) | Error::DoesNotStart(_)) => copies.looked(unix_now()),
            Err(_) => {}
        }
        let copy = done?;
        tracing::info!(version = %copy.version, "a browser was set up");
        Ok(())
    }

    /// Whether `stop` is that of the set-up that runs, seen by the person.
    fn is_seen(run: &Option<Run>, stop: &Arc<AtomicBool>) -> bool {
        run.as_ref()
            .is_some_and(|on| on.seen && Arc::ptr_eq(&on.stop, stop))
    }

    fn say(&self, stop: &Arc<AtomicBool>, stands: BrowserSetup) {
        let run = lock(&self.run);
        if Self::is_seen(&run, stop) {
            self.stands.send_replace(stands);
        }
    }

    fn ended(&self, stop: &Arc<AtomicBool>, done: Result<(), Error>) {
        if let Err(err) = &done {
            tracing::warn!(%err, "no browser was set up");
        }
        let mut run = lock(&self.run);
        if Self::is_seen(&run, stop) {
            self.stands.send_replace(match done {
                Ok(()) | Err(Error::Stopped) => BrowserSetup::Idle,
                Err(err) => BrowserSetup::Failed {
                    reason: err.to_string(),
                },
            });
        } else if done.is_err() {
            *lock(&self.update_failed) = Some(Instant::now());
        }
        // Not one that began since.
        if run.as_ref().is_some_and(|on| Arc::ptr_eq(&on.stop, stop)) {
            *run = None;
        }
    }

    /// Stop what runs. The person sees it end at once, also while it waits
    /// for a server.
    pub fn cancel(&self) {
        if let Some(run) = lock(&self.run).take() {
            run.stop.store(true, Ordering::Relaxed);
        }
        self.stands.send_replace(BrowserSetup::Idle);
    }

    /// Wait until the set-up the person asked for has ended.
    async fn finish(&self) -> Result<(), String> {
        let mut stands = self.stands.subscribe();
        let stands = stands.wait_for(|stands| !stands.is_busy()).await;
        match stands.as_deref() {
            Ok(BrowserSetup::Failed { reason }) => Err(reason.clone()),
            _ if self.copies().is_some_and(|c| c.current().is_some()) => Ok(()),
            _ => Err("The download was stopped.".into()),
        }
    }

    /// Whether to look for a newer version now.
    fn update_due(&self) -> bool {
        let failed = *lock(&self.update_failed);
        !failed.is_some_and(|at| at.elapsed() < UPDATE_AGAIN)
            && self.copies().is_some_and(|c| c.look_due(unix_now()))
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
                self.setup.begin(true);
                self.answer_browser_cards().await;
            }
            BrowserAppAction::Cancel => self.setup.cancel(),
            BrowserAppAction::Remove => {
                self.setup.cancel();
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

    /// The person said yes in the app: that answers the cards that ask.
    async fn answer_browser_cards(self: &Arc<Self>) {
        let open = self.with_store(|s| s.open_requests()).unwrap_or_default();
        for request in open.into_iter().filter(sets_up_a_browser) {
            let answer = Request::RespondRequest {
                thread_id: request.thread_id,
                request_id: request.id,
                decision: DecisionKind::AllowOnce,
                reply: None,
            };
            // Answered or gone meanwhile is as good.
            let _ = Box::pin(self.handle(answer)).await;
        }
    }

    /// Whether a yes to this request sets up a browser.
    pub(crate) fn asks_for_a_browser(
        &self,
        thread: &ThreadId,
        request: &RequestId,
    ) -> CoreResult<bool> {
        let requests = self.with_store(|s| s.requests(thread))?;
        Ok(requests
            .iter()
            .any(|r| r.id == *request && sets_up_a_browser(r)))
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
                SETS_UP: "browser",
            });
            let options = vec![DecisionKind::AllowOnce, DecisionKind::Deny];
            let title = "set up a browser".to_owned();
            match self.ask_agent_with(thread, title, detail, options).await {
                Ok(Some(DecisionKind::AllowOnce)) => {}
                Ok(Some(_)) => return None,
                Ok(None) => return Some(Err(crate::internal("the turn ended"))),
                Err(err) => return Some(Err(err)),
            }
        }
        // It may have been set up, or installed, while the card was up.
        let configured = self.config().browser.executable;
        let there = self.pages.programs().current(configured.as_deref()).is_ok();
        if !there {
            self.setup.begin(true);
        }
        let done = if there {
            Ok(())
        } else {
            self.setup.finish().await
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

fn sets_up_a_browser(request: &loft_protocol::RuntimeRequest) -> bool {
    request.detail.get(SETS_UP).is_some()
}
