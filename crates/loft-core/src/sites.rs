// Changed for Aere Agents.
//! Which sites an agent may use in the daemon's browser: the ones the person
//! allowed, in the thread, on a card (ADR-0017 §11).
//!
//! The browser is the person's, with what they are signed in to, so an agent
//! uses a site there only once they said so. Nothing an agent or a page can
//! do makes or widens an answer:
//!
//! - One card per [`Site`]: a scheme, a host and a port. Another subdomain or
//!   port is another site.
//! - "Allow" lasts until the agent's turn ends, "Allow for session" until the
//!   engine stops. Answers are kept in memory only: a file could be edited by
//!   the agents this is about.
//! - A "Deny" lasts until the turn ends too: asking again and again is not a
//!   way to a yes.
//! - A thread with full access isn't asked, as everywhere else.
//!
//! `pages::holds` holds back what a tab loads until the answer is there.
//!
//! The person's phones, and the apps on any device, are asked about in the
//! same way ([`Wanted`], ADR-0020 §4).

use crate::agent_limits::refused;
use crate::{Core, CoreResult, lock};
use loft_protocol::{DecisionKind, DeviceId, PermissionMode, ThreadId, waits};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// A web site as the person allows it: `https://example.com`,
/// `http://localhost:3000`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Site {
    secure: bool,
    /// Lowercase, in ASCII (a name in another script is shown encoded, so
    /// that one looking like another doesn't read like it), without `www.`.
    host: String,
    port: u16,
}

impl Site {
    /// The site `url` is on; none for what isn't a web address.
    pub fn of(url: &str) -> Option<Self> {
        let url = url::Url::parse(url.trim()).ok()?;
        let secure = match url.scheme() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
        let host = match host.strip_prefix("www.") {
            Some(bare) if bare.contains('.') => bare.to_owned(),
            _ => host,
        };
        (!host.is_empty()).then_some(Self {
            secure,
            host,
            port: url.port_or_known_default()?,
        })
    }

    /// Whether a yes to this site is one to `other`: itself, and the same
    /// host's encrypted pages after its plain ones (where nearly every such
    /// site sends its visitors). Never the other way round.
    fn covers(&self, other: &Self) -> bool {
        self == other
            || (self.host == other.host
                && (self.secure, self.port) == (false, 80)
                && (other.secure, other.port) == (true, 443))
    }

    /// Whether the browser may count the two as one site, so that a frame
    /// of one inside the other has its sign-ins: another name of the same
    /// domain, or another port. Says so of some that aren't (names under a
    /// shared ending like `co.uk`), never the other way round.
    pub(crate) fn is_related(&self, other: &Self) -> bool {
        let domain = |site: &Self| {
            let mut labels = site.host.rsplitn(3, '.');
            let (last, before) = (labels.next()?, labels.next()?);
            let name = last.chars().any(|c| c.is_ascii_alphabetic());
            name.then(|| format!("{before}.{last}"))
        };
        self.host == other.host || domain(self).is_some_and(|d| Some(d) == domain(other))
    }

    /// Whether it is on this computer or its own network, where being there
    /// is often all the sign-in it takes.
    pub(crate) fn is_near(&self) -> bool {
        use std::net::{IpAddr, Ipv4Addr};
        let near4 = |ip: Ipv4Addr| {
            let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || shared
        };
        let bare = self.host.trim_start_matches('[').trim_end_matches(']');
        match bare.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => near4(ip),
            Ok(IpAddr::V6(ip)) => ip.to_ipv4_mapped().map_or(
                ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local(),
                near4,
            ),
            Err(_) => {
                !bare.contains('.')
                    || [".localhost", ".local", ".internal", ".lan", ".home.arpa"]
                        .iter()
                        .any(|end| bare.ends_with(end))
            }
        }
    }

    /// As a card names it. The end of a long name says whose it is, so that
    /// is what a card without room for all of it has to show.
    fn on_card(&self) -> String {
        const ROOM: usize = 60;
        const PLAIN: &str = "http://";
        let whole = self.to_string();
        // That it isn't encrypted is said of a long one too.
        let (scheme, name) = match whole.strip_prefix(PLAIN) {
            Some(name) => (PLAIN, name),
            None => ("", whole.as_str()),
        };
        match name.len().checked_sub(ROOM) {
            Some(cut) if cut > 0 && name.is_ascii() => format!("{scheme}…{}", &name[cut..]),
            _ => whole,
        }
    }
}

