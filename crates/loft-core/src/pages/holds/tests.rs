use super::*;

fn ago(time: Duration) -> Instant {
    Instant::now().checked_sub(time).unwrap()
}

#[test]
fn whose_doing_it_is_decides() {
    for (used, expected) in [
        (Use::Persons, Verdict::LoadForPerson),
        (Use::Agents, Verdict::Ask),
        (Use::Nobodys, Verdict::Refuse),
    ] {
        assert_eq!(verdict(false, used), expected, "{used:?}");
        assert_eq!(verdict(true, used), Verdict::Load, "{used:?}");
    }
}

#[test]
fn a_load_is_the_agents_near_its_commands_and_the_persons_near_their_clicks() {
    let hold = Hold::default();
    // No agent used the page.
    assert_eq!(hold.whose_doing(false, None, false), Use::Persons);

    // One does now, or did just before.
    let running = hold.running();
    hold.is_agents(true);
    assert_eq!(hold.whose_doing(true, None, false), Use::Agents);
    drop(running);
    assert_eq!(
        hold.whose_doing(false, Some(Instant::now()), false),
        Use::Agents
    );

    // Long ago: the page's own idea.
    let long_ago = ago(AFTERMATH);
    let over = |hold: &Hold| *lock(&lock(&hold.group).done) = Some(long_ago);
    over(&hold);
    assert_eq!(hold.whose_doing(false, Some(long_ago), false), Use::Nobodys);

    // A click of the person's since then counts, for a while; one before a
    // command doesn't, and none does while the agent is at work here.
    hold.used_by_person();
    assert_eq!(hold.whose_doing(false, Some(long_ago), false), Use::Persons);
    assert_eq!(
        hold.whose_doing(false, Some(Instant::now()), false),
        Use::Nobodys
    );
    assert_eq!(hold.whose_doing(true, Some(long_ago), false), Use::Agents);
    *lock(&hold.acted) = Some(ago(THEIRS));
    assert_eq!(hold.whose_doing(false, None, false), Use::Nobodys);
    // Whom the agent handed the tab to takes the time they need.
    assert_eq!(hold.whose_doing(false, None, true), Use::Persons);
    let later = Some(Instant::now());
    assert_eq!(hold.whose_doing(false, later, true), Use::Nobodys);
}

#[test]
fn a_page_takes_what_it_had_in_frames_with_it() {
    let site = |url: &str| Site::of(url).unwrap();
    let mut frames = Frames::default();
    frames.sites.insert(site("https://old.test"), ago(THEIRS));
    frames
        .sites
        .insert(site("https://new.test"), Instant::now());
    frames.own.insert("old".into(), ago(THEIRS));
    frames.forget_before(ago(AFTERMATH));
    assert_eq!(frames.sites.len(), 1);
    assert!(frames.sites.contains_key(&site("https://new.test")));
    assert!(frames.own.is_empty());
}

#[test]
fn windows_that_opened_one_another_count_together() {
    let (opener, window) = (Hold::default(), Hold::default());
    *lock(&opener.gate) = Some(Arc::new(Person::default()));
    drop(opener.running());
    opener.is_agents(true);
    assert!(window.is_alone() && opener.is_alone());
    window.join(&opener);
    assert!(window.gate().is_some());
    assert!(!window.is_alone() && !opener.is_alone());

    // A command in either is at work in both.
    let running = opener.running();
    assert_eq!(window.whose_doing(false, None, false), Use::Agents);
    drop(running);
    assert_eq!(window.whose_doing(false, None, false), Use::Agents);
    *lock(&lock(&window.group).done) = Some(ago(AFTERMATH));
    assert_eq!(window.whose_doing(false, None, false), Use::Nobodys);

    // Until neither shows a page the agent used.
    window.is_agents(false);
    assert_eq!(window.whose_doing(false, None, false), Use::Nobodys);
    opener.is_agents(false);
    assert_eq!(window.whose_doing(false, None, false), Use::Persons);
    // Said twice, counted once.
    opener.is_agents(false);
    opener.is_agents(true);
    opener.is_agents(true);
    opener.is_agents(false);
    assert_eq!(window.whose_doing(false, None, false), Use::Persons);
}

#[test]
fn an_address_the_person_gave_is_theirs_once() {
    let hold = Hold::default();
    hold.sent_by_person(Some("http://bank.test"));
    assert!(!hold.person_sent("http://bank.test/other"));
    // The browser tries the encrypted page first.
    assert!(hold.person_sent("https://bank.test/#top"));
    assert!(!hold.person_sent("https://bank.test/"));
    hold.sent_by_person(Some("https://bank.test/"));
    hold.sent_by_person(None);
    assert!(!hold.person_sent("https://bank.test/"));
}

#[test]
fn frames_that_may_show_more_than_to_a_stranger() {
    let site = |url: &str| Site::of(url).unwrap();
    let shop = [site("https://shop.example")];
    for (frame, more) in [
        ("https://video.test", false),
        ("https://pay.shop.example", true),
        ("https://shop.example:8443", true),
        ("http://192.168.1.1", true),
        ("http://localhost:3000", true),
    ] {
        assert_eq!(shows_more(&shop, &site(frame)), more, "{frame}");
    }
    // Nobody knows whose page it is in.
    assert!(shows_more(&[], &site("https://video.test")));
}

#[test]
fn requests_nobody_sees_are_told_by_their_headers() {
    assert!(unseen(&json!({ "service-worker": "script" })));
    assert!(unseen(&json!({ "Sec-Purpose": "prefetch;prerender" })));
    assert!(unseen(&json!({ "Purpose": "prefetch" })));
    assert!(!unseen(
        &json!({ "Accept": "text/html", "Referer": "https://prefetch.test" })
    ));
    assert!(!unseen(&Value::Null));
}

// -- with a real browser: `cargo test -p loft-core pages::holds -- --ignored` --

use crate::pages::{Browser, DriveOptions, HandoffOutcome, Pages, Unready, Which};
use crate::sites::testing::Person;
use loft_page_script::{BrowserCommand, Target};
use loft_protocol::{HandoffKind, PageButton, PageInput, PageMouse, PageNav};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// Longer than anything here takes; only a test that hangs notices.
const TOO_LONG: Duration = Duration::from_secs(60);

/// A web server on a port of its own that writes down what it was asked.
struct Server {
    port: u16,
    /// `GET /path cookies`.
    seen: Arc<Mutex<Vec<String>>>,
    /// What is under `/held` is answered only once this says so.
    release: watch::Sender<bool>,
}

