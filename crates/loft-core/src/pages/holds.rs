//! What a tab loads is held back until its agent may use the site
//! (ADR-0017 §11; the person's answers are `crate::sites`).
//!
//! The browser itself is asked to pause every document before its request
//! goes out (`Fetch.enable` on the browser, not on a page), so it doesn't
//! matter what sends a tab somewhere: a command, a link, a form, a redirect,
//! a script, or a window a page opens. Whose doing it is ([`Use`]) decides:
//!
//! - A site the agent may use, or a tab no agent drives: it loads.
//! - The person's: it loads, and the agent is locked out of the tab until it
//!   may use the site: every command asks first where the tab is
//!   ([`Agent::enter`]). It is theirs if they sent the tab to that address,
//!   if they clicked or typed in the tab a moment ago ([`THEIRS`]; at any
//!   time while the agent has handed it to them), or if no agent has used
//!   the page, or one that could send it on ([`Group`]), since they went
//!   there. So is a page's loading itself again once the agent is done,
//!   unless a page of another tab could be behind it.
//! - The agent's, while its command runs or just after ([`AFTERMATH`]): the
//!   person is asked, the request waits, and so does the agent's command,
//!   this one or the next.
//! - Any other time it was the page's own idea: it doesn't load, and the
//!   agent is told.
//!
//! Frames of other sites load, or half the web would ask: the profile keeps
//! no cookies for a site inside another's page (`chrome::prepare`). The
//! exceptions, where a sign-in or this computer's network would show, are
//! left out of a page the agent uses ([`Browser::frame_loads`]), and asked
//! about where they were there first ([`Frames`]). Acting in a frame (a
//! press, keys, a helper script) asks for the frame's own site.
//!
//! A site's service worker would answer for its pages without a request to
//! pause, and a page loaded ahead of time would be shown without one, so
//! neither is let in. A window nobody can be asked about is closed.

use super::automation::{Agent, Driver};
use super::cdp::Questioning;
use super::human::Point;
use super::{Browser, Page, automation, lock};
use crate::sites::{Gate, Site};
use loft_page_script::{BrowserError, SCRIPT_TIMEOUT};
use loft_protocol::{PageId, ThreadId};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// How often a command that waits for an answer looks whether its tab is
/// still there.
const STILL_THERE: Duration = Duration::from_millis(250);

/// What a page does this soon after a command is still that command's doing:
/// a sign-in button that asks its server first, then sends the tab on.
const AFTERMATH: Duration = Duration::from_secs(5);

/// What a page does this soon after the person clicked or typed in it is
/// theirs.
const THEIRS: Duration = Duration::from_secs(10);

/// A page without a web address comes up at most this long after its first
/// frame asks for something.
const JUST_NOW: Duration = Duration::from_secs(1);

/// The browser-wide `Fetch.enable`: documents, and the few requests that
/// are no page's resource (a service worker's script is among them).
pub(super) fn patterns() -> Value {
    let of = |scheme: &str, kind: &str| json!({ "urlPattern": format!("{scheme}://*"), "resourceType": kind });
    json!({ "patterns": [
        of("http", "Document"),
        of("https", "Document"),
        of("http", "Other"),
        of("https", "Other"),
    ] })
}

/// Windows whose pages opened one another. A page can send on any window of
/// its group, so what an agent did in one counts for all of them.
#[derive(Default)]
struct Group {
    /// How many show a page an agent has used.
    agents: AtomicUsize,
    /// Commands running in one of them, and when the last one ended.
    running: AtomicUsize,
    done: Mutex<Option<Instant>>,
}

/// What a page has in frames that an agent could learn more from than a
/// stranger ([`shows_more`]), and since when.
#[derive(Default)]
pub(super) struct Frames {
    sites: HashMap<Site, Instant>,
    /// Frames known to be this page's, by id.
    own: HashMap<String, Instant>,
}

impl Frames {
    /// The page that was there before `then` is gone.
    fn forget_before(&mut self, then: Instant) {
        self.sites.retain(|_, since| *since >= then);
        self.own.retain(|_, since| *since >= then);
    }
}

/// More frames than a page shows: ids of older ones are forgotten, and it
/// is as if nobody knew whose they are ([`Browser::stray_loads`]).
const MANY_FRAMES: usize = 1000;

/// Who uses a tab, and what it waits for.
#[derive(Default)]
pub(super) struct Hold {
    /// What the agent that drives the tab has to pass (`None`: no agent
    /// did, or one that needn't).
    gate: Mutex<Option<Arc<dyn Gate>>>,
    group: Mutex<Arc<Group>>,
    /// An agent has used the page the tab shows (counted in the group).
    agents_page: AtomicBool,
    /// When the person last did something in the tab.
    acted: Mutex<Option<Instant>>,
    /// The address the person is sending the tab to.
    sent: Mutex<Option<String>>,
    frames: Mutex<Frames>,
    /// Loads that wait for an answer.
    asking: watch::Sender<usize>,
}

/// A command runs, until this goes.
pub(super) struct Running(Arc<Group>);