impl std::fmt::Display for Site {
    /// As the card names it: the host alone when it is an ordinary
    /// encrypted site.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.secure {
            f.write_str("http://")?;
        }
        f.write_str(&self.host)?;
        match (self.secure, self.port) {
            (true, 443) | (false, 80) => Ok(()),
            (_, port) => write!(f, ":{port}"),
        }
    }
}

/// How the person is asked for something [`Wanted`].
pub(crate) struct Card {
    pub title: String,
    pub reason: String,
    /// What a yes that lasts is for.
    pub covers: String,
    /// What the agent is told when it may not.
    pub declined: String,
    /// What a notification calls it, where [`waits`] has a name for it.
    pub does: Option<&'static str>,
}

/// What an agent has to be allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wanted {
    Site(Site),
    /// To see and use one of the person's own phones.
    Phone(DeviceId),
    /// To put apps on a device, take them off, and say what they may do
    /// there. An app on an iOS simulator is a program of the person's on
    /// this computer, which no agent's sandbox holds.
    Apps(DeviceId),
}

impl Wanted {
    fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Site(allowed), Self::Site(site)) => allowed.covers(site),
            _ => self == other,
        }
    }
}

/// What the browser asks before an agent uses a site.
pub trait Gate: Send + Sync + std::fmt::Debug {
    /// Whether the agent may use `site` as things are.
    fn allows(&self, site: &Site) -> bool;
    /// Ask the person, unless they answered already. `form`: a page sends
    /// something there, which goes with a yes. The error is for the agent
    /// to read.
    fn ask(
        &self,
        site: Site,
        form: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
    /// How long the thread's cards have been waiting for the person, in all:
    /// time that doesn't count against a command.
    fn waited(&self) -> Duration;
}

/// At most this many cards of one thread are up at once: a page can cause
/// them, and nobody reads twenty.
const MAX_CARDS: usize = 3;

/// One thread's answers.
#[derive(Default)]
struct Answers {
    /// Allowed until the engine stops, and until the turn ends.
    session: Vec<Wanted>,
    turn: Vec<Wanted>,
    declined: Vec<Wanted>,
    /// How many of its sessions run: for a moment two, where one begins
    /// while the last is still ending.
    sessions: usize,
    /// The last of them has ended or is being stopped, and no other began.
    left: bool,
    /// The cards that are up, with who waits for them.
    asking: Vec<(Wanted, watch::Receiver<Option<bool>>)>,
    /// Since when a card about a site is up, and how long others were.
    since: Option<Instant>,
    waited: Duration,
}

impl Answers {
    fn allow(&self, wanted: &Wanted) -> bool {
        let mut allowed = self.session.iter().chain(&self.turn);
        allowed.any(|allowed| allowed.covers(wanted))
    }
}

/// Every thread's answers.
#[derive(Default)]
pub(crate) struct Sites(Mutex<HashMap<ThreadId, Answers>>);

/// How something stands, when an agent wants it.
enum Standing {
    Allowed,
    Declined,
    /// Unasked, and as many cards are up as there may be.
    TooMany,
    /// A card is up; its answer comes here.
    Asked(watch::Receiver<Option<bool>>),
    /// Nobody asked: whoever got this does, and says the answer here.
    Unasked(watch::Sender<Option<bool>>, watch::Receiver<Option<bool>>),
}

impl Sites {
    pub(crate) fn allows(&self, thread: &ThreadId, wanted: &Wanted) -> bool {
        lock(&self.0).get(thread).is_some_and(|a| a.allow(wanted))
    }

    /// How long cards about sites were up: what a browser command waits for.
    fn waited(&self, thread: &ThreadId) -> Duration {
        lock(&self.0).get(thread).map_or(Duration::ZERO, |a| {
            a.waited + a.since.map_or(Duration::ZERO, |since| since.elapsed())
        })
    }