impl Server {
    /// `answer`: a path's page, or `Err` with where it redirects to.
    async fn start(
        answer: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (release, released) = watch::channel(false);
        let (log, answer) = (seen.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (log, answer, mut released) = (log.clone(), answer.clone(), released.clone());
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read_buf(&mut head).await {
                            Ok(n) if n > 0 => {}
                            _ => return,
                        }
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let mut words = head.split(' ');
                    let method = words.next().unwrap_or_default();
                    let path = words.next().unwrap_or_default();
                    if path == "/favicon.ico" {
                        return;
                    }
                    let cookies = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Cookie: "))
                        .unwrap_or_default();
                    lock(&log).push(format!("{method} {path} {cookies}").trim().to_owned());
                    if path.starts_with("/held") && released.wait_for(|r| *r).await.is_err() {
                        return;
                    }
                    let kind = if path.ends_with(".js") {
                        "text/javascript"
                    } else if path.ends_with(".json") {
                        "application/json"
                    } else {
                        "text/html; charset=utf-8"
                    };
                    let reply = match answer(path) {
                        Ok(body) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\
                             Set-Cookie: who=me; SameSite=None; Secure; Path=/\r\n\
                             Cache-Control: no-store\r\n\
                             Access-Control-Allow-Origin: *\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                        Err(to) => format!(
                            "HTTP/1.1 302 Found\r\nLocation: {to}\r\n\
                             Content-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                    };
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        Self {
            port,
            seen,
            release,
        }
    }

    /// Its address under a name of this computer.
    fn at(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }

    /// Its address, and that address as a card names it.
    fn url(&self, path: &str) -> String {
        self.at("127.0.0.1", path)
    }

    /// Everything it was asked for, without the cookies.
    fn log(&self) -> Vec<String> {
        let what = |line: &String| line.split(' ').take(2).collect::<Vec<_>>().join(" ");
        lock(&self.seen).iter().map(what).collect()
    }

    /// Whether `path` was asked for with the cookie it gives out.
    fn knew(&self, path: &str) -> bool {
        let seen = lock(&self.seen);
        let line = seen.iter().find(|l| l.split(' ').nth(1) == Some(path));
        line.unwrap_or_else(|| panic!("{path} wasn't asked for: {seen:?}"))
            .contains("who=me")
    }
}

fn page(body: &str) -> String {
    format!("<!doctype html><title>secret title</title><body style='margin:0'>{body}")
}

/// A link that is most of the page.
fn link(to: &str) -> String {
    format!(
        "<a id=a href='{to}' style='position:absolute;left:0;top:0;width:200px;height:200px'>x</a>"
    )
}

/// A thread with one tab, its agent, and the person.
struct Lab {
    pages: Pages,
    thread: ThreadId,
    tab: PageId,
    person: Arc<Person>,
    dir: tempfile::TempDir,
}

impl Lab {
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pages = Pages::default();
        let thread = ThreadId::new();
        let tab = Self::tab(&pages, &thread, &dir.path().join("profile"), None).await;
        Self {
            pages,
            thread,
            tab,
            person: Arc::default(),
            dir,
        }
    }

    /// Another tab, that somebody watches: else nothing in it goes on.
    async fn tab(
        pages: &Pages,
        thread: &ThreadId,
        profile: &std::path::Path,
        url: Option<String>,
    ) -> PageId {
        let bus = tokio::sync::broadcast::channel(1024).0;
        let which = Which::New;
        let tab = pages
            .open(
                thread.clone(),
                which,
                url,
                800,
                600,
                1.0,
                None,
                profile,
                bus,
            )
            .await
            .unwrap()
            .id;
        pages.watching(&tab, true).await;
        tab
    }

    async fn run_in(&self, tab: &PageId, command: BrowserCommand) -> Result<Value, BrowserError> {
        let options = DriveOptions {
            gate: Some(self.person.clone()),
            ..DriveOptions::default()
        };
        let name = format!("{command:?}");
        tokio::time::timeout(TOO_LONG, self.pages.drive_with(tab, command, &options))
            .await
            .unwrap_or_else(|_| panic!("{name} never ended"))
    }

    async fn run(&self, command: BrowserCommand) -> Result<Value, BrowserError> {
        self.run_in(&self.tab, command).await
    }

    /// Run `command` while the person answers one card, which has to be for
    /// `site`.
    async fn asked(
        &self,
        site: &str,
        command: BrowserCommand,
        yes: bool,
    ) -> Result<Value, BrowserError> {
        let (card, result) = tokio::join!(self.person.answer(yes), self.run(command));
        assert_eq!(card, site);
        result
    }

    /// The same, with a no that ends the command.
    async fn kept_out(&self, site: &str, command: BrowserCommand) {
        let refused = self.asked(site, command, false).await;
        assert!(
            matches!(refused, Err(BrowserError::Blocked(_))),
            "{refused:?}"
        );
    }

    async fn eval(&self, script: &str) -> Result<Value, BrowserError> {
        self.run(evaluate(script)).await
    }

    /// The person sends the tab to `url`.
    async fn sent_to(&self, url: &str) {
        let to = PageNav::Url {
            url: url.to_owned(),
        };
        self.pages.navigate(&self.tab, to).await.unwrap();
    }

    /// Wait until the agent is told something with `what` in it.
    async fn told(&self, what: &str) {
        let mut notes = String::new();
        until("the agent was told", || {
            let news = self.pages.take_news(&self.tab, &*self.person).1;
            notes.push_str(&news.join("\n"));
            notes.contains(what)
        })
        .await;
    }

    fn click(&self, x: f32, y: f32) {
        for action in [PageMouse::Down, PageMouse::Up] {
            let press = PageInput::Mouse {
                action,
                x,
                y,
                button: PageButton::Left,
                click_count: 1,
                modifiers: 0,
            };
            self.pages.input(&self.tab, press).unwrap();
        }
    }

    fn url(&self) -> String {
        self.pages.info(&self.tab).unwrap().url
    }

    async fn is_at(&self, url: &str) {
        until(url, || self.url() == url).await;
    }

    /// Every window the browser has, whether it is a tab here or not.
    async fn windows(&self) -> usize {
        let browser = self.pages.of_thread(&self.thread).unwrap();
        let targets = browser.cdp.send("Target.getTargets", json!({}), None).await;
        let targets = targets.unwrap()["targetInfos"].take();
        let pages = |t: &&Value| t["type"] == "page";
        targets.as_array().unwrap().iter().filter(pages).count()
    }
}

fn go(url: String) -> BrowserCommand {
    BrowserCommand::Navigate { url }
}

fn evaluate(script: &str) -> BrowserCommand {
    BrowserCommand::Eval {
        script: script.to_owned(),
    }
}

fn click(target: Target) -> BrowserCommand {
    BrowserCommand::Click {
        target,
        button: Default::default(),
        count: 1,
        modifiers: Vec::new(),
    }
}

fn point(x: f64, y: f64) -> Target {
    Target {
        x: Some(x),
        y: Some(y),
        ..Target::default()
    }
}

fn press(key: &str) -> BrowserCommand {
    BrowserCommand::Press {
        key: key.into(),
        target: Target::default(),
        count: 1,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never happened: {what}");
}

/// Nothing reaches a site before the person allowed it, whichever way a
/// command leads there; a no leaves the tab where it was.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_site_is_asked_about_before_anything_reaches_it() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let home = Server::start(|path| match path.strip_prefix("/to/") {
        Some(port) => Err(format!("http://127.0.0.1:{port}/from-redirect")),
        None => Ok(page(&link("/next"))),
    })
    .await;
    let lab = Lab::open().await;
    lab.asked(&home.url(""), go(home.url("/")), true)
        .await
        .unwrap();
    // Allowed: not asked again, nor for its other pages.
    lab.run(click(Target::by_selector("#a"))).await.unwrap();
    lab.is_at(&home.url("/next")).await;
    assert_eq!(lab.person.asked().len(), 1);