impl Drop for Running {
    fn drop(&mut self) {
        *lock(&self.0.done) = Some(Instant::now());
        self.0.running.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Hold {
    /// The person did something in the tab.
    pub fn used_by_person(&self) {
        *lock(&self.acted) = Some(Instant::now());
    }

    /// The person sends the tab to `url` (`None`: that is over).
    pub fn sent_by_person(&self, url: Option<&str>) {
        if url.is_some() {
            self.used_by_person();
        }
        *lock(&self.sent) = url.map(address);
    }

    /// Whether `url` is where the person is sending the tab. It is so once.
    fn person_sent(&self, url: &str) -> bool {
        let mut sent = lock(&self.sent);
        let theirs = sent.as_deref() == Some(address(url).as_str());
        if theirs {
            *sent = None;
        }
        theirs
    }

    pub fn running(&self) -> Running {
        let group = lock(&self.group).clone();
        group.running.fetch_add(1, Ordering::Relaxed);
        Running(group)
    }

    /// Whether an agent has used the page the tab shows.
    pub fn is_agents(&self, agents: bool) {
        if self.agents_page.swap(agents, Ordering::Relaxed) != agents {
            let count = &lock(&self.group).agents;
            if agents {
                count.fetch_add(1, Ordering::Relaxed);
            } else {
                count.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    /// The tab was opened by a page of `opener`'s.
    pub fn join(&self, opener: &Hold) {
        *lock(&self.gate) = lock(&opener.gate).clone();
        let agents = opener.agents_near();
        self.is_agents(false);
        *lock(&self.group) = lock(&opener.group).clone();
        self.is_agents(agents);
    }

    /// What the window had in frames before it was a tab.
    pub fn take_frames(&self, popup: &Popup) {
        let before = std::mem::take(&mut *lock(&popup.frames));
        lock(&self.frames).sites.extend(before.sites);
    }

    /// Whether no other tab's page could send this one somewhere.
    fn is_alone(&self) -> bool {
        Arc::strong_count(&lock(&self.group)) == 1
    }

    /// Whether an agent has used this page, or one that could send it on.
    fn agents_near(&self) -> bool {
        lock(&self.group).agents.load(Ordering::Relaxed) > 0
    }

    pub fn gate(&self) -> Option<Arc<dyn Gate>> {
        lock(&self.gate).clone()
    }

    /// Whether the agent has to stay out of a page at `url`.
    pub fn is_off_limits(&self, url: &str) -> bool {
        match (self.gate(), Site::of(url)) {
            (Some(gate), Some(site)) => !gate.allows(&site),
            _ => false,
        }
    }

    /// Whose doing a load is that starts now. `busy`: an agent's command
    /// runs in this very tab. `done`: when the last one here ended.
    /// `handed`: the agent asked the person to do something in it.
    fn whose_doing(&self, busy: bool, done: Option<Instant>, handed: bool) -> Use {
        let acted = lock(&self.acted).filter(|at| handed || at.elapsed() < THEIRS);
        let group = lock(&self.group).clone();
        let just_now = lock(&group.done).is_some_and(|at| at.elapsed() < AFTERMATH);
        if busy {
            Use::Agents
        } else if acted.is_some_and(|at| done.is_none_or(|done| at > done)) {
            Use::Persons
        } else if group.running.load(Ordering::Relaxed) > 0 {
            Use::Agents
        } else if !self.agents_near() {
            Use::Persons
        } else if just_now {
            Use::Agents
        } else {
            Use::Nobodys
        }
    }
}

/// An address as it is compared: how the page is reached may change on the
/// way (the browser tries the encrypted one first).
fn address(url: &str) -> String {
    let url = url::Url::parse(url).map_or_else(|_| url.to_owned(), |u| u.to_string());
    let url = url.split('#').next().unwrap_or_default();
    let bare = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    bare.unwrap_or(url).to_owned()
}

/// Whose doing it is that a tab goes somewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Persons,
    Agents,
    /// The page's own idea.
    Nobodys,
}

/// Where a tab was sent, until it is there.
pub(super) struct Heading {
    site: Site,
    since: Instant,
    used: Use,
    /// The held request: one that is sent on (a redirect) names it.
    request: Value,
}

/// A window a page opened, until it is a tab.
#[derive(Clone)]
pub(super) struct Popup {
    pub opener: PageId,
    /// The opener's, which may be closed already; none for a view's.
    pub driver: Option<Arc<Driver>>,
    /// What it has in frames already.
    pub frames: Arc<Mutex<Frames>>,
}

impl Popup {
    pub fn new(opener: PageId, driver: Option<Arc<Driver>>) -> Self {
        let frames = Arc::default();
        Self {
            opener,
            driver,
            frames,
        }
    }
}

/// A held document that waits for an answer.
pub(super) struct Waiting {
    request: Value,
    task: AbortHandle,
}

impl Waiting {
    pub fn abort(self) {
        self.task.abort();
    }
}

/// While this lives, a load of the tab waits for an answer.
struct Asking {
    driver: Arc<Driver>,
    _questioning: Questioning,
}

impl Asking {
    fn new(browser: &Browser, driver: Arc<Driver>) -> Self {
        driver.tab.hold.asking.send_modify(|n| *n += 1);
        Self {
            driver,
            _questioning: browser.cdp.questioning(),
        }
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.driver.tab.hold.asking.send_modify(|n| *n -= 1);
    }
}

/// Whose document wants to load.
enum Loading {
    Tab(Arc<Page>, Arc<Driver>),
    /// A window a page of this tab opened, not a tab yet.
    Window(Arc<Driver>),
    /// A window that is being closed, or that nobody knows.
    Closing,
    /// A view's or a preview's.
    Other,
    /// A frame's, whichever page that is in.
    Frame,
}

/// What becomes of a held document.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Load,
    /// ... and the agent stays out until it may use the site.
    LoadForPerson,
    Ask,
    Refuse,
}

fn verdict(allowed: bool, used: Use) -> Verdict {
    match used {
        _ if allowed => Verdict::Load,
        Use::Persons => Verdict::LoadForPerson,
        Use::Agents => Verdict::Ask,
        Use::Nobodys => Verdict::Refuse,
    }
}

/// Whether a frame of `site` may show more in a page at one of `around`
/// than it would show a stranger ([`Browser::frame_loads`]).
fn shows_more(around: &[Site], site: &Site) -> bool {
    // An empty page has the site of whoever opened it.
    around.is_empty() || site.is_near() || around.iter().any(|top| top.is_related(site))
}

/// What an agent's network capture may keep of what its page asks for.
pub(super) struct Reads {
    gate: Arc<dyn Gate>,
    page: Arc<Page>,
}

/// Whether a response is the agent's to read, as far as it is known when
/// its request goes out.
pub(super) enum Reading {
    Any,
    /// Only if it may use the site when the response is there.
    Of(Site),
    Never,
}

impl Reads {
    pub fn of(agent: &Agent<'_>) -> Option<Self> {
        Some(Self {
            gate: agent.options.gate.clone()?,
            page: agent.page.clone(),
        })
    }

    pub fn reading(&self, url: &str) -> Reading {
        if !url.starts_with("http") {
            return Reading::Any;
        }
        let Some(site) = Site::of(url) else {
            return Reading::Never;
        };
        let here = Site::of(&lock(&self.page.state).info.url);
        if shows_more(here.as_slice(), &site) {
            Reading::Of(site)
        } else {
            Reading::Any
        }
    }

    pub fn may(&self, reading: &Reading) -> bool {
        match reading {
            Reading::Any => true,
            Reading::Of(site) => self.gate.allows(site),
            Reading::Never => false,
        }
    }
}

/// Who uses the browser, as far as its clipboard goes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum User {
    Person,
    Agent(ThreadId),
}

/// Whose text is on the browser's clipboard.
#[derive(Debug, Default)]
pub(super) struct Clipboard {
    /// Whose it is, and since when.
    whose: Option<(User, Instant)>,
    /// When each did something last: a page may copy a while after a click.
    used: HashMap<User, Instant>,
}

impl Clipboard {
    /// `user` did something in the browser.
    pub fn used_by(&mut self, user: User) {
        self.used.insert(user, Instant::now());
    }

    /// The person did something: what is there may be theirs from now on.
    pub fn used_by_person(&mut self) {
        self.used_by(User::Person);
        self.now_of(User::Person);
    }

    pub fn now_of(&mut self, user: User) {
        self.whose = Some((user, Instant::now()));
    }

    /// Whether what is there is `user`'s, or nobody's.
    pub fn is_of(&self, user: &User) -> bool {
        self.whose.as_ref().is_none_or(|(whose, _)| whose == user)
    }

    /// ... and nothing that somebody else did can have come after it.
    pub fn is_surely_of(&self, user: &User) -> bool {
        let Some((whose, since)) = &self.whose else {
            return true;
        };
        whose == user
            && self
                .used
                .iter()
                .all(|(other, at)| other == user || *at + THEIRS <= *since)
    }
}

/// Whether a request is one that no page asked to show (see the top).
fn unseen(headers: &Value) -> bool {
    let has = |name: &str, words: &[&str]| {
        headers.as_object().is_some_and(|all| {
            all.iter().any(|(key, value)| {
                key.eq_ignore_ascii_case(name)
                    && value
                        .as_str()
                        .is_some_and(|v| words.iter().any(|w| v.contains(w)))
            })
        })
    };
    has("Service-Worker", &["script"])
        || has("Sec-Purpose", &["prefetch", "prerender"])
        || has("Purpose", &["prefetch", "prerender"])
}

impl Browser {
    fn whose(self: &Arc<Self>, frame: &str) -> Loading {
        if lock(&self.closing).contains(frame) {
            return Loading::Closing;
        }
        // First: until it is wholly a tab, a window counts as its opener's.
        if let Some(popup) = lock(&self.popups).get(frame) {
            return popup.driver.clone().map_or(Loading::Other, Loading::Window);
        }
        let page = lock(&self.pages)
            .values()
            .find(|p| p.target == frame)
            .cloned();
        match page {
            Some(page) if page.is_tab() => {
                let driver = self.drivers.of(self, &page.id);
                Loading::Tab(page, driver)
            }
            Some(_) => Loading::Other,
            None if lock(&self.windows).contains(frame) => Loading::Closing,
            None => Loading::Frame,
        }
    }

    /// `Fetch.requestPaused` on the browser: a document (or a request that
    /// is no page's resource) waits to go out. Never waits itself.
    pub(super) fn on_held(self: &Arc<Self>, params: &Value) {
        let request = params["requestId"].clone();
        if self.dead.load(Ordering::Relaxed) {
            // On its way out, and nothing is known of its tabs any more.
            return self.refuse(request, "Aborted");
        }
        if unseen(&params["request"]["headers"]) {
            return self.refuse(request, "BlockedByClient");
        }
        if params["resourceType"] != "Document" {
            return self.let_go(request);
        }
        let target = params["frameId"].as_str().unwrap_or_default();
        let (page, driver) = match self.whose(target) {
            Loading::Other => return self.let_go(request),
            Loading::Frame => {
                let url = params["request"]["url"].as_str().unwrap_or_default();
                return if self.stray_loads(target, url) {
                    self.let_go(request)
                } else {
                    self.refuse(request, "BlockedByClient")
                };
            }
            Loading::Closing => {
                self.refuse(request, "Aborted");
                return self.close_window(target.to_owned());
            }
            Loading::Tab(page, driver) => (Some(page), driver),
            Loading::Window(opener) => (None, opener),
        };
        // Only the last place a tab was sent to counts, and is asked about.
        let earlier = lock(&self.waiting).remove(target);
        if let Some(earlier) = earlier {
            earlier.task.abort();
            self.refuse(earlier.request, "Aborted");
        }
        let hold = &driver.tab.hold;
        let url = params["request"]["url"].as_str().unwrap_or_default();
        let Some(site) = Site::of(url) else {
            // An address this reads otherwise than the browser does.
            if hold.gate().is_some() {
                driver.tab.note(NO_SUCH_SITE.to_owned());
                return self.refuse(request, "BlockedByClient");
            }
            return self.let_go(request);
        };
        let heading = |used| Heading {
            site: site.clone(),
            since: Instant::now(),
            used,
            request: request.clone(),
        };
        let handed = driver.tab.is_handed_over()
            || (driver.tab.opener())
                .and_then(|id| self.drivers.get(&id))
                .is_some_and(|opener| opener.tab.is_handed_over());
        let again = page
            .as_ref()
            .is_some_and(|p| Site::of(&lock(&p.state).info.url).as_ref() == Some(&site));
        let (verdict, heading, gate) = {
            // Whether a command runs is looked at, and where the tab goes
            // written down, as one step: a command that begins now either
            // is seen here or sees that (`Agent::enter`).
            let mut headings = lock(&self.headings);
            let gate = hold.gate();
            let allowed = gate.as_ref().is_none_or(|g| g.allows(&site));
            let before = headings
                .get(target)
                .filter(|h| h.request == params["redirectedRequestId"])
                .map(|h| h.used);
            // Always asked: the address is used up.
            let sent = page.is_some() && hold.person_sent(url);
            let used = match before {
                Some(used) => used,
                None if sent => Use::Persons,
                None => hold.whose_doing(driver.tab.is_busy(), driver.tab.done(), handed),
            };
            let verdict = match verdict(allowed, used) {
                // A page that loads itself again (a local site that was
                // changed, say) goes on for the person who looks at it.
                Verdict::Ask | Verdict::Refuse
                    if again && !driver.tab.is_busy() && hold.is_alone() =>
                {
                    Verdict::LoadForPerson
                }
                Verdict::Ask if gate.as_ref().is_some_and(|g| !g.runs()) => Verdict::Refuse,
                other => other,
            };
            let mut heading = Some(heading(used));
            if matches!(verdict, Verdict::Load | Verdict::LoadForPerson)
                && let Some(heading) = heading.take()
            {
                headings.insert(target.to_owned(), heading);
            }
            (verdict, heading, gate)
        };
        match (verdict, gate) {
            (Verdict::Load, _) | (Verdict::Ask, None) => self.let_go(request),
            (Verdict::LoadForPerson, _) => {
                if let Some(page) = page {
                    self.end_captures_in(&page, &driver, Some(&site));
                }
                self.let_go(request);
            }
            (Verdict::Refuse, _) => {
                self.tell(
                    &driver,
                    format!(
                        "A page in this tab tried to go to {site} by itself and was stopped. If \
                         you need that page, open it with browser_navigate: the user is asked \
                         first."
                    ),
                );
                self.refuse(request, "Aborted");
                self.close_blank(target);
            }
            (Verdict::Ask, Some(gate)) => {
                let (browser, target) = (self.clone(), target.to_owned());
                let key = target.clone();
                let form = params["request"]["method"] != "GET";
                let asking = Asking::new(self, driver.clone());
                // Held until the task is written down, so that it finds
                // itself there.
                let mut waiting = lock(&self.waiting);
                let waits = Waiting {
                    request: request.clone(),
                    task: tokio::spawn(async move {
                        let _asking = asking;
                        let answer = gate.ask(site, form).await;
                        // The tab was sent elsewhere since? With the lock
                        // held until its heading is there: the next load
                        // looks here first.
                        let mut waiting = lock(&browser.waiting);
                        if waiting.get(&target).is_none_or(|w| w.request != request) {
                            return;
                        }
                        waiting.remove(&target);
                        if let (Ok(()), Some(mut heading)) = (&answer, heading) {
                            heading.since = Instant::now();
                            lock(&browser.headings).insert(target.clone(), heading);
                        }
                        drop(waiting);
                        match answer {
                            Ok(()) => browser.let_go_to(request, target),
                            Err(why) => {
                                browser.tell(&driver, why);
                                browser.refuse(request, "Aborted");
                                browser.close_blank(&target);
                            }
                        }
                    })
                    .abort_handle(),
                };
                waiting.insert(key, waits);
            }
        }
    }

    /// Tell the agent, with its next result in the tab, or in the one that
    /// opened it: a window that is closed says nothing any more.
    fn tell(&self, driver: &Driver, note: String) {
        if let Some(opener) = driver.tab.opener().and_then(|id| self.drivers.get(&id)) {
            opener.tab.note(note.clone());
        }
        driver.tab.note(note);
    }

    /// The tab shows `site`, or is about to, and the agent may not use it
    /// (`None`: it may be showing something it may not see): what the agent
    /// captures in the tab is thrown away. Then the page is told, which may
    /// have to finish loading for that.
    pub(super) fn end_captures_in(
        self: &Arc<Self>,
        page: &Arc<Page>,
        driver: &Arc<Driver>,
        site: Option<&Site>,
    ) {
        let options = automation::DriveOptions::default();
        let Some(dropped) = Agent::of(self, page, driver, &options).discard_captures() else {
            return;
        };
        let (browser, page, driver) = (self.clone(), page.clone(), driver.clone());
        let shows = site.map_or_else(
            || "may show something".to_owned(),
            |site| format!("shows {site}, which"),
        );
        let note = format!(
            "This tab {shows} you may not use now, so what you were capturing in it was stopped \
             and thrown away."
        );
        tokio::spawn(async move {
            let options = automation::DriveOptions::default();
            let agent = Agent::of(&browser, &page, &driver, &options);
            if dropped.quiet(&agent).await {
                driver.tab.note(note);
            }
        });
    }

    /// The agent may use less than before (its turn ended, the person took
    /// a yes back, or full access): what it captures elsewhere ends.
    pub(super) fn end_captures(self: &Arc<Self>, thread: &ThreadId, gate: &dyn Gate) {
        let tabs: Vec<_> = lock(&self.pages)
            .values()
            .filter(|p| p.is_tab())
            .cloned()
            .collect();
        for page in tabs {
            let info = {
                let state = lock(&page.state);
                (state.info.thread_id == *thread).then(|| state.info.url.clone())
            };
            let Some(url) = info else {
                continue;
            };
            let Some(driver) = self.drivers.get(&page.id) else {
                continue;
            };
            let next = lock(&self.headings)
                .get(&page.target)
                .filter(|h| !driver.stopped_loading_since(h.since))
                .map(|h| h.site.clone());
            let framed: Vec<_> = lock(&driver.tab.hold.frames)
                .sites
                .keys()
                .cloned()
                .collect();
            let shown = Site::of(&url).into_iter().chain(next).chain(framed);
            if let Some(site) = shown.into_iter().find(|site| !gate.allows(site)) {
                self.end_captures_in(&page, &driver, Some(&site));
            }
        }
    }

    /// Where the target is on its way to.
    fn heading_of(&self, target: &str) -> Option<Site> {
        lock(&self.headings).get(target).map(|h| h.site.clone())
    }

    /// [`Browser::frame_loads`] for a frame the browser names without its
    /// page: one that has a process of its own, or is in one that has. If
    /// nobody knows whose it is, it has to be right in every tab.
    fn stray_loads(self: &Arc<Self>, frame: &str, url: &str) -> bool {
        let tabs: Vec<_> = lock(&self.pages)
            .values()
            .filter(|p| p.is_tab())
            .cloned()
            .collect();
        let own = tabs.iter().find(|page| {
            let driver = self.drivers.get(&page.id);
            driver.is_some_and(|d| lock(&d.tab.hold.frames).own.contains_key(frame))
        });
        if let Some(page) = own {
            return self.frame_loads(page, frame, url);
        }
        let windows: Vec<_> = lock(&self.popups)
            .iter()
            .map(|(target, popup)| (target.clone(), popup.clone()))
            .collect();
        let mut loads = true;
        for page in &tabs {
            let driver = self.drivers.of(self, &page.id);
            let around = self.around(page);
            match judge_frame(&driver, &driver.tab.hold.frames, &around, url) {
                Ok(None) => {}
                // It may be this one's.
                Ok(Some(_)) => self.end_captures_in(page, &driver, None),
                Err(_) => loads = false,
            }
        }
        for (target, popup) in &windows {
            let Some(opener) = &popup.driver else {
                continue;
            };
            let page = lock(&self.pages)
                .values()
                .find(|p| p.target == *target)
                .cloned();
            let around = match page {
                Some(page) => self.around(&page),
                None => self.heading_of(target).into_iter().collect(),
            };
            loads &= judge_frame(opener, &popup.frames, &around, url).is_ok();
        }
        loads
    }

    /// The sites `page` is on, or on its way to.
    fn around(&self, page: &Page) -> Vec<Site> {
        // The heading first: it goes only once the address is there.
        let next = self.heading_of(&page.target);
        let here = Site::of(&lock(&page.state).info.url);
        here.into_iter().chain(next).collect()
    }

    /// Whether `frame` of `page` may load `url`. The browser gives a site
    /// its sign-ins also inside the page of a site it is related to, and
    /// what is on this computer's network needs none: an agent that may use
    /// the page could read those in a frame it puts there. They are left
    /// out, unless it may use them too, or only the person used the page.
    pub(super) fn frame_loads(self: &Arc<Self>, page: &Arc<Page>, frame: &str, url: &str) -> bool {
        let driver = self.drivers.of(self, &page.id);
        let frames = &driver.tab.hold.frames;
        {
            let own = &mut lock(frames).own;
            if own.len() >= MANY_FRAMES {
                own.clear();
            }
            own.insert(frame.to_owned(), Instant::now());
        }
        match judge_frame(&driver, frames, &self.around(page), url) {
            Ok(None) => true,
            Ok(Some(site)) => {
                self.end_captures_in(page, &driver, Some(&site));
                true
            }
            Err(note) => {
                driver.tab.note(note);
                false
            }
        }
    }

    fn let_go(self: &Arc<Self>, request: Value) {
        self.answer_held("Fetch.continueRequest", json!({ "requestId": request }));
    }

    /// [`Browser::let_go`] after an answer, which may have come too late: a
    /// load that was given up meanwhile goes nowhere.
    fn let_go_to(self: &Arc<Self>, request: Value, target: String) {
        let browser = self.clone();
        tokio::spawn(async move {
            let params = json!({ "requestId": request });
            let sent = browser.cdp.send("Fetch.continueRequest", params, None);
            if sent.await.is_err() {
                let mut headings = lock(&browser.headings);
                if headings.get(&target).is_some_and(|h| h.request == request) {
                    headings.remove(&target);
                }
            }
        });
    }

    /// `Aborted` leaves the page that was there; `BlockedByClient` tells
    /// whoever asked that it failed.
    fn refuse(self: &Arc<Self>, request: Value, reason: &str) {
        self.answer_held(
            "Fetch.failRequest",
            json!({ "requestId": request, "errorReason": reason }),
        );
    }

    fn answer_held(self: &Arc<Self>, method: &'static str, params: Value) {
        let browser = self.clone();
        tokio::spawn(async move {
            if let Err(err) = browser.cdp.send(method, params, None).await {
                // The tab closed, or went elsewhere meanwhile.
                tracing::debug!(%err, method, "a held request");
            }
        });
    }

    /// A window whose first page wasn't let in has nothing to show.
    fn close_blank(self: &Arc<Self>, target: &str) {
        // Until it is wholly a tab, `popups` says that it is a window.
        let opened = lock(&self.popups).contains_key(target) || {
            let page = lock(&self.pages)
                .values()
                .find(|p| p.target == target)
                .cloned();
            page.is_some_and(|page| {
                let window = self.drivers.get(&page.id);
                let blank = matches!(lock(&page.state).info.url.as_str(), "" | "about:blank");
                blank && window.is_some_and(|d| d.tab.is_window())
            })
        };
        if opened {
            self.close_window(target.to_owned());
        }
    }

    /// Close a window a page opened. What it still asks for doesn't go out.
    pub(super) fn close_window(self: &Arc<Self>, target: String) {
        lock(&self.closing).insert(target.clone());
        #[cfg(test)]
        lock(&self.closed).insert(target.clone());
        let browser = self.clone();
        tokio::spawn(async move {
            let _ = browser
                .cdp
                .send("Target.closeTarget", json!({ "targetId": target }), None)
                .await;
        });
    }

    /// The tab's main frame shows `url` now.
    pub(super) fn arrived(self: &Arc<Self>, page: &Page, url: &str) {
        let mut headings = lock(&self.headings);
        let there = headings
            .get(&page.target)
            .filter(|h| Some(&h.site) == Site::of(url).as_ref())
            .map(|h| (h.used, h.since));
        if let Some((used, since)) = there {
            headings.remove(&page.target);
            // A new page: nothing of an earlier one's is left in it.
            let hold = &self.drivers.of(self, &page.id).tab.hold;
            lock(&hold.frames).forget_before(since);
            hold.is_agents(used != Use::Persons);
        } else if Site::of(url).is_none() {
            // A file, or an empty page: no request says when it began, but
            // not long ago.
            let hold = &self.drivers.of(self, &page.id).tab.hold;
            if let Some(then) = Instant::now().checked_sub(JUST_NOW) {
                lock(&hold.frames).forget_before(then);
            }
        }
    }

    /// The target is gone.
    pub(super) fn gone(&self, target: &str) {
        lock(&self.headings).remove(target);
        lock(&self.closing).remove(target);
        lock(&self.windows).remove(target);
        // Nothing is left to send anywhere: whoever asked stops waiting.
        if let Some(waiting) = lock(&self.waiting).remove(target) {
            waiting.task.abort();
        }
    }
}

/// Whether a frame may load `url` in a page at one of `around` that
/// `driver`'s agent may be using ([`Browser::frame_loads`]). What it could
/// learn there is written down in `frames`: it may use the page later, or
/// that site no more. Loaded for the person alone, the answer has the site;
/// the error is for the agent to read.
fn judge_frame(
    driver: &Driver,
    frames: &Mutex<Frames>,
    around: &[Site],
    url: &str,
) -> Result<Option<Site>, String> {
    let hold = &driver.tab.hold;
    let near = || driver.tab.is_busy() || hold.agents_near();
    let Some(site) = Site::of(url) else {
        return if hold.gate().is_some() && near() {
            Err(NO_SUCH_SITE.to_owned())
        } else {
            Ok(None)
        };
    };
    if !shows_more(around, &site) {
        return Ok(None);
    }
    // Written down before it is looked at whether an agent is there: one
    // that comes now sees that, or is seen here (`Agent::enter`).
    let new = around != [site.clone()]
        && lock(frames)
            .sites
            .insert(site.clone(), Instant::now())
            .is_none();
    if hold.gate().is_none_or(|gate| gate.allows(&site)) {
        return Ok(None);
    }
    if !near() {
        return Ok(Some(site));
    }
    if new {
        lock(frames).sites.remove(&site);
    }
    Err(format!(
        "The page has a frame of {site}, which was left out: you may not use that site. If you \
         need it, open it with browser_navigate, where the user is asked, and then load this \
         page again."
    ))
}

/// What an agent hears of an address that names no site a person could be
/// asked about.
const NO_SUCH_SITE: &str = "The page tried to load an address whose host isn't a valid name. It was \
     stopped.";

/// See [`Agent::letting_go`].
pub(super) struct LettingGo<'a> {
    of: &'a AtomicBool,
    inside: bool,
}

impl Drop for LettingGo<'_> {
    fn drop(&mut self) {
        self.of.store(self.inside, Ordering::Relaxed);
    }
}