    /// Where `wanted` stands; from now on a card is up if it was unasked.
    fn want(&self, thread: &ThreadId, wanted: &Wanted) -> Standing {
        let mut threads = lock(&self.0);
        let answers = threads.entry(thread.clone()).or_default();
        if answers.allow(wanted) {
            return Standing::Allowed;
        }
        if let Some((_, answer)) = answers.asking.iter().find(|(asked, _)| asked == wanted) {
            return Standing::Asked(answer.clone());
        }
        if answers.declined.contains(wanted) {
            return Standing::Declined;
        }
        if answers.asking.len() >= MAX_CARDS {
            return Standing::TooMany;
        }
        let (say, answer) = watch::channel(None);
        answers.asking.push((wanted.clone(), answer.clone()));
        if matches!(wanted, Wanted::Site(_)) {
            answers.since.get_or_insert_with(Instant::now);
        }
        Standing::Unasked(say, answer)
    }

    /// The card for `wanted` was answered, or went away unanswered (`None`).
    fn answered(&self, thread: &ThreadId, wanted: &Wanted, decision: Option<DecisionKind>) {
        let mut threads = lock(&self.0);
        let answers = threads.entry(thread.clone()).or_default();
        answers.asking.retain(|(asked, _)| asked != wanted);
        let of_a_site = |(asked, _): &(Wanted, _)| matches!(asked, Wanted::Site(_));
        if !answers.asking.iter().any(of_a_site)
            && let Some(since) = answers.since.take()
        {
            answers.waited += since.elapsed();
        }
        let list = match decision {
            Some(DecisionKind::AllowSession) => &mut answers.session,
            Some(DecisionKind::AllowOnce) => &mut answers.turn,
            Some(_) => &mut answers.declined,
            None => return,
        };
        list.push(wanted.clone());
    }

    /// The thread's turn ended, and the answers that were for it. Whether
    /// there was a yes among them.
    fn turn_ended(&self, thread: &ThreadId) -> bool {
        let mut threads = lock(&self.0);
        threads.get_mut(thread).is_some_and(|answers| {
            answers.declined.clear();
            !std::mem::take(&mut answers.turn).is_empty()
        })
    }

    fn session_began(&self, thread: &ThreadId) {
        let mut threads = lock(&self.0);
        let answers = threads.entry(thread.clone()).or_default();
        answers.sessions += 1;
        answers.left = false;
    }

    /// One of its sessions ended. Whether no agent is there now.
    fn session_ended(&self, thread: &ThreadId) -> bool {
        let mut threads = lock(&self.0);
        let answers = threads.entry(thread.clone()).or_default();
        answers.sessions = answers.sessions.saturating_sub(1);
        answers.left |= answers.sessions == 0;
        answers.left
    }

    /// The thread is being stopped: its agent counts as gone from now on,
    /// however long its session takes to end.
    pub(crate) fn stopping(&self, thread: &ThreadId) {
        let mut threads = lock(&self.0);
        threads.entry(thread.clone()).or_default().left = true;
    }

    /// It couldn't be stopped after all.
    pub(crate) fn stays(&self, thread: &ThreadId) {
        if let Some(answers) = lock(&self.0).get_mut(thread) {
            answers.left = answers.sessions == 0;
        }
    }

    /// Whether a question would be for an agent that is there no more: a
    /// script or a page it left behind may still want something.
    pub(crate) fn agent_left(&self, thread: &ThreadId) -> bool {
        lock(&self.0).get(thread).is_some_and(|a| a.left)
    }

    /// The thread is gone.
    fn thread_deleted(&self, thread: &ThreadId) {
        lock(&self.0).remove(thread);
    }

    /// Another agent goes on in the thread: no yes was given to it.
    fn new_agent(&self, thread: &ThreadId) {
        if let Some(answers) = lock(&self.0).get_mut(thread) {
            answers.session.clear();
            answers.turn.clear();
        }
    }