    lab.kept_out(&bank.url(""), go(bank.url("/direct"))).await;
    // By a redirect, a script, and a form in a window of its own.
    let redirect = go(home.url(&format!("/to/{}", bank.port)));
    lab.asked(&bank.url(""), redirect.clone(), false)
        .await
        .unwrap_err();
    let script = format!("location.href = '{}'", bank.url("/script"));
    lab.asked(&bank.url(""), evaluate(&script), false)
        .await
        .unwrap();
    // Also a little after the command.
    let later = format!(
        "setTimeout(() => location.href = '{}', 500); return 1",
        bank.url("/later")
    );
    lab.asked(&bank.url(""), evaluate(&later), false)
        .await
        .unwrap();
    let form = format!(
        "const f = document.createElement('form'); f.method = 'post'; f.target = '_blank'; \
         f.action = '{}'; document.body.append(f); f.submit(); \
         await new Promise(r => setTimeout(r, 300)); return 1",
        bank.url("/form")
    );
    assert_eq!(lab.person.forms(), Vec::<String>::new());
    lab.asked(&bank.url(""), evaluate(&form), false)
        .await
        .unwrap();
    assert_eq!(lab.person.forms(), [bank.url("")]);
    assert_eq!(bank.log(), Vec::<String>::new());
    lab.is_at(&home.url("/next")).await;
    until("the window closed", || {
        lab.pages.tabs(&lab.thread).len() == 1
    })
    .await;

    // The same with a yes, which the command waits for.
    let went = lab.asked(&bank.url(""), redirect, true).await.unwrap();
    assert_eq!(went["url"], bank.url("/from-redirect"));
    assert_eq!(bank.log(), ["GET /from-redirect"]);
    assert_eq!(lab.person.asked().len(), 7);
    lab.pages.shutdown().await;
}

/// The person takes the tab where they like; the agent stays out of it
/// there, and hears only which site it is.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_an_agent_stays_out_where_the_person_went() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let home = Server::start(|_| Ok("<!doctype html><title>home</title><body>".into())).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();

    // The person's click, and their address bar.
    let link = format!(
        "document.body.innerHTML = `{}`",
        link(&bank.url("/by-click"))
    );
    lab.eval(&link).await.unwrap();
    lab.click(50.0, 50.0);
    lab.is_at(&bank.url("/by-click")).await;
    lab.sent_to(&home.url("/")).await;
    lab.is_at(&home.url("/")).await;
    lab.run(BrowserCommand::NetworkStart(Default::default()))
        .await
        .unwrap();
    let inside = bank.url("/held/account?number=42");
    let read = evaluate("document.body.innerText");
    // Also while the tab is still on its way.
    let meanwhile = async {
        until("the bank was asked", || bank.log().len() == 2).await;
        assert_eq!(lab.url(), home.url("/"));
        lab.kept_out(&bank.url(""), read.clone()).await;
        bank.release.send_replace(true);
    };
    tokio::join!(lab.sent_to(&inside), meanwhile);
    lab.is_at(&inside).await;
    lab.kept_out(&bank.url(""), read).await;

    until("the page's title", || {
        lab.pages.info(&lab.tab).unwrap().title == "secret title"
    })
    .await;
    let listed = lab.pages.tab_list(&lab.thread, &*lab.person);
    assert_eq!(listed[0]["url"], bank.url(""));
    assert_eq!(listed[0]["title"], "");
    // What it captured ended there.
    lab.told("stopped and thrown away").await;
    // Leaving is no use of the site it leaves; what it comes to is asked
    // about.
    lab.run(go(home.url("/again"))).await.unwrap();
    lab.run(BrowserCommand::NetworkStop(Default::default()))
        .await
        .unwrap_err();
    let back = lab.asked(&bank.url(""), BrowserCommand::Back, false).await;
    let said = format!("{back:?}");
    assert!(
        !said.contains("number=42") && !said.contains("secret title"),
        "{said}"
    );
    lab.is_at(&home.url("/again")).await;
    assert_eq!(bank.log(), ["GET /by-click", "GET /held/account?number=42"]);
    lab.pages.shutdown().await;
}

/// A page that goes somewhere by itself, with no command running, is
/// stopped without a card: also in a window it opened, and while the person
/// has the tab.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_page_goes_nowhere_by_itself() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let home = Server::start(|_| Ok(page(""))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    // On a signal, not on a clock.
    let later = format!(
        "window.other = window.open('/window'); \
         fetch('/held').then(() => {{ other.location.href = '{}'; \
         setTimeout(() => location.href = '{}', 200) }}); return 1",
        bank.url("/window"),
        bank.url("/by-itself"),
    );
    lab.eval(&later).await.unwrap();
    until("the window", || lab.pages.tabs(&lab.thread).len() == 2).await;
    until("its page", || {
        let tabs = lab.pages.tabs(&lab.thread);
        tabs.iter().any(|t| t.url == home.url("/window"))
    })
    .await;
    lab.pages
        .hand_over(&lab.tab, HandoffKind::Handoff, "sign in, please")
        .unwrap();
    let origin = || {
        let handoff = lab.pages.info(&lab.tab).unwrap().agent.handoff;
        handoff.unwrap().origin
    };
    assert_eq!(origin(), home.url(""));
    tokio::time::sleep(AFTERMATH).await;
    home.release.send_replace(true);
    lab.told(&bank.url("")).await;
    until("both were stopped", || {
        let of = |t: &loft_protocol::PageInfo| lab.pages.take_news(&t.id, &*lab.person).1;
        lab.pages
            .tabs(&lab.thread)
            .iter()
            .all(|t| t.id == lab.tab || of(t).iter().any(|n| n.contains(&bank.url(""))))
    })
    .await;
    assert_eq!(bank.log(), Vec::<String>::new());
    assert_eq!(lab.person.asked(), Vec::<String>::new());

    // The card says where the tab is now.
    lab.sent_to(&bank.url("/sign-in")).await;
    lab.is_at(&bank.url("/sign-in")).await;
    assert_eq!(origin(), bank.url(""));
    lab.pages.shutdown().await;
}