impl<'a> Agent<'a> {
    /// While a command is at work in the page: whether that is still one
    /// it may use.
    pub(super) fn still_allowed(&self) -> Result<(), BrowserError> {
        if self.browser.dead.load(Ordering::Relaxed) {
            // Where the tab is isn't followed any more.
            return Err(BrowserError::Closed);
        }
        let Some(gate) = &self.options.gate else {
            return Ok(());
        };
        if !self.inside.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The heading first: it goes only once the address is there.
        let next = self.next_site();
        let url = lock(&self.page.state).info.url.clone();
        if automation::is_file_url(&url)
            && let Ok(url) = url::Url::parse(&url)
        {
            self.may_open_file(&url)?;
        }
        let here = known_site(Some(&url), None)?;
        match here.into_iter().chain(next).find(|s| !gate.allows(s)) {
            None => Ok(()),
            Some(site) => Err(BrowserError::Blocked(format!(
                "the tab went to {site}, which the user hasn't let you use"
            ))),
        }
    }

    /// The site the tab is on its way to.
    fn next_site(&self) -> Option<Site> {
        let heading = lock(&self.browser.headings)
            .get(&self.page.target)
            .map(|h| (h.site.clone(), h.since));
        let (site, since) = heading?;
        // Else it came to nothing; or the page before it is only now done,
        // so the heading stays for when it arrives.
        (!self.driver.stopped_loading_since(since)).then_some(site)
    }