    /// Every yes to a site is taken back. Whose they were.
    fn forget(&self) -> Vec<ThreadId> {
        let mut threads = lock(&self.0);
        for answers in threads.values_mut() {
            for allowed in [&mut answers.session, &mut answers.turn] {
                allowed.retain(|a| !matches!(a, Wanted::Site(_)));
            }
        }
        threads.keys().cloned().collect()
    }
}

/// One session of a thread's agent, for as long as this is kept. Dropping
/// it ends what the agent was allowed for the turn, and nobody is asked for
/// it any more, unless another session of the thread runs.
pub(crate) struct AgentThere {
    core: Weak<Core>,
    thread: ThreadId,
}

impl Drop for AgentThere {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade()
            && core.sites.session_ended(&self.thread)
        {
            core.sites_turn_ended(&self.thread);
        }
    }
}

/// [`Gate`] for one thread's agent.
pub(crate) struct ThreadGate {
    core: Weak<Core>,
    thread: ThreadId,
}

impl std::fmt::Debug for ThreadGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ThreadGate({})", self.thread.as_str())
    }
}

impl Gate for ThreadGate {
    fn allows(&self, site: &Site) -> bool {
        self.core.upgrade().is_some_and(|core| {
            core.sites.allows(&self.thread, &Wanted::Site(site.clone()))
                || core.has_full_access(&self.thread)
        })
    }

    fn ask(
        &self,
        site: Site,
        form: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        let (core, thread) = (self.core.clone(), self.thread.clone());
        Box::pin(async move {
            let core = core.upgrade().ok_or("Aere Agents is stopping")?;
            core.ask_for_site(&thread, site, form)
                .await
                .map_err(|e| e.message)
        })
    }

    fn waited(&self) -> Duration {
        self.core
            .upgrade()
            .map_or(Duration::ZERO, |core| core.sites.waited(&self.thread))
    }
}

impl Core {
    /// What `thread`'s agent has to pass in the browser.
    pub(crate) fn site_gate(self: &Arc<Self>, thread: &ThreadId) -> Arc<dyn Gate> {
        Arc::new(ThreadGate {
            core: Arc::downgrade(self),
            thread: thread.clone(),
        })
    }

    /// The thread's turn ended: what was allowed or refused for it is over.
    /// Also before one begins: a card may have been answered in between.
    pub(crate) fn sites_turn_ended(self: &Arc<Self>, thread: &ThreadId) {
        self.setup.turn_ended(thread);
        if self.sites.turn_ended(thread) {
            self.sites_narrowed(thread);
        }
    }

    /// A session of the thread's agent began.
    pub(crate) fn agent_came(self: &Arc<Self>, thread: &ThreadId) -> AgentThere {
        self.sites.session_began(thread);
        AgentThere {
            core: Arc::downgrade(self),
            thread: thread.clone(),
        }
    }

    /// The thread's agent may use less than before.
    pub(crate) fn sites_narrowed(self: &Arc<Self>, thread: &ThreadId) {
        self.pages.end_captures(thread, &*self.site_gate(thread));
    }

    /// The thread has another agent than the one the person said yes to.
    pub(crate) fn sites_new_agent(self: &Arc<Self>, thread: &ThreadId) {
        self.sites.new_agent(thread);
        self.sites_narrowed(thread);
        self.machines_new_agent(thread);
    }

    /// As if the person had said yes to `url` for the session.
    #[cfg(test)]
    pub(crate) fn allow_site_for_test(&self, thread: &ThreadId, url: &str) {
        let site = Site::of(url).unwrap();
        let yes = Some(DecisionKind::AllowSession);
        self.sites.answered(thread, &Wanted::Site(site), yes);
    }

    #[cfg(test)]
    pub(crate) fn site_allowed_for_test(&self, thread: &ThreadId, url: &str) -> bool {
        (self.sites).allows(thread, &Wanted::Site(Site::of(url).unwrap()))
    }

    /// The thread was deleted.
    pub(crate) fn sites_thread_deleted(&self, thread: &ThreadId) {
        self.sites.thread_deleted(thread);
    }

    /// The person cleared the browser's cookies: every yes was to a browser
    /// that was signed in elsewhere.
    pub(crate) fn forget_sites(self: &Arc<Self>) {
        for thread in self.sites.forget() {
            self.sites_narrowed(&thread);
        }
    }

    fn has_full_access(&self, thread: &ThreadId) -> bool {
        self.caller_mode(thread)
            .is_ok_and(|(_, mode)| mode == PermissionMode::FullAccess)
    }