/// A window nobody could be asked about, and one the person says no to,
/// close; nothing they were for goes out.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_windows_of_an_agents_page_are_asked_about_too() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let to = bank.url("/window");
    let home = Server::start(move |_| Ok(page(&link(&to)))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    let windows = lab.windows().await;
    let browser = lab.pages.of_thread(&lab.thread).unwrap();
    let mut commands = vec![
        evaluate(&format!("open('{}', '_blank', 'noopener')", bank.url("/a"))),
        evaluate(&format!("open('{}', '_blank', 'popup')", bank.url("/b"))),
    ];
    for modifiers in [vec!["ControlOrMeta"], vec!["Shift"]] {
        commands.push(BrowserCommand::Click {
            target: Target::by_selector("#a"),
            button: Default::default(),
            count: 1,
            modifiers: modifiers.into_iter().map(Into::into).collect(),
        });
    }
    for (n, command) in commands.into_iter().enumerate() {
        let said = format!("{command:?}");
        let answers = async {
            loop {
                lab.person.answer(false).await;
            }
        };
        let done = async {
            let _ = lab.run(command).await;
            // One window came of it, closed by now or about to be.
            until(&said, || lock(&browser.closed).len() == n + 1).await;
            for _ in 0..200 {
                if lab.windows().await == windows {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("a window stayed open after {said}");
        };
        tokio::select! { () = answers => {}, () = done => {} }
    }
    // Asked about where it is known whose the window is.
    assert_eq!(lab.person.asked(), [bank.url(""), bank.url("")]);
    assert_eq!(bank.log(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// Acting inside a frame asks for the frame's site; reading the page around
/// it doesn't.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_frame_is_used_as_its_own_site() {
    const FIELD: &str = "<input id=q aria-label=amount oninput=\"fetch('/typed')\" \
                         onclick=\"fetch('/clicked')\" \
                         style='margin:0;border:0;width:180px;height:80px'>";
    let inner = Server::start(|_| Ok(page(FIELD))).await;
    let outer = Server::start(|path| {
        let src = path.trim_start_matches("/?");
        Ok(page(&format!(
            "<input id=own style='position:absolute;left:0;top:600px;width:60px;height:60px'>\
             <div style='height:700px'></div><iframe id=f src='http://{src}/' \
             style='position:absolute;left:100px;top:700px;width:200px;height:100px;border:0'>\
             </iframe><div style='height:900px'></div><script>scrollTo(0, 600); \
             own.oninput = () => {{ if (own.value === 'ab') f.focus() }}</script>"
        )))
    })
    .await;
    let home = outer.at("home.test", "");
    let framed = |host: &str| go(outer.at("home.test", &format!("/?{host}:{}", inner.port)));

    // On this computer, or of the page's own domain: such a frame is left
    // out, unless it is allowed. Once it no longer is, it is asked about
    // before the page is used again.
    for host in ["localhost", "pay.home.test"] {
        let lab = Lab::open().await;
        let (site, seen) = (inner.at(host, ""), inner.log().len());
        lab.person.allow(&home);
        lab.run(framed(host)).await.unwrap();
        lab.told(&site).await;
        assert_eq!(inner.log().len(), seen);
        lab.person.allow(&site);
        lab.run(framed(host)).await.unwrap();
        assert_eq!(inner.log().len(), seen + 1);
        lab.person.forget();
        lab.person.allow(&home);
        lab.kept_out(&site, evaluate("return 1")).await;
        lab.run(framed(host)).await.unwrap();
        lab.told(&site).await;
        lab.eval("return 1").await.unwrap();
        assert_eq!(inner.log().len(), seen + 1);
        assert_eq!(lab.person.asked(), [site]);
        lab.pages.shutdown().await;
    }

    // Anybody's: it is there for all to see.
    {
        let host = "video.test";
        let lab = Lab::open().await;
        let (site, seen) = (inner.at(host, ""), inner.log().len());
        lab.person.allow(&home);
        lab.run(framed(host)).await.unwrap();

        let read = lab
            .run(BrowserCommand::Snapshot { within: None })
            .await
            .unwrap();
        assert!(
            read["snapshot"].as_str().unwrap().contains("amount"),
            "{read}"
        );
        assert_eq!(lab.person.asked(), Vec::<String>::new());
        let field = Target {
            ref_id: Some(crate::pages::frames::FRAME_REFS + 1),
            ..Target::default()
        };
        let own = Target::by_selector("#own");
        lab.kept_out(&site, click(field.clone())).await;
        lab.kept_out(&site, click(point(150.0, 130.0))).await;
        let fill = BrowserCommand::Fill {
            target: field.clone(),
            value: Some("7".into()),
            checked: None,
            submit: false,
        };
        lab.kept_out(&site, fill).await;
        let drag = BrowserCommand::Drag {
            from: field.clone(),
            to: own.clone(),
            steps: None,
        };
        lab.kept_out(&site, drag).await;
        // Focused by the page: keys would go to the frame. Also when it
        // does so between two of them.
        lab.eval("document.getElementById('f').focus()")
            .await
            .unwrap();
        lab.kept_out(&site, press("a")).await;
        let typing = BrowserCommand::Type {
            target: own.clone(),
            text: "abcdef".into(),
            submit: false,
            insert: false,
        };
        lab.kept_out(&site, typing).await;
        assert_eq!(lab.eval("return own.value").await.unwrap(), json!("ab"));
        // Beside it: the page's own.
        lab.run(click(point(20.0, 20.0))).await.unwrap();
        assert_eq!(inner.log().len(), seen + 1, "{:?}", inner.log());
        // Allowed: it is used.
        lab.asked(&site, click(field), true).await.unwrap();
        until(&format!("the frame of {host} was clicked"), || {
            inner.log().last().is_some_and(|l| l == "GET /clicked")
        })
        .await;
        assert_eq!(lab.person.asked(), vec![site; 7]);
        lab.pages.shutdown().await;
    }
}

/// What a page sends other sites carries nobody's sign-in there, no service
/// worker answers for a site, and each project has its own sign-ins.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_sign_ins_stay_with_their_site_and_project() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let home = Server::start(|path| match path {
        "/worker.js" => Ok("addEventListener('fetch', () => {})".into()),
        _ => Ok(page("home")),
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    // The person signs in there, and is known the next time.
    for path in ["/first", "/second"] {
        lab.sent_to(&bank.at("localhost", path)).await;
        lab.is_at(&bank.at("localhost", path)).await;
    }
    assert!(bank.knew("/second"), "{:?}", lock(&bank.seen));
    lab.run(go(home.url("/"))).await.unwrap();
    let send = format!(
        "await fetch('{}', {{ method: 'POST', mode: 'no-cors', credentials: 'include' }}); \
         return 1",
        bank.at("localhost", "/sent")
    );
    lab.eval(&send).await.unwrap();
    assert!(!bank.knew("/sent"), "{:?}", lock(&bank.seen));
    // Nor does a frame.
    lab.person.allow(&bank.at("localhost", ""));
    let frame = format!(
        "const f = document.createElement('iframe'); f.src = '{}'; \
         const loaded = new Promise(r => f.onload = r); document.body.append(f); await loaded; \
         return 1",
        bank.at("localhost", "/framed")
    );
    lab.eval(&frame).await.unwrap();
    assert!(!bank.knew("/framed"), "{:?}", lock(&bank.seen));

    let worker = "try { await navigator.serviceWorker.register('/worker.js'); \
                  return 'registered' } catch (e) { return e.message }";
    let said = lab.eval(worker).await.unwrap().to_string();
    assert!(said.contains("script"), "{said}");
    assert_eq!(home.log(), ["GET /"]);

    // Another project, at the same time.
    let second = lab.dir.path().join("second");
    let url = bank.at("localhost", "/elsewhere");
    let tab = Lab::tab(&lab.pages, &ThreadId::new(), &second, Some(url.clone())).await;
    until("its page", || lab.pages.info(&tab).unwrap().url == url).await;
    assert!(!bank.knew("/elsewhere"), "{:?}", lock(&bank.seen));
    let once = |path: &str| bank.log().iter().filter(|l| l.ends_with(path)).count() == 1;
    assert!(once("/elsewhere"));
    assert_eq!(lab.pages.running().len(), 2);
    // Removed with its project, browser and all.
    assert!(second.is_dir());
    lab.pages.remove_profile(&second).await;
    assert!(!second.exists());
    assert!(lab.pages.info(&tab).is_none());
    assert_eq!(lab.pages.running().len(), 1);
    // A browser with nothing open makes room for the next project's.
    lab.pages.close(&lab.tab).await.unwrap();
    let third = lab.dir.path().join("third");
    let tab = Lab::tab(&lab.pages, &ThreadId::new(), &third, None).await;
    assert_eq!(lab.pages.running().len(), 1);
    assert!(lab.pages.info(&tab).is_some());
    lab.pages.shutdown().await;
}

/// What the person or another thread's agent copied isn't pasted for an
/// agent.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_an_agent_pastes_only_what_it_copied() {
    let home = Server::start(|_| {
        Ok(page(
            "<textarea id=t style='position:absolute;left:0;top:0;width:200px;height:200px'>\
             </textarea><button style='position:absolute;left:300px;top:0;width:200px;\
             height:200px' onclick=\"navigator.clipboard.writeText('a secret')\
             .then(() => document.title = 'copied')\">Copy</button>\
             <button style='position:absolute;left:600px;top:0;width:200px;height:200px' \
             onclick=\"fetch('/held').then(() => navigator.clipboard.writeText('a secret'))\
             .then(() => document.title = 'late ' + (window.n = (window.n || 0) + 1))\">Late</button>",
        ))
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    let profile = lab.dir.path().join("profile");
    let other = Lab::tab(&lab.pages, &ThreadId::new(), &profile, None).await;
    let field = Target::by_selector("#t");
    let paste = BrowserCommand::Press {
        key: "ControlOrMeta+V".into(),
        target: field.clone(),
        count: 1,
    };
    let holds = async |tab: &PageId| {
        let value = evaluate("return document.getElementById('t').value");
        lab.run_in(tab, value).await.unwrap()
    };
    for tab in [&lab.tab, &other] {
        lab.run_in(tab, go(home.url("/"))).await.unwrap();
    }
    lab.run(BrowserCommand::Type {
        target: field,
        text: "mine".into(),
        submit: false,
        insert: false,
    })
    .await
    .unwrap();
    for key in ["ControlOrMeta+A", "ControlOrMeta+C", "ArrowRight"] {
        lab.run(press(key)).await.unwrap();
    }
    lab.run(paste.clone()).await.unwrap();
    assert_eq!(holds(&lab.tab).await, json!("minemine"));
    lab.run_in(&other, paste.clone()).await.unwrap_err();
    assert_eq!(holds(&other).await, json!(""));

    lab.click(400.0, 100.0);
    until("the person copied", || {
        lab.pages.info(&lab.tab).unwrap().title == "copied"
    })
    .await;
    lab.run(paste.clone()).await.unwrap_err();
    assert_eq!(holds(&lab.tab).await, json!("minemine"));

    // The page may copy only a while after their click, and the agent may
    // have done something in between. Whichever keys it pastes with.
    for (n, key) in ["ControlOrMeta+V", "Shift+Insert", "ControlOrMeta+Shift+V"]
        .into_iter()
        .enumerate()
    {
        home.release.send_replace(false);
        lab.click(700.0, 100.0);
        until("they clicked", || {
            home.log().iter().filter(|l| *l == "GET /held").count() == n + 1
        })
        .await;
        lab.run_in(&other, press("x")).await.unwrap();
        home.release.send_replace(true);
        until("the page copied", || {
            lab.pages.info(&lab.tab).unwrap().title == format!("late {}", n + 1)
        })
        .await;
        let paste = BrowserCommand::Press {
            key: key.into(),
            target: Target::by_selector("#t"),
            count: 1,
        };
        lab.run_in(&other, paste).await.unwrap_err();
        assert!(!holds(&other).await.to_string().contains("secret"));
    }
    lab.pages.shutdown().await;
}

/// What the person shows an agent on a site it may not use, it isn't told.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_demonstration_leaves_out_other_sites() {
    let bank =
        Server::start(|_| Ok(page("<button style='width:200px;height:200px'>Pay Ada"))).await;
    let to = bank.url("/account?number=42");
    let home = Server::start(move |_| Ok(page(&link(&to)))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    let (shown, _) = lab
        .pages
        .hand_over(&lab.tab, HandoffKind::Demonstrate, "how to pay")
        .unwrap();
    lab.click(50.0, 50.0);
    lab.is_at(&bank.url("/account?number=42")).await;
    lab.click(50.0, 50.0);
    until("the clicks were seen", || shown.steps().len() >= 2).await;
    lab.sent_to(&home.url("/after")).await;
    until("the last page was seen", || {
        shown.summary().join("\n").contains("/after")
    })
    .await;
    lab.pages.handover_done(&lab.tab).unwrap();
    assert_eq!(shown.outcome(), Some(HandoffOutcome::Continued));
    let steps = json!(shown.steps()).to_string() + &shown.summary().join("\n");
    assert!(steps.contains(&bank.url("")), "{steps}");
    assert!(!steps.contains("Ada"), "{steps}");
    assert!(!shown.summary().join("\n").contains("number=42"), "{steps}");
    lab.pages.shutdown().await;
}

/// A dialog where the person went isn't kept for the agent, nor told to it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_dialog_on_another_site_is_the_persons() {
    let bank = Server::start(|_| {
        Ok(
            "<!doctype html><script>alert('your code: 42'); document.title = 'after'</script>"
                .into(),
        )
    })
    .await;
    let home = Server::start(|_| Ok(page("home"))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    lab.sent_to(&bank.url("/")).await;
    let began = Instant::now();
    until("the page went on", || {
        lab.pages.info(&lab.tab).unwrap().title == "after"
    })
    .await;
    // Long before the agent's time to answer one runs out.
    assert!(began.elapsed() < Duration::from_secs(20));
    let read = lab.asked(&bank.url(""), evaluate("return 1"), false).await;
    let said = format!("{read:?} {:?}", lab.pages.take_news(&lab.tab, &*lab.person));
    assert!(!said.contains("42"), "{said}");
    lab.pages.shutdown().await;
}

/// Frames go on by themselves, and have frames of their own: what an agent
/// may not use is left out there too.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_frames_of_frames_are_left_out_too() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let port = bank.port;
    let video = Server::start(move |_| {
        Ok(page(&format!(
            "<iframe src='http://bank.home.test:{port}/nested' onload=\"fetch('/there')\"></iframe>\
             <script>fetch('/held').then(() => \
             location.href = 'http://bank.home.test:{port}/own')</script>"
        )))
    })
    .await;
    let framed = video.at("video.test", "/");
    let home = Server::start(move |_| Ok(page(&format!("<iframe src='{framed}'></iframe>")))).await;
    let lab = Lab::open().await;
    let asked = |path: &'static str| video.log().contains(&format!("GET {path}"));
    lab.person.allow(&home.at("home.test", ""));
    lab.run(go(home.at("home.test", "/"))).await.unwrap();
    until("the frame's own frame was dealt with", || asked("/there")).await;
    video.release.send_replace(true);
    lab.told(&bank.at("bank.home.test", "")).await;
    lab.eval("return 1").await.unwrap();
    assert_eq!(bank.log(), Vec::<String>::new());
    assert_eq!(lab.person.asked(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// What the person's page had in frames before the agent came is asked
/// about, however deep it is; loaded again, the page goes without.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_frames_from_before_the_agent_are_asked_about() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let port = bank.port;
    let nested = Server::start(move |_| {
        Ok(page(&format!(
            "<iframe src='http://bank.home.test:{port}/nested'></iframe>"
        )))
    })
    .await;
    let video = nested.at("video.test", "/");
    let home = Server::start(move |path| {
        Ok(page(&match path {
            "/nested" => format!("<iframe src='{video}'></iframe>"),
            "/plain" => String::new(),
            _ => format!("<iframe src='http://bank.home.test:{port}/direct'></iframe>"),
        }))
    })
    .await;
    let site = bank.at("bank.home.test", "");
    let lab = Lab::open().await;
    lab.person.allow(&home.at("home.test", ""));
    for (n, path) in ["/direct", "/nested"].into_iter().enumerate() {
        let url = home.at("home.test", path);
        lab.sent_to(&url).await;
        until("the frame's page", || bank.log().len() == n + 1).await;
        let refused = lab.asked(&site, evaluate("return 1"), false).await;
        let said = format!("{refused:?}");
        assert!(said.contains("load the page again"), "{said}");
        lab.run(go(url)).await.unwrap();
        lab.eval("return 1").await.unwrap();
        assert_eq!(bank.log().len(), n + 1, "{:?}", bank.log());
        // The next page has nothing of it.
        lab.sent_to(&home.at("home.test", "/plain")).await;
        lab.is_at(&home.at("home.test", "/plain")).await;
        lab.eval("return 1").await.unwrap();
    }
    assert_eq!(lab.person.asked(), [site.clone(), site]);
    lab.pages.shutdown().await;
}

/// What the browser and the system say about a page that should be gone.
async fn looks(browser: &Browser, page: &crate::pages::Page) -> String {
    let soon = Duration::from_secs(5);
    let version = browser.cdp.send("Browser.getVersion", json!({}), None);
    let mut out = format!("{:?}", version.await.map(|v| v["product"].clone()));
    let script = json!({ "expression": "1 + 1" });
    let alive = browser
        .cdp
        .send_within("Runtime.evaluate", script, Some(&page.session), soon);
    out += &format!("\nthe page answers: {:?}", alive.await);
    for file in ["core_pattern", "yama/ptrace_scope"] {
        let says = std::fs::read_to_string(format!("/proc/sys/kernel/{file}"));
        out += &format!("\n{file}: {says:?}");
    }
    let info = browser
        .cdp
        .send("SystemInfo.getProcessInfo", json!({}), None);
    for process in info.await.unwrap()["processInfo"].as_array().unwrap() {
        let status = std::fs::read_to_string(format!("/proc/{}/status", process["id"]));
        let status = status.unwrap_or_default();
        let wanted = ["State", "PPid", "VmSize", "VmRSS", "CoreDumping"];
        let lines = status
            .lines()
            .filter(|l| wanted.iter().any(|w| l.starts_with(w)));
        out += &format!("\n{process} {:?}", lines.collect::<Vec<_>>());
    }
    out
}

/// A window whose page crashed is closed: nothing can send it on.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_crashed_window_is_closed() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let home = Server::start(|_| Ok(page("home"))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.at("home.test", ""));
    lab.person.allow(&home.at("other.test", ""));
    lab.run(go(home.at("home.test", "/"))).await.unwrap();
    // Another site's, so that only its own process goes.
    let open = format!(
        "window.other = window.open('{}'); return 1",
        home.at("other.test", "/window")
    );
    lab.eval(&open).await.unwrap();
    until("the window", || {
        let tabs = lab.pages.tabs(&lab.thread);
        tabs.iter().any(|t| t.url.ends_with("/window"))
    })
    .await;
    let tabs = lab.pages.tabs(&lab.thread);
    let window = tabs.iter().find(|t| t.id != lab.tab).unwrap();
    let (browser, page) = lab.pages.page(&window.id).unwrap();
    // The browser doesn't answer this one: the page is gone.
    let (crashing, session) = (browser.clone(), page.session.clone());
    tokio::spawn(async move {
        let crash = crashing.cdp.send("Page.crash", json!({}), Some(&session));
        drop(crash.await);
    });
    let crashed = Instant::now();
    loop {
        let targets = browser.cdp.send("Target.getTargets", json!({}), None).await;
        let targets = targets.unwrap()["targetInfos"].take();
        let mut all = targets.as_array().unwrap().iter();
        if !all.any(|t| t["targetId"] == page.target.as_str()) {
            break;
        }
        let known = lab.pages.info(&window.id).is_some();
        let closing = lock(&browser.closed).contains(&page.target);
        assert!(
            crashed.elapsed() < TOO_LONG,
            "it stayed open (still a tab: {known}, told to close: {closing}): {targets}\n{}",
            looks(&browser, &page).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lab.pages.tabs(&lab.thread).len(), 1);
    let send = format!(
        "window.other.location.href = '{}'; \
         await new Promise(r => setTimeout(r, 500)); return 1",
        bank.url("/after")
    );
    lab.eval(&send).await.unwrap();
    assert_eq!(bank.log(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// A capture tells what other sites answered, but not what they answered
/// where a sign-in may be behind it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_capture_leaves_out_what_other_sites_answered() {
    let server = Server::start(|path| {
        Ok(if path.ends_with(".json") {
            format!("{{\"answer\": \"{path}\"}}")
        } else {
            page("home")
        })
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&server.at("home.test", ""));
    lab.run(go(server.at("home.test", "/"))).await.unwrap();
    let start = BrowserCommand::NetworkStart(Default::default());
    lab.run(start).await.unwrap();
    let fetch = format!(
        "for (const url of ['/own.json', '{}', '{}']) await (await fetch(url)).text(); return 1",
        server.at("bank.home.test", "/bank.json"),
        server.at("video.test", "/video.json"),
    );
    lab.eval(&fetch).await.unwrap();
    // The page has an answer a moment before the browser says so.
    loop {
        let status = lab.run(BrowserCommand::NetworkStatus).await.unwrap();
        if status["entry_count"].as_u64() >= Some(3) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let stop = BrowserCommand::NetworkStop(Default::default());
    let stopped = lab.run(stop).await.unwrap();
    let all = stopped["exchanges"].as_array().unwrap();
    for (path, told) in [
        ("/own.json", true),
        ("/bank.json", false),
        ("/video.json", true),
    ] {
        let one = all
            .iter()
            .find(|e| e["request"]["url"].as_str().unwrap().ends_with(path))
            .unwrap_or_else(|| panic!("no {path} in {stopped}"));
        let response = &one["response"];
        assert_eq!(response["status"], 200);
        let headers = response["headers"].as_array().unwrap();
        assert_eq!(headers.is_empty(), !told, "{one}");
        let body = response["body"]["text"].as_str();
        assert_eq!(body.is_some_and(|b| b.contains(path)), told, "{one}");
    }
    // Until the yes ends, which ends the capture too.
    lab.run(BrowserCommand::NetworkStart(Default::default()))
        .await
        .unwrap();
    lab.person.forget();
    lab.pages.end_captures(&lab.thread, &*lab.person);
    lab.told("stopped and thrown away").await;
    lab.person.allow(&server.at("home.test", ""));
    lab.run(BrowserCommand::NetworkStop(Default::default()))
        .await
        .unwrap_err();
    lab.pages.shutdown().await;
}

/// The person may click while an agent pastes.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_paste_goes_through_while_the_person_clicks() {
    let home = Server::start(|_| {
        Ok(page(
            "<textarea id=t style='width:200px;height:200px'></textarea>",
        ))
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    let clicks = async {
        loop {
            lab.click(100.0, 100.0);
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    let pastes = async {
        for _ in 0..5 {
            lab.run(BrowserCommand::Paste {
                target: Target::by_selector("#t"),
                text: "ab".into(),
                html: None,
            })
            .await
            .unwrap();
        }
    };
    tokio::select! { () = clicks => {}, () = pastes => {} }
    // Where the clicks put the caret, each went in whole or in another.
    let value = lab.eval("return t.value").await.unwrap();
    assert_eq!(value.as_str().map(str::len), Some(10), "{value}");
    lab.pages.shutdown().await;
}

/// A page that loads itself again, as a site someone works on does, goes on
/// after the agent's turn.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_page_loads_itself_again_after_the_agent() {
    let home = Server::start(|_| {
        Ok(page(
            "<script>fetch('/held').then(() => fetch('/count')).then(() => \
             setTimeout(() => location.reload(), 300))</script>",
        ))
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    lab.person.forget();
    home.release.send_replace(true);
    let loads = || home.log().iter().filter(|l| *l == "GET /").count();
    // Just after the command, and long after it.
    let began = Instant::now();
    until("it loads again and again", || {
        loads() > 2 && began.elapsed() > AFTERMATH + Duration::from_secs(1)
    })
    .await;
    let then = loads();
    until("and still does", || loads() > then + 2).await;
    assert_eq!(lab.person.asked(), Vec::<String>::new());
    lab.kept_out(&home.url(""), evaluate("return 1")).await;
    lab.pages.shutdown().await;
}

/// The person signs in where the agent handed them the tab, in their own
/// time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_handed_over_tab_goes_where_the_person_sends_it() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let to = bank.url("/signed-in");
    let home = Server::start(move |_| {
        Ok(page(&format!(
            "<button style='width:200px;height:200px' onclick=\"fetch('/held')\
             .then(() => location.href = '{to}')\">Sign in"
        )))
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    lab.pages
        .hand_over(&lab.tab, HandoffKind::Handoff, "sign in, please")
        .unwrap();
    lab.click(50.0, 50.0);
    tokio::time::sleep(THEIRS + Duration::from_secs(1)).await;
    home.release.send_replace(true);
    lab.is_at(&bank.url("/signed-in")).await;
    assert_eq!(lab.person.asked(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// A tab that is sent elsewhere while a card is up goes there: the answer
/// to the card changes nothing any more.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_only_the_last_place_a_tab_is_sent_to_counts() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let shop = Server::start(|_| Ok(page("things"))).await;
    let home = Server::start(|_| Ok(page("home"))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    let both = format!(
        "location.href = '{}'; setTimeout(() => location.href = '{}', 200); return 1",
        bank.url("/first"),
        shop.url("/second")
    );
    let answers = async {
        until("both cards", || lab.person.asked().len() == 2).await;
        [lab.person.answer(true).await, lab.person.answer(true).await]
    };
    let (cards, done) = tokio::join!(answers, lab.eval(&both));
    assert_eq!(cards, [bank.url(""), shop.url("")]);
    done.unwrap();
    lab.is_at(&shop.url("/second")).await;
    assert_eq!(bank.log(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// Nothing is loaded ahead of time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_pages_are_not_loaded_ahead() {
    let home = Server::start(|_| {
        Ok(page(
            "<script type=speculationrules>\
             {\"prefetch\": [{\"source\": \"list\", \"urls\": [\"/fetched\"], \
             \"eagerness\": \"immediate\"}], \"prerender\": [{\"source\": \"list\", \
             \"urls\": [\"/rendered\"], \"eagerness\": \"immediate\"}]}</script>",
        ))
    })
    .await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    lab.eval("await new Promise(r => setTimeout(r, 1500)); return 1")
        .await
        .unwrap();
    assert_eq!(home.log(), ["GET /"]);
    lab.pages.shutdown().await;
}

/// A file the person looks at in the tab is theirs, unless it is in the
/// agent's own workspace.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_file_the_person_opened_is_not_the_agents() {
    let lab = Lab::open().await;
    let folder = lab.dir.path().canonicalize().unwrap();
    let file = folder.join("letter.html");
    std::fs::write(&file, page("dear")).unwrap();
    let url = url::Url::from_file_path(&file).unwrap().to_string();
    lab.pages.open_file(&lab.tab, &url).await.unwrap();
    lab.is_at(&url).await;
    let read = evaluate("return document.body.innerText");
    let refused = lab.run(read.clone()).await.unwrap_err();
    assert!(!format!("{refused:?}").contains("dear"), "{refused:?}");
    let options = DriveOptions {
        gate: Some(lab.person.clone()),
        file_roots: vec![folder],
        ..DriveOptions::default()
    };
    let told = lab.pages.drive_with(&lab.tab, read, &options).await;
    assert_eq!(told.unwrap(), json!("dear"));
    lab.pages.shutdown().await;
}

/// The person takes the tab elsewhere in the middle of a command: it ends
/// there, whatever it was doing.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_command_ends_where_the_person_takes_the_tab() {
    const FIELD: &str = "<input id=own autofocus oninput=\"fetch('/typed')\"><script>\
                         own.focus()</script>";
    let bank = Server::start(|_| Ok(page(FIELD))).await;
    let home = Server::start(|_| Ok(page(FIELD))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url(""));
    lab.run(go(home.url("/"))).await.unwrap();
    let typing = lab.run(BrowserCommand::Type {
        target: Target::by_selector("#own"),
        text: "x".repeat(600),
        submit: false,
        insert: false,
    });
    let away = async {
        until("it types", || home.log().len() > 5).await;
        lab.sent_to(&bank.url("/account")).await;
    };
    let (typed, ()) = tokio::join!(typing, away);
    let said = format!("{typed:?}");
    assert!(said.contains(&bank.url("")), "{said}");
    lab.is_at(&bank.url("/account")).await;
    // Were a key still on its way, it would be there before this.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(bank.log(), ["GET /account"]);
    assert_eq!(lab.person.asked(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// What an agent captures ends when the page shows a frame it may not use,
/// and when its yes to one that is there ends.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_capture_ends_where_such_a_frame_is() {
    let bank = Server::start(|_| Ok(page("<script>console.log('balance 42')</script>"))).await;
    let port = bank.port;
    let home = Server::start(move |path| {
        Ok(page(&match path {
            "/plain" => String::new(),
            _ => format!("<iframe src='http://bank.home.test:{port}/'></iframe>"),
        }))
    })
    .await;
    let (plain, framed) = (
        home.at("home.test", "/plain"),
        home.at("home.test", "/framed"),
    );
    let lab = Lab::open().await;
    let heard = async || {
        let read = BrowserCommand::ConsoleRead(Default::default());
        format!("{:?}", lab.run(read).await)
    };
    lab.person.allow(&plain);
    lab.run(go(plain.clone())).await.unwrap();
    lab.run(BrowserCommand::ConsoleStart).await.unwrap();
    lab.sent_to(&framed).await;
    until("the frame's page", || bank.log().len() == 1).await;
    lab.told("stopped and thrown away").await;
    lab.run(go(plain.clone())).await.unwrap();
    let said = heard().await;
    assert!(!said.contains("balance"), "{said}");

    lab.person.allow(&bank.at("bank.home.test", ""));
    lab.run(BrowserCommand::ConsoleStart).await.unwrap();
    lab.run(go(framed)).await.unwrap();
    assert!(heard().await.contains("balance"));
    lab.person.forget();
    lab.person.allow(&plain);
    lab.pages.end_captures(&lab.thread, &*lab.person);
    lab.told("stopped and thrown away").await;
    lab.run(go(plain)).await.unwrap();
    let said = heard().await;
    assert!(!said.contains("balance"), "{said}");
    lab.pages.shutdown().await;
}

/// A file or an empty page has nothing of the page before it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_pages_without_an_address_have_no_old_frames() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let port = bank.port;
    let home = Server::start(move |_| {
        Ok(page(&format!(
            "<iframe src='http://bank.home.test:{port}/'></iframe>"
        )))
    })
    .await;
    let lab = Lab::open().await;
    let folder = lab.dir.path().canonicalize().unwrap();
    let file = folder.join("report.html");
    std::fs::write(&file, page("a report")).unwrap();
    let options = DriveOptions {
        gate: Some(lab.person.clone()),
        file_roots: vec![folder],
        ..DriveOptions::default()
    };
    let run = |command| lab.pages.drive_with(&lab.tab, command, &options);
    let file = url::Url::from_file_path(&file).unwrap().to_string();
    for (n, to) in [file, "about:blank".to_owned()].into_iter().enumerate() {
        lab.sent_to(&home.at("home.test", "/")).await;
        until("the frame's page", || bank.log().len() == n + 1).await;
        tokio::time::sleep(JUST_NOW + Duration::from_millis(200)).await;
        run(go(to)).await.unwrap();
        run(evaluate("return 1")).await.unwrap();
    }
    assert_eq!(lab.person.asked(), Vec::<String>::new());
    lab.pages.shutdown().await;
}

/// The two ways to hand a tab over are asked about each for itself.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_handoff_is_no_demonstration() {
    let lab = Lab::open().await;
    let kinds = [HandoffKind::Handoff, HandoffKind::Demonstrate];
    let with_them = || kinds.map(|kind| lab.pages.is_handed_over(&lab.tab, kind));
    lab.pages
        .hand_over(&lab.tab, HandoffKind::Handoff, "sign in, please")
        .unwrap();
    assert_eq!(with_them(), [true, false]);
    lab.pages.handover_done(&lab.tab).unwrap();
    // The agent hasn't heard.
    assert_eq!(with_them(), [true, false]);
    lab.pages.shutdown().await;
}

/// While the browser holds a page back for the person's answer, whoever
/// wants something of that page waits, and nobody else.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_question_holds_up_no_other_browser() {
    let bank = Server::start(|_| Ok(page("money"))).await;
    let to = bank.at("localhost", "/");
    let home = Server::start(move |_| Ok(page(&link(&to)))).await;
    let lab = Lab::open().await;
    lab.person.allow(&home.url("/"));
    lab.run(go(home.url("/"))).await.unwrap();

    let clicks = lab.run(click(point(50.0, 50.0)));
    let looks = async {
        until("they are asked", || lab.person.asked().len() == 1).await;
        let bus = tokio::sync::broadcast::channel(1024).0;
        let tab = Which::Tab(lab.tab.clone());
        let profile = lab.dir.path().join("profile");
        let thread = lab.thread.clone();
        let _ = lab
            .pages
            .open(thread, tab, None, 500, 400, 1.0, None, &profile, bus)
            .await;
    };
    let others = async {
        until("their window has another size", || {
            lab.pages.info(&lab.tab).unwrap().width == 500
        })
        .await;
        let second = lab.dir.path().join("second");
        let thread = ThreadId::new();
        let opens = Lab::tab(&lab.pages, &thread, &second, None);
        let soon = Duration::from_secs(15);
        let tab = tokio::time::timeout(soon, opens).await.unwrap();
        assert!(lab.pages.info(&tab).is_some());
        assert_eq!(lab.pages.running().len(), 2);
        // Nor does it hold up what ends the browsers.
        let ends = lab.pages.keep_from(9, &[]);
        tokio::time::timeout(soon, ends).await.unwrap();
        assert!(lab.pages.running().is_empty());
    };
    let _ = tokio::join!(clicks, looks, others);
    assert!(bank.log().is_empty(), "{:?}", bank.log());

    // Once the daemon goes down, none starts.
    lab.pages.shutdown().await;
    let profile = lab.dir.path().join("profile");
    let bus = tokio::sync::broadcast::channel(1024).0;
    let thread = lab.thread.clone();
    let late = lab
        .pages
        .open(thread, Which::New, None, 800, 600, 1.0, None, &profile, bus);
    late.await.unwrap_err();
    assert!(lab.pages.running().is_empty());
}

/// Whoever asked for a tab may stop waiting while the browser starts (a
/// script that ends): that one is gone before the next starts.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts a real browser"]
async fn live_a_browser_nobody_waited_for_is_not_left_over() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let pages = Pages::default();
    let thread = ThreadId::new();
    let bus = tokio::sync::broadcast::channel(1024).0;
    let half = Browser::start(None, &profile, &[], bus).await.unwrap();
    lock(&pages.browsers).insert(profile.clone(), half.clone());
    drop(Unready(Some(half.clone())));

    let home = Server::start(|_| Ok(page("home"))).await;
    let tab = Lab::tab(&pages, &thread, &profile, Some(home.url("/"))).await;
    let running = pages.of_thread(&thread).unwrap();
    assert!(!Arc::ptr_eq(&running, &half), "one that wasn't set up");
    let all = std::process::Command::new("ps")
        .args(["-axww", "-o", "args="])
        .output()
        .unwrap();
    let all = String::from_utf8_lossy(&all.stdout).into_owned();
    let ours = format!("--user-data-dir={}", profile.display());
    let browsers = |l: &&str| l.contains(&ours) && !l.contains("--type=");
    assert_eq!(all.lines().filter(browsers).count(), 1);
    until("its page", || {
        pages.info(&tab).unwrap().url == home.url("/")
    })
    .await;
    pages.shutdown().await;
}