    /// Until the guard goes, keys and buttons can be let go of and the
    /// clipboard emptied, unless the page itself is off limits by now.
    pub(super) fn letting_go(&self) -> LettingGo<'_> {
        let url = lock(&self.page.state).info.url.clone();
        let here = known_site(Some(&url), None);
        let gate = &self.options.gate;
        let allowed = here.is_ok_and(|here| {
            here.is_none_or(|site| gate.as_ref().is_none_or(|gate| gate.allows(&site)))
        });
        let inside = self.inside.load(Ordering::Relaxed);
        if allowed {
            self.inside.store(false, Ordering::Relaxed);
        }
        LettingGo {
            of: &self.inside,
            inside,
        }
    }

    /// The agent does something in the page: that may copy something.
    pub(super) fn uses_clipboard(&self) {
        let thread = lock(&self.page.state).info.thread_id.clone();
        lock(&self.browser.copied).used_by(User::Agent(thread));
    }

    /// The sites the tab is on or on its way to: what a command would act
    /// on.
    async fn sites_here(&self) -> Result<Vec<Site>, BrowserError> {
        // The heading first: it goes only once the address is there.
        let next = self.next_site();
        let url = lock(&self.page.state).info.url.clone();
        if let Some(here) = known_site(Some(&url), None)? {
            let next = next.filter(|site| *site != here);
            return Ok(std::iter::once(here).chain(next).collect());
        }
        // The person may look at any file here; the agent reads the ones it
        // may open itself.
        if automation::is_file_url(&url)
            && let Ok(url) = url::Url::parse(&url)
        {
            self.may_open_file(&url)?;
            return Ok(next.into_iter().collect());
        }
        // A page with a dialog answers nothing. This one opened while the
        // agent was at work in the page, so it may be there.
        if self.driver.dialogs.held().is_some() {
            return Ok(next.into_iter().collect());
        }
        // An empty page has the site of whoever opened it.
        let tree = self
            .send(
                "Page.getFrameTree",
                json!({}),
                SCRIPT_TIMEOUT,
                "reading where the tab is",
            )
            .await?;
        let frame = &tree["frameTree"]["frame"];
        let url = frame["url"].as_str().unwrap_or_default();
        if automation::is_file_url(url)
            && let Ok(url) = url::Url::parse(url)
        {
            self.may_open_file(&url)?;
        }
        let here = known_site(Some(url), frame["securityOrigin"].as_str())?;
        Ok(here.into_iter().chain(next).collect())
    }

    /// Take the tab for one command: from here until the guard goes, what
    /// the tab loads is the agent's doing. If it is somewhere the agent may
    /// not be, or has a frame there from before it came, the person is asked
    /// first; not for a command that only leaves (`leaves`).
    pub(super) async fn enter(
        &self,
        leaves: bool,
    ) -> Result<super::agents::Busy<'a>, BrowserError> {
        let hold = &self.driver.tab.hold;
        *lock(&hold.gate) = self.options.gate.clone();
        // What the last command led to comes first.
        self.answered().await;
        loop {
            // Before looking where the tab is: what the person does now
            // can't take it elsewhere unseen.
            let busy = self.driver.tab.busy();
            let missing = match &self.options.gate {
                Some(gate) if !leaves => {
                    let here = self.sites_here().await?;
                    here.into_iter().find(|s| !gate.allows(s))
                }
                _ => None,
            };
            if let Some(site) = missing {
                // Theirs again while the card is up.
                drop(busy);
                self.may_use(Some(site)).await?;
                continue;
            }
            let framed = match &self.options.gate {
                Some(gate) if !leaves => {
                    let frames = lock(&hold.frames);
                    frames.sites.keys().find(|s| !gate.allows(s)).cloned()
                }
                _ => None,
            };
            let Some(site) = framed else {
                hold.is_agents(true);
                self.inside.store(!leaves, Ordering::Relaxed);
                return Ok(busy);
            };
            drop(busy);
            let shown = site.to_string();
            self.may_use(Some(site)).await.map_err(|err| match err {
                BrowserError::Blocked(why) => BrowserError::Blocked(format!(
                    "{why} It is in a frame of this page: load the page again with \
                     browser_navigate, and {shown} is left out."
                )),
                other => other,
            })?;
        }
    }

    /// Wait until the person answered about what the tab loads.
    async fn answered(&self) {
        let mut asking = self.driver.tab.hold.asking.subscribe();
        while *asking.borrow_and_update() > 0 && !self.closed() {
            let _ = tokio::time::timeout(STILL_THERE, asking.changed()).await;
        }
    }

    /// The command is done: once the person has answered what it still
    /// waits for, whether the agent may know how it went.
    pub(super) async fn leave(&self) -> Result<(), BrowserError> {
        self.inside.store(false, Ordering::Relaxed);
        self.answered().await;
        let Some(gate) = &self.options.gate else {
            return Ok(());
        };
        if self.closed() {
            return Ok(());
        }
        match self
            .sites_here()
            .await?
            .into_iter()
            .find(|s| !gate.allows(s))
        {
            None => Ok(()),
            Some(site) => Err(BrowserError::Blocked(format!(
                "the tab is at {site}, which the user hasn't let you use"
            ))),
        }
    }

    /// Ask for `site`, unless the agent may use it already.
    pub(super) async fn may_use(&self, site: Option<Site>) -> Result<(), BrowserError> {
        match (&self.options.gate, site) {
            (Some(gate), Some(site)) if !gate.allows(&site) => {
                gate.ask(site, false).await.map_err(BrowserError::Blocked)
            }
            _ => Ok(()),
        }
    }

    // -- frames of other sites --------------------------------------------------

    /// Before the agent presses at `at`: may it use the site of the frame
    /// that is there?
    pub(super) async fn may_press(&self, at: Point) -> Result<(), BrowserError> {
        let Some(gate) = &self.options.gate else {
            return Ok(());
        };
        loop {
            match self.frame_at(at).await? {
                // Looked at again after the answer: that took its time.
                Some(site) if !gate.allows(&site) => self.may_use(Some(site)).await?,
                _ => return Ok(()),
            }
        }
    }

    /// Before the agent types: the same for the frame that has the focus.
    pub(super) async fn may_type(&self) -> Result<(), BrowserError> {
        let Some(gate) = &self.options.gate else {
            return Ok(());
        };
        loop {
            match self.focused_frame().await? {
                Some(site) if !gate.allows(&site) => self.may_use(Some(site)).await?,
                _ => return Ok(()),
            }
        }
    }

    /// A question about the page; `None` if it says there is no such thing.
    async fn look(&self, method: &str, params: Value) -> Result<Option<Value>, BrowserError> {
        let what = "looking which frame that is in";
        match self.send(method, params, SCRIPT_TIMEOUT, what).await {
            Ok(value) => Ok(Some(value)),
            Err(BrowserError::Action(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn frame_at(&self, at: Point) -> Result<Option<Site>, BrowserError> {
        // The browser counts from the top of the document here.
        let metrics = self.look("Page.getLayoutMetrics", json!({})).await?;
        let scrolled = |axis: &str| {
            metrics
                .as_ref()
                .and_then(|m| m["cssVisualViewport"][axis].as_f64())
                .unwrap_or_default()
        };
        let place = json!({
            "x": (at.x + scrolled("pageX")).floor() as i64,
            "y": (at.y + scrolled("pageY")).floor() as i64,
            "includeUserAgentShadowDOM": true,
        });
        let Some(hit) = self.look("DOM.getNodeForLocation", place).await? else {
            return Ok(None);
        };
        if let Some(frame) = hit["frameId"].as_str()
            && frame != self.page.target
        {
            return self.frame_site(frame).await;
        }
        self.framed_by(json!({ "backendNodeId": hit["backendNodeId"] }))
            .await
    }

    async fn focused_frame(&self) -> Result<Option<Site>, BrowserError> {
        let focused = json!({
            "expression": FOCUSED_FRAME,
            "contextId": self.world().await?,
            "objectGroup": FOCUS_GROUP,
        });
        let Some(reply) = self.look("Runtime.evaluate", focused).await? else {
            return Ok(None);
        };
        let Some(object) = reply["result"]["objectId"].as_str() else {
            return Ok(None);
        };
        let site = self.framed_by(json!({ "objectId": object })).await;
        let group = json!({ "objectGroup": FOCUS_GROUP });
        self.look("Runtime.releaseObjectGroup", group).await?;
        site
    }

    /// The site shown in an element, if that shows another document.
    async fn framed_by(&self, element: Value) -> Result<Option<Site>, BrowserError> {
        let described = self.look("DOM.describeNode", element).await?;
        match described
            .as_ref()
            .and_then(|d| d["node"]["frameId"].as_str())
        {
            Some(frame) if frame != self.page.target => self.frame_site(frame).await,
            _ => Ok(None),
        }
    }

    async fn frame_site(&self, id: &str) -> Result<Option<Site>, BrowserError> {
        fn find<'v>(tree: &'v Value, id: &str) -> Option<&'v Value> {
            if tree["frame"]["id"] == id {
                return Some(&tree["frame"]);
            }
            tree["childFrames"]
                .as_array()?
                .iter()
                .find_map(|child| find(child, id))
        }
        let tree = self.look("Page.getFrameTree", json!({})).await?;
        if let Some(frame) = tree.as_ref().and_then(|t| find(&t["frameTree"], id)) {
            return known_site(frame["url"].as_str(), frame["securityOrigin"].as_str());
        }
        // In a process of its own: the browser knows it as a target.
        let info = self
            .browser
            .cdp
            .send("Target.getTargetInfo", json!({ "targetId": id }), None)
            .await
            .map_err(BrowserError::Action)?;
        known_site(info["targetInfo"]["url"].as_str(), None)
    }
}

/// The site of a frame: its address's, else (an empty or written one) the
/// one it belongs to.
pub(super) fn site_of_frame(url: Option<&str>, origin: Option<&str>) -> Option<Site> {
    url.and_then(Site::of).or_else(|| origin.and_then(Site::of))
}

/// [`site_of_frame`], when the agent is about to use the frame: a web
/// address that names no site is none it may use.
fn known_site(url: Option<&str>, origin: Option<&str>) -> Result<Option<Site>, BrowserError> {
    let site = site_of_frame(url, origin);
    if site.is_none() && url.is_some_and(|u| u.starts_with("http")) {
        return Err(BrowserError::Blocked(NO_SUCH_SITE.to_owned()));
    }
    Ok(site)
}

const FOCUS_GROUP: &str = "agentloft-focus";
/// The frame element that has the focus, however deep in what this world
/// can reach.
const FOCUSED_FRAME: &str = r"(() => {
  let at = document.activeElement;
  for (;;) {
    let inner = at?.shadowRoot?.activeElement;
    try { inner ||= at?.contentDocument?.activeElement; } catch {}
    if (!inner) break;
    at = inner;
  }
  return /^(iframe|frame|object|embed|fencedframe)$/i.test(at?.tagName) ? at : null;
})()";

#[cfg(test)]
mod tests;