    async fn ask_for_site(
        self: &Arc<Self>,
        thread: &ThreadId,
        site: Site,
        form: bool,
    ) -> CoreResult<()> {
        let name = site.on_card();
        let title = if form {
            format!("send a form to {name}, and use it in this project's browser")
        } else {
            format!("use {name} in this project's browser")
        };
        let reason = "The agent sees and does there what you can.".to_owned();
        let declined = format!(
            "The user didn't allow {site} in the browser. Don't try another way to get \
             there; ask them what they want instead."
        );
        let card = Card {
            title,
            reason,
            covers: name,
            declined,
            does: Some(if form {
                waits::SENDS_FORM
            } else {
                waits::OPENS_SITE
            }),
        };
        self.ask_for(thread, Wanted::Site(site), card).await
    }

    /// Ask the person whether `thread`'s agent may have what is `wanted`,
    /// unless they said already.
    pub(crate) async fn ask_for(
        self: &Arc<Self>,
        thread: &ThreadId,
        wanted: Wanted,
        card: Card,
    ) -> CoreResult<()> {
        let Card {
            title,
            reason,
            covers,
            declined,
            does,
        } = card;
        if self.has_full_access(thread) {
            return Ok(());
        }
        let mut answer = match self.sites.want(thread, &wanted) {
            Standing::Allowed => return Ok(()),
            Standing::Declined => return Err(refused(declined)),
            Standing::TooMany => {
                return Err(refused(format!(
                    "The user is being asked {MAX_CARDS} other things already, so they weren't \
                     asked to let you {title}. Wait for their answers."
                )));
            }
            Standing::Asked(answer) => answer,
            Standing::Unasked(say, answer) => {
                // A task of its own: the card stays up, and its answer
                // counts, whoever stops waiting for it.
                let (core, thread) = (self.clone(), thread.clone());
                let covers = format!("{covers} in this chat, until Aere stops");
                let mut detail = serde_json::json!({ "decision_reason": reason, "covers": covers });
                if let Some(does) = does {
                    detail[waits::DOES] = does.into();
                }
                tokio::spawn(async move {
                    let note = {
                        let (core, thread, wanted) = (core.clone(), thread.clone(), wanted.clone());
                        move |decision| core.sites.answered(&thread, &wanted, Some(decision))
                    };
                    let options = vec![
                        DecisionKind::AllowOnce,
                        DecisionKind::AllowSession,
                        DecisionKind::Deny,
                    ];
                    let decision = core
                        .ask_agent_with(&thread, title, detail, options, note)
                        .await
                        .ok()
                        .flatten();
                    if decision.is_none() {
                        core.sites.answered(&thread, &wanted, None);
                    }
                    say.send_replace(Some(matches!(
                        decision,
                        Some(DecisionKind::AllowSession | DecisionKind::AllowOnce)
                    )));
                });
                answer
            }
        };
        let allowed = answer.wait_for(Option::is_some).await;
        if allowed.is_ok_and(|a| *a == Some(true)) {
            Ok(())
        } else {
            Err(refused(declined))
        }
    }
}

/// The person, in tests of the browser.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Every site is allowed.
    #[derive(Debug)]
    pub(crate) struct AnySite;

    impl Gate for AnySite {
        fn allows(&self, _: &Site) -> bool {
            true
        }
        fn ask(
            &self,
            _: Site,
            _: bool,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
            Box::pin(std::future::ready(Ok(())))
        }
        fn waited(&self) -> Duration {
            Duration::ZERO
        }
    }

    /// Someone who answers when the test says so ([`Person::answer`]).
    #[derive(Debug, Default)]
    pub(crate) struct Person(Mutex<Cards>);

    #[derive(Debug, Default)]
    struct Cards {
        allowed: Vec<Site>,
        open: Vec<(Site, tokio::sync::oneshot::Sender<bool>)>,
        /// Every site there was a card for.
        asked: Vec<String>,
        /// Those that a page was sending a form to.
        forms: Vec<String>,
        since: Option<Instant>,
        waited: Duration,
    }

    impl Person {
        pub(crate) fn allow(&self, url: &str) {
            lock(&self.0).allowed.push(Site::of(url).unwrap());
        }

        /// Take every yes back.
        pub(crate) fn forget(&self) {
            lock(&self.0).allowed.clear();
        }

        pub(crate) fn asked(&self) -> Vec<String> {
            lock(&self.0).asked.clone()
        }

        pub(crate) fn forms(&self) -> Vec<String> {
            lock(&self.0).forms.clone()
        }

        /// Answer the oldest card, once there is one.
        pub(crate) async fn answer(&self, yes: bool) -> String {
            let began = Instant::now();
            loop {
                assert!(began.elapsed().as_secs() < 30, "no card came up");
                {
                    let mut cards = lock(&self.0);
                    if !cards.open.is_empty() {
                        let (site, say) = cards.open.remove(0);
                        if yes {
                            cards.allowed.push(site.clone());
                        }
                        if cards.open.is_empty()
                            && let Some(since) = cards.since.take()
                        {
                            cards.waited += since.elapsed();
                        }
                        let _ = say.send(yes);
                        return site.to_string();
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }

    impl Gate for Person {
        fn allows(&self, site: &Site) -> bool {
            lock(&self.0).allowed.iter().any(|a| a.covers(site))
        }
        fn ask(
            &self,
            site: Site,
            form: bool,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
            let (say, answer) = tokio::sync::oneshot::channel();
            let mut cards = lock(&self.0);
            cards.asked.push(site.to_string());
            if form {
                cards.forms.push(site.to_string());
            }
            cards.open.push((site, say));
            cards.since.get_or_insert_with(Instant::now);
            Box::pin(async move {
                match answer.await {
                    Ok(true) => Ok(()),
                    _ => Err("the person said no".to_owned()),
                }
            })
        }
        fn waited(&self) -> Duration {
            let cards = lock(&self.0);
            cards.waited + cards.since.map_or(Duration::ZERO, |s| s.elapsed())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(url: &str) -> Site {
        Site::of(url).unwrap()
    }

    #[test]
    fn a_site_is_a_scheme_a_host_and_a_port() {
        for (url, shown) in [
            ("https://example.com/a?b#c", "example.com"),
            ("HTTPS://WWW.Example.COM.:443/", "example.com"),
            ("http://example.com", "http://example.com"),
            ("https://example.com:8443/", "example.com:8443"),
            ("http://localhost:3000/x", "http://localhost:3000"),
            ("http://[::1]:80/", "http://[::1]"),
            ("https://user:pass@example.com/", "example.com"),
            ("https://bücher.example/", "xn--bcher-kva.example"),
            // Not a `www.` in front of a name.
            ("https://www.com/", "www.com"),
        ] {
            assert_eq!(site(url).to_string(), shown, "{url}");
        }
        for url in [
            "about:blank",
            "file:///etc/hosts",
            "data:text/html,x",
            "chrome://settings",
            "://",
            "",
        ] {
            assert_eq!(Site::of(url), None, "{url}");
        }
    }

    #[test]
    fn a_yes_covers_its_site_only() {
        let plain = site("http://example.com");
        let secure = site("https://www.example.com");
        assert!(plain.covers(&plain) && plain.covers(&secure));
        assert!(!secure.covers(&plain));
        for other in [
            "https://mail.example.com",
            "https://example.com:8443",
            "http://example.com:8080",
            "https://example.com.evil.test",
            "https://notexample.com",
        ] {
            assert!(!plain.covers(&site(other)), "{other}");
            assert!(!secure.covers(&site(other)), "{other}");
        }
        // Another port of this computer is another program.
        assert!(!site("http://localhost:3000").covers(&site("http://localhost:3001")));
    }

    fn unasked(sites: &Sites, thread: &ThreadId, wanted: &Wanted) -> bool {
        matches!(sites.want(thread, wanted), Standing::Unasked(..))
    }

    fn wanted(url: &str) -> Wanted {
        Wanted::Site(site(url))
    }

    #[test]
    fn answers_last_as_long_as_they_say() {
        let sites = Sites::default();
        let (thread, other) = (ThreadId::new(), ThreadId::new());
        let [once, always, no] = [
            "https://once.test",
            "https://always.test",
            "https://no.test",
        ]
        .map(wanted);
        for (site, decision) in [
            (&once, DecisionKind::AllowOnce),
            (&always, DecisionKind::AllowSession),
            (&no, DecisionKind::Deny),
        ] {
            assert!(unasked(&sites, &thread, site));
            // One card per site, however many want it.
            assert!(matches!(sites.want(&thread, site), Standing::Asked(_)));
            let yes = decision != DecisionKind::Deny;
            sites.answered(&thread, site, Some(decision));
            assert_eq!(sites.allows(&thread, site), yes);
            // One thread's answer is no other's.
            assert!(!sites.allows(&other, site));
        }
        assert!(matches!(sites.want(&thread, &no), Standing::Declined));
        // Says whether a yes went, and there is none the second time.
        assert!(sites.turn_ended(&thread));
        assert!(!sites.turn_ended(&thread));
        assert!(sites.allows(&thread, &always));
        assert!(unasked(&sites, &thread, &once));
        assert!(unasked(&sites, &thread, &no));
        assert_eq!(sites.forget(), std::slice::from_ref(&thread));
        assert!(!sites.allows(&thread, &always));
    }

    #[test]
    fn an_agent_is_there_until_its_last_session_ends() {
        let sites = Sites::default();
        let (thread, other) = (ThreadId::new(), ThreadId::new());
        // One that never ran hasn't left.
        assert!(!sites.agent_left(&thread));
        sites.session_began(&thread);
        sites.session_began(&other);
        // The next one began before the last had ended.
        sites.session_began(&thread);
        assert!(!sites.session_ended(&thread) && !sites.agent_left(&thread));
        assert!(sites.session_ended(&thread) && sites.agent_left(&thread));
        assert!(!sites.agent_left(&other));
        sites.session_began(&thread);
        assert!(!sites.agent_left(&thread));
        // One that is being stopped is gone at once, and stays so when its
        // session ends; the next one isn't touched by that end.
        sites.stopping(&thread);
        assert!(sites.agent_left(&thread));
        sites.session_began(&thread);
        assert!(!sites.session_ended(&thread) && !sites.agent_left(&thread));
        sites.stopping(&thread);
        assert!(sites.session_ended(&thread) && sites.agent_left(&thread));
    }

    #[test]
    fn a_yes_to_a_phone_is_not_one_to_its_apps() {
        let sites = Sites::default();
        let thread = ThreadId::new();
        let [mine, other] = ["one", "two"].map(DeviceId::android_phone);
        let yes = Some(DecisionKind::AllowSession);
        sites.answered(&thread, &Wanted::Phone(mine.clone()), yes);
        sites.answered(&thread, &wanted("https://here.test"), yes);
        assert!(!sites.allows(&thread, &Wanted::Apps(mine.clone())));
        assert!(!sites.allows(&thread, &Wanted::Phone(other)));
        // The browser's cookies have nothing to do with it.
        sites.forget();
        assert!(sites.allows(&thread, &Wanted::Phone(mine)));
        assert!(!sites.allows(&thread, &wanted("https://here.test")));
    }

    #[test]
    fn a_card_nobody_answered_is_no_answer() {
        let sites = Sites::default();
        let thread = ThreadId::new();
        let here = wanted("https://here.test");
        assert!(unasked(&sites, &thread, &here));
        sites.answered(&thread, &here, None);
        assert!(!sites.allows(&thread, &here));
        assert!(unasked(&sites, &thread, &here));
    }

    #[test]
    fn only_the_time_a_card_is_up_counts_as_waiting() {
        let sites = Sites::default();
        let thread = ThreadId::new();
        let here = wanted("https://here.test");
        assert_eq!(sites.waited(&thread), Duration::ZERO);
        let began = Instant::now();
        assert!(unasked(&sites, &thread, &here));
        std::thread::sleep(Duration::from_millis(5));
        // A second card at the same time adds nothing, and its answer
        // doesn't end the wait for the first.
        let there = wanted("https://there.test");
        assert!(unasked(&sites, &thread, &there));
        sites.answered(&thread, &there, Some(DecisionKind::Deny));
        let first = sites.waited(&thread);
        assert!(first >= Duration::from_millis(5) && first <= began.elapsed());
        std::thread::sleep(Duration::from_millis(5));
        assert!(sites.waited(&thread) >= first + Duration::from_millis(5));
        sites.answered(&thread, &here, Some(DecisionKind::AllowOnce));
        let waited = sites.waited(&thread);
        assert!(waited >= first + Duration::from_millis(5) && waited <= began.elapsed());
        // A card about something else keeps no browser command waiting.
        let apps = Wanted::Apps(DeviceId::android("Pixel_8"));
        assert!(unasked(&sites, &thread, &apps));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(sites.waited(&thread), waited);
    }

    #[test]
    fn only_so_many_cards_are_up_at_once() {
        let sites = Sites::default();
        let thread = ThreadId::new();
        let some: Vec<_> = (0..=MAX_CARDS)
            .map(|n| wanted(&format!("https://{n}.test")))
            .collect();
        let (last, first) = some.split_last().unwrap();
        for site in first {
            assert!(unasked(&sites, &thread, site));
        }
        assert!(matches!(sites.want(&thread, last), Standing::TooMany));
        // Another thread's don't count, nor does one that was answered.
        assert!(unasked(&sites, &ThreadId::new(), last));
        sites.answered(&thread, &first[0], Some(DecisionKind::Deny));
        assert!(unasked(&sites, &thread, last));
    }

    #[test]
    fn related_sites_are_told_by_their_domain() {
        for (one, other, related) in [
            ("https://a.example.com", "https://b.example.com", true),
            ("https://example.com", "http://mail.example.com:8080", true),
            ("https://example.com", "https://example.org", false),
            ("https://example.com", "https://notexample.com", false),
            ("http://localhost:1", "http://localhost:2", true),
            ("http://10.0.0.1", "http://192.0.0.1", false),
            ("http://10.0.0.1:1", "http://10.0.0.1:2", true),
        ] {
            assert_eq!(site(one).is_related(&site(other)), related, "{one} {other}");
            assert_eq!(site(other).is_related(&site(one)), related, "{other} {one}");
        }
    }

    #[test]
    fn near_sites_are_on_this_computer_or_its_network() {
        for url in [
            "http://localhost:3000",
            "http://app.localhost",
            "http://127.0.0.2",
            "http://0.0.0.0:80",
            "http://10.1.2.3",
            "http://172.16.0.1",
            "http://192.168.1.1",
            "http://169.254.169.254",
            "http://100.64.0.1",
            "http://[::1]:3000",
            "http://[fd00::1]",
            "http://[fe80::1]",
            "http://[::ffff:127.0.0.1]",
            "http://printer",
            "http://nas.local",
            "http://router.lan",
        ] {
            assert!(site(url).is_near(), "{url}");
        }
        for url in [
            "https://example.com",
            "http://1.1.1.1",
            "http://100.128.0.1",
            "http://172.32.0.1",
            "http://[2606:4700::1]",
            "https://local.example",
            "https://notlocalhost.example",
        ] {
            assert!(!site(url).is_near(), "{url}");
        }
    }

    #[test]
    fn a_card_shows_the_end_of_a_long_name() {
        assert_eq!(site("https://example.com").on_card(), "example.com");
        let long = format!("https://bank.example.{}evil.test:8443", "a.".repeat(60));
        let shown = site(&long).on_card();
        assert!(shown.starts_with('…'), "{shown}");
        assert!(shown.ends_with(".evil.test:8443"), "{shown}");
        assert!(!shown.contains("bank"), "{shown}");
        assert_eq!(shown.chars().count(), 61);
        // That it isn't encrypted is no part of what is cut.
        let plain = site(&long.replace("https:", "http:")).on_card();
        assert_eq!(plain, format!("http://{shown}"));
    }

    #[test]
    fn a_deleted_thread_leaves_no_answers() {
        let sites = Sites::default();
        let thread = ThreadId::new();
        let here = wanted("https://here.test");
        sites.answered(&thread, &here, Some(DecisionKind::AllowSession));
        assert!(sites.allows(&thread, &here));
        sites.thread_deleted(&thread);
        assert!(!sites.allows(&thread, &here));
    }
}
