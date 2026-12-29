// Added for Aere Agents.
use super::*;
use crate::{CoreOptions, RemotePolicy};
use loft_harness::fake::FakeHarness;
use loft_protocol::{HarnessId, ItemId, PartCopy, ProjectId, Request, Response, WorkbenchPart};
use loft_store::Store;
use serde_json::{Value, json};
use std::net::{IpAddr, SocketAddr};

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let picture = image::RgbImage::new(width, height);
    picture.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A web of its own: what stands at which address. It writes down who was asked.
#[derive(Default)]
struct Web {
    pages: Mutex<HashMap<String, Page>>,
    names: Mutex<HashMap<String, Vec<IpAddr>>>,
    asked: Mutex<Vec<String>>,
}

#[derive(Clone)]
enum Page {
    Is(&'static str, Vec<u8>),
    Sends(&'static str),
    Status(u16),
    Silent,
}

impl Web {
    fn has(&self, address: &str, page: Page) {
        lock(&self.pages).insert(address.to_owned(), page);
    }

    fn picture(&self, address: &str) {
        self.has(address, Page::Is("image/png", png(6, 4)));
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.asked))
    }
}

impl PictureWeb for Web {
    fn look_up(&self, host: &str, _: u16) -> Vec<IpAddr> {
        let names = lock(&self.names);
        let known = names.get(host).cloned();
        known.unwrap_or_else(|| vec!["93.184.216.34".parse().unwrap()])
    }

    fn ask(&self, url: &Url, to: &[SocketAddr], _: Duration) -> Result<WebAnswer, NoPicture> {
        assert!(!to.is_empty() && to.iter().all(|to| address::is_public(to.ip())));
        lock(&self.asked).push(url.to_string());
        let page = lock(&self.pages).get(url.as_str()).cloned();
        let answer = |status, location: Option<&str>, mime: &str, body| {
            Ok(WebAnswer {
                status,
                location: location.map(str::to_owned),
                mime: mime.to_owned(),
                body: Box::new(std::io::Cursor::new(body)),
            })
        };
        match page {
            Some(Page::Is(mime, body)) => answer(200, None, mime, body),
            Some(Page::Sends(to)) => answer(302, Some(to), "text/html", Vec::new()),
            Some(Page::Status(status)) => answer(status, None, "text/html", Vec::new()),
            Some(Page::Silent) => Err(NoPicture::Offline),
            None => answer(404, None, "text/html", Vec::new()),
        }
    }
}

// MARK: - Asking the web

fn get(web: &Web, address: &str, leave: Leave, is_pressed: bool) -> Got {
    web::fetch(
        web,
        Url::parse(address).unwrap(),
        leave,
        is_pressed,
        LOADING,
    )
}

#[test]
fn what_an_address_answers() {
    let web = Web::default();
    web.picture("https://a.com/x.png");
    web.has("https://a.com/film", Page::Is("Video/mp4", vec![1]));
    web.has(
        "https://a.com/page",
        Page::Is("text/html; charset=utf-8", vec![1]),
    );
    web.has("https://a.com/gone", Page::Status(410));
    web.has("https://a.com/no", Page::Status(403));
    web.has("https://a.com/off", Page::Silent);
    let big = vec![0; web::MOST_BYTES as usize + 1];
    web.has("https://a.com/big", Page::Is("image/png", big));
    let of = |path: &str| {
        get(
            &web,
            &format!("https://a.com/{path}"),
            Leave::ItsSite,
            false,
        )
    };
    assert_eq!(of("x.png"), Got::Bytes(png(6, 4), "image/png".into()));
    assert_eq!(of("film"), Got::Plays("video/mp4".into()));
    assert_eq!(of("page"), Got::Nothing);
    assert_eq!(of("gone"), Got::Missing);
    assert_eq!(of("nothing here"), Got::Missing);
    assert_eq!(of("no"), Got::Nothing);
    assert_eq!(of("off"), Got::Offline);
    assert_eq!(of("big"), Got::Nothing);
}

#[test]
fn it_is_sent_on_only_where_it_may_go() {
    let web = Web::default();
    let sends = |to| web.has("https://a.com/x", Page::Sends(to));
    web.picture("https://b.a.com/x");
    web.picture("https://b.com/x");
    web.picture("https://i.ytimg.com/x");
    web.picture("https://b.a.com/logout");
    let is_got = |got: &Got| matches!(got, Got::Bytes(..));
    for (to, its_site, anywhere, pressed) in [
        ("https://b.a.com/x", true, true, true),
        ("//b.a.com/x", true, true, true),
        ("https://i.ytimg.com/x", true, true, true),
        ("https://b.com/x", false, true, true),
        // It does something there.
        ("https://b.a.com/logout", false, false, true),
    ] {
        sends(to);
        for (leave, is_pressed, may) in [
            (Leave::ItsSite, false, its_site),
            (Leave::Anywhere, false, anywhere),
            (Leave::Anywhere, true, pressed),
        ] {
            let got = get(&web, "https://a.com/x", leave, is_pressed);
            assert_eq!(is_got(&got), may, "{to} {leave:?} {got:?}");
            assert_eq!(got == Got::Elsewhere, !may, "{to} {leave:?} {got:?}");
        }
    }
    // Never into the person's own network, nor over a line that others read, whoever pressed.
    for to in [
        "https://192.168.1.1/x",
        "https://localhost/x",
        "http://b.com/x",
        "ftp://b.com/x",
    ] {
        sends(to);
        web.asked();
        assert_eq!(
            get(&web, "https://a.com/x", Leave::Anywhere, true),
            Got::Nothing
        );
        assert_eq!(web.asked().len(), 1, "{to}");
    }
    // An open host sends on to open ones alone.
    web.has(
        "https://i.ytimg.com/y",
        Page::Sends("https://b.ytimg.com/x"),
    );
    assert_eq!(
        get(&web, "https://i.ytimg.com/y", Leave::OpenHosts, false),
        Got::Elsewhere
    );
    // Round and round.
    sends("https://a.com/x");
    web.asked();
    assert_eq!(
        get(&web, "https://a.com/x", Leave::ItsSite, false),
        Got::Nothing
    );
    assert_eq!(web.asked().len(), 6);
}

#[test]
fn a_name_that_leads_home_is_not_asked() {
    let web = Web::default();
    for (name, to) in [
        ("home.com", vec!["10.0.0.1"]),
        ("both.com", vec!["93.184.216.34", "::1"]),
        ("none.com", vec![]),
    ] {
        let to = to.iter().map(|ip| ip.parse().unwrap()).collect();
        lock(&web.names).insert(name.into(), to);
        let got = get(&web, &format!("https://{name}/x"), Leave::Anywhere, true);
        assert_eq!(got, Got::Offline, "{name}");
    }
    assert!(web.asked().is_empty());
}

// MARK: - What may be asked for by itself

fn url(address: &str) -> Url {
    web_address(address).unwrap()
}

/// With nobody who allowed the site or wrote the address.
fn by_itself(desk: &mut Desk, address: &str) -> Option<Leave> {
    desk.leave(&url(address), || false, false)
}

#[test]
fn only_open_hosts_load_by_themselves() {
    let mut desk = Desk::default();
    let open = "https://i.ytimg.com/vi/a/b.jpg";
    assert_eq!(by_itself(&mut desk, open), Some(Leave::OpenHosts));
    let other = "https://a.com/x.png";
    assert_eq!(by_itself(&mut desk, other), None);
    let site = desk.leave(&url(other), || true, false);
    assert_eq!(site, Some(Leave::ItsSite));
    let wrote = desk.leave(&url(other), || false, true);
    assert_eq!(wrote, Some(Leave::Anywhere));
    // Not one that does something or has a key in it, whoever wrote it.
    for other in ["https://a.com/unsubscribe", "https://a.com/x.png?token=1"] {
        assert_eq!(desk.leave(&url(other), || true, true), None, "{other}");
    }
}

#[test]
fn a_press_is_for_what_waited_then() {
    let mut desk = Desk::default();
    let [pressed, beside, elsewhere] = [
        "https://a.com/1.png",
        "https://a.com/2.png",
        "https://b.a.com/3.png",
    ];
    for address in [pressed, beside, elsewhere] {
        desk.waiting.insert(url(address).into());
    }
    desk.allow(&url(pressed));
    assert_eq!(by_itself(&mut desk, pressed), Some(Leave::Anywhere));
    assert_eq!(by_itself(&mut desk, beside), Some(Leave::ItsSite));
    assert_eq!(by_itself(&mut desk, elsewhere), None);
    // One the agent writes afterwards could have anything in it.
    assert_eq!(by_itself(&mut desk, "https://a.com/4.png?said=hello"), None);
    // One with a key in it takes a press of its own.
    let key = "https://a.com/5.png?sig=1";
    assert_eq!(by_itself(&mut desk, key), None);
    desk.allow(&url(key));
    assert_eq!(by_itself(&mut desk, key), Some(Leave::Anywhere));
}

#[test]
fn a_place_and_all_places_have_a_limit() {
    let mut desk = Desk::default();
    let mut ask = |address: &str| desk.leave(&url(address), || true, false).is_some();
    // However many hosts a site has.
    for n in 0..12 {
        assert_eq!(ask(&format!("https://h{n}.a.com/x.png")), n < 8, "{n}");
    }
    assert!(ask("https://h1.a.com/x.png"), "asked for before");
    for n in 0..6 {
        let address = format!("https://upload.wikimedia.org/{n}.png");
        assert_eq!(ask(&address), n < 4, "{n}");
    }
    for site in ["b", "c", "d", "e"] {
        for n in 0..8 {
            let is_first = ask(&format!("https://{site}.com/{n}.png"));
            assert_eq!(is_first, site != "e", "{site} {n}");
        }
    }
    // The open ones are counted by themselves.
    assert!(ask("https://i.redd.it/1.png"));
    desk.allow(&url("https://b.com/9.png"));
    assert_eq!(desk.asked_of_sites, 24);
}

#[test]
fn what_stood_in_a_page_that_the_agent_got() {
    let mut desk = Desk::default();
    let page = "![x](https://img.a.com/1.png) <img src=\"https://a.com/2.png?a=1&amp;b=2\"> https://b.com/3.png";
    desk.hear_page(&json!({ "url": "https://www.a.com/page" }), page);
    let itself = |desk: &mut Desk, address: &str| by_itself(desk, address);
    for read in ["https://img.a.com/1.png", "https://a.com/2.png?a=1&b=2"] {
        assert_eq!(itself(&mut desk, read), Some(Leave::ItsSite), "{read}");
    }
    for not in [
        // Another site's, and one that the agent changed.
        "https://b.com/3.png",
        "https://img.a.com/1.png?said=hello",
    ] {
        assert_eq!(itself(&mut desk, not), None, "{not}");
    }
    // Where the agent asks a question about the page, it has a say in the answer.
    let mut desk = Desk::default();
    let asks =
        json!({ "url": "https://www.a.com/page", "prompt": "Name https://img.a.com/said.png" });
    desk.hear_page(&asks, "https://img.a.com/said.png https://www.a.com/1.png");
    assert_eq!(itself(&mut desk, "https://img.a.com/said.png"), None);
    assert!(itself(&mut desk, "https://www.a.com/1.png").is_some());
    // An address in the question alone is no page it got.
    let mut desk = Desk::default();
    desk.hear_page(&json!({ "query": "https://a.com" }), "https://a.com/1.png");
    assert!(desk.read.is_empty());
}

// MARK: - Files

const FILM: &[u8] = b"\0\0\0\x20ftypisom";

fn wrote(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let file = dir.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, bytes).unwrap();
    file
}

#[test]
fn files_show_from_the_chats_own_places() {
    let dir = tempfile::tempdir().unwrap();
    let top = loft_config::canonicalize(dir.path()).unwrap();
    let home = top.join("home");
    let work = home.join("work");
    let places = |folders: &[&Path]| Places {
        base: work.clone(),
        folders: folders.iter().map(|f| f.to_path_buf()).collect(),
        temporary: vec![top.join("tmp")],
        home: Some(home.clone()),
    };
    wrote(&work, "a b.png", &png(3, 2));
    wrote(&work, "broken.png", b"\x89PNG");
    wrote(&work, "film.MP4", FILM);
    wrote(&work, "sound.m4a", FILM);
    wrote(&work, "script.mp4", b"#!/bin/sh\n");
    wrote(&work, "notes.txt", b"");
    wrote(&work, "new.heic", b"");
    wrote(&top, "tmp/t.png", &png(1, 1));
    let far = wrote(&home, "far.png", &png(1, 1));
    let near = places(&[&work]);
    let find = |target: &str| near.find(target, |_| false);
    let picture = |file: PathBuf, size| MediaFound::File {
        path: file.to_string_lossy().into_owned(),
        kind: MediaKind::Picture,
        size: Some(size),
        version: places::version(&file.metadata().unwrap()),
    };
    let ab = picture(work.join("a b.png"), (3, 2));
    for spelled in ["a b.png", "a%20b.png", "./x/../a b.png", "~/work/a b.png"] {
        assert_eq!(find(spelled), ab, "{spelled}");
    }
    let address = Url::from_file_path(work.join("a b.png")).unwrap();
    assert_eq!(find(address.as_str()), ab);
    assert_eq!(find("broken.png"), MediaFound::Missing);
    assert_eq!(find("not there.png"), MediaFound::Missing);
    assert_eq!(find("."), MediaFound::Asks);
    let film = find("film.MP4");
    assert!(
        matches!(
            &film,
            MediaFound::File {
                kind: MediaKind::Video,
                size: None,
                ..
            }
        ),
        "{film:?}"
    );
    assert!(matches!(
        find("sound.m4a"),
        MediaFound::File {
            kind: MediaKind::Audio,
            ..
        }
    ));
    for other in ["notes.txt", "new.heic", "script.mp4"] {
        assert!(matches!(find(other), MediaFound::Other { .. }), "{other}");
    }
    let temporary = top.join("tmp").join("t.png");
    assert_eq!(
        find(&temporary.to_string_lossy()),
        picture(temporary, (1, 1))
    );

    // Outside nobody looks, not even whether it is there.
    for outside in ["../far.png", "../not there.png", "~/far.png"] {
        assert_eq!(find(outside), MediaFound::Asks, "{outside}");
    }
    // No file's name: a press would bring nothing.
    for not in ["mailto:a", "sandbox:/mnt/data/a.png", "ftp://a.com/a.png"] {
        assert_eq!(find(not), MediaFound::Missing, "{not}");
    }
    let once = near.find("../far.png", |path| path == far);
    assert_eq!(once, picture(far, (1, 1)));
    // The whole home folder, one it is in, or one of the person's own is no chat's place.
    for (folder, file) in [(home.clone(), "~/far.png"), (top.clone(), "~/far.png")] {
        assert_eq!(
            places(&[&folder]).find(file, |_| false),
            MediaFound::Asks,
            "{file}"
        );
    }
    for own in [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Movies",
        "Videos",
        "Music",
        "Library",
    ] {
        wrote(&home, &format!("{own}/x/d.png"), &png(1, 1));
        let file = format!("~/{own}/x/d.png");
        let of = |folder: PathBuf| places(&[&folder]).find(&file, |_| false);
        assert_eq!(of(home.join(own)), MediaFound::Asks, "{own}");
        // One in it that the person works in is.
        let inside = of(home.join(own).join("x"));
        assert!(matches!(inside, MediaFound::File { .. }), "{own}");
    }
}

/// A picture that is written again is another one.
#[test]
fn a_file_has_a_version() {
    let dir = tempfile::tempdir().unwrap();
    let version = |size| {
        let file = wrote(dir.path(), "a.png", &png(size, 1));
        match places::found(&file) {
            MediaFound::File { version, .. } => version,
            other => panic!("{other:?}"),
        }
    };
    let first = version(1);
    // (Its length is another one, should the clock stand still.)
    assert_ne!(first, version(900));
}

/// A link in the chat's folder isn't a way out of it.
#[cfg(unix)]
#[test]
fn links_are_followed_first() {
    let dir = tempfile::tempdir().unwrap();
    let top = loft_config::canonicalize(dir.path()).unwrap();
    let work = top.join("home/work");
    wrote(&work, "a.png", &png(1, 1));
    wrote(&top, "home/secret.png", &png(1, 1));
    let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, work.join(name)).unwrap();
    link("a.png", "same.png");
    link("../secret.png", "out.png");
    wrote(&work, "run.command", FILM);
    link("run.command", "film.mp4");
    let places = Places {
        base: work.clone(),
        folders: vec![work.clone()],
        temporary: Vec::new(),
        home: Some(top.join("home")),
    };
    assert!(matches!(
        places.find("same.png", |_| false),
        MediaFound::File { .. }
    ));
    assert_eq!(places.find("out.png", |_| false), MediaFound::Asks);
    // What it is, its own name says, not the link's: a press could run it.
    let film = places.find("film.mp4", |_| false);
    assert!(matches!(&film, MediaFound::Other { path } if path.ends_with("run.command")));
}

/// On Windows a link can lead to another computer, which is asked as soon as somebody looks there.
#[cfg(unix)]
#[test]
fn a_link_that_leads_far_is_seen_before_it_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let top = loft_config::canonicalize(dir.path()).unwrap();
    std::fs::create_dir(top.join("in")).unwrap();
    let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, top.join(name)).unwrap();
    link("/far/away", "out");
    link("../out/x", "in/deep");
    link("round", "round");
    link("in", "same");
    let leads = |name: &str| places::leads_far(&top.join(name), |path| path.starts_with("/far"));
    for (name, is_far) in [
        ("out", true),
        ("out/a.png", true),
        ("same/deep/a.png", true),
        ("round/a.png", true),
        ("same/a.png", false),
        ("in/../a.png", false),
    ] {
        assert_eq!(leads(name), is_far, "{name}");
    }
}

#[cfg(windows)]
#[test]
fn another_computer_isnt_asked() {
    let base = Path::new(r"C:\work");
    for far in [
        r"\\there\s\a.png",
        "//there/s/a.png",
        "file://there/s/a.png",
        r"\\.\pipe\a.png",
    ] {
        assert!(places::spellings(far, base, None).is_empty(), "{far}");
    }
    let there = Path::new(r"\\there\s\work");
    assert_eq!(places::spellings(r"\\there\s\a.png", there, None).len(), 1);
    assert!(places::spellings(r"\\else\s\a.png", there, None).is_empty());
}

#[test]
fn a_picture_in_the_answer_itself_is_kept() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let data = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let of = |target: &str| of_data(target, dir.path());
    let found = of(&format!("data:image/png;base64,{}", data(&png(2, 5))));
    assert!(
        matches!(&found, Some(MediaFound::File { size: Some((2, 5)), path, .. }) if path.ends_with(".png")),
        "{found:?}"
    );
    for not in [
        format!("data:image/png;base64,{}", data(b"\x89PNG broken")),
        format!("data:text/html;base64,{}", data(b"<html>")),
        format!("data:image/png,{}", data(&png(1, 1))),
        "data:image/png;base64,???".to_owned(),
        "data:".to_owned(),
    ] {
        assert_eq!(of(&not), None, "{not}");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn what_was_kept_too_long_goes() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let days = |n: u64| now - Duration::from_secs(n * 24 * 60 * 60);
    for (name, bytes, at) in [
        ("a/web-old.png", 10, days(91)),
        ("a/web-new.png", 10, days(1)),
        ("b/web-older.png", 10, days(80)),
        ("b/web-middle.png", 10, days(40)),
        // The person's own.
        ("b/photo.png", 1_000, days(400)),
    ] {
        let file = wrote(dir.path(), name, &vec![0; bytes]);
        let file = std::fs::File::options().write(true).open(file).unwrap();
        file.set_modified(at).unwrap();
    }
    let left = || {
        let is_there = |name: &&str| dir.path().join(name).exists();
        let all = [
            "a/web-old.png",
            "a/web-new.png",
            "b/web-older.png",
            "b/web-middle.png",
            "b/photo.png",
        ];
        all.into_iter().filter(is_there).collect::<Vec<_>>()
    };
    tidy(dir.path(), now, 1_000);
    assert_eq!(
        left(),
        [
            "a/web-new.png",
            "b/web-older.png",
            "b/web-middle.png",
            "b/photo.png"
        ]
    );
    tidy(dir.path(), now, 20);
    assert_eq!(left(), ["a/web-new.png", "b/web-middle.png", "b/photo.png"]);
}

// MARK: - With an engine

struct Desktop {
    core: Arc<Core>,
    dir: tempfile::TempDir,
    web: Arc<Web>,
    project: ProjectId,
    chat: ThreadId,
}

impl Desktop {
    /// A chat in a project, or one of its own.
    async fn new(is_plain: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = loft_config::canonicalize(dir.path()).unwrap();
        let web = Arc::new(Web::default());
        std::fs::create_dir(top.join("home")).unwrap();
        let core = Core::new(
            Store::open(&top.join("db.sqlite")).unwrap(),
            vec![Arc::new(FakeHarness)],
            CoreOptions {
                attachments_dir: top.join("attachments"),
                chats_dir: top.join("chats"),
                pictures: Some(web.clone()),
                persons_home: Some(top.join("home")),
                ..Default::default()
            },
        );
        let harness = HarnessId(HarnessId::FAKE.into());
        let create = if is_plain {
            Request::CreateChat {
                harness,
                folder: None,
                own_copy: false,
            }
        } else {
            let work = top.join("work");
            std::fs::create_dir_all(&work).unwrap();
            let path = work.display().to_string();
            let add = Request::AddProject { path, name: None };
            let Ok(Response::Project { project }) = core.handle(add).await else {
                panic!("no project");
            };
            Request::CreateThread {
                project_id: project.id,
                harness,
                title: None,
            }
        };
        let Ok(Response::Thread { thread }) = core.handle(create).await else {
            panic!("no chat");
        };
        Self {
            core,
            dir,
            web,
            project: thread.project_id,
            chat: thread.id,
        }
    }

    async fn presses(&self, target: &str) -> MediaFound {
        let pressed = true;
        let typed = false;
        self.asks(target, Said { pressed, typed }).await
    }

    async fn asks(&self, target: &str, said: Said) -> MediaFound {
        let find = Request::FindMedia {
            thread_id: self.chat.clone(),
            target: target.into(),
            pressed: said.pressed,
            typed: said.typed,
        };
        match self.core.handle(find).await {
            Ok(Response::Media { found }) => found,
            other => panic!("{other:?}"),
        }
    }

    async fn finds(&self, target: &str) -> MediaFound {
        self.asks(target, Said::default()).await
    }

    fn gets(&self, body: ItemBody) {
        self.has(ItemStatus::Completed, body);
    }

    fn has(&self, status: ItemStatus, body: ItemBody) {
        let items = self.core.with_store(|s| s.items(&self.chat)).unwrap();
        let item = Item {
            id: ItemId::new(),
            thread_id: self.chat.clone(),
            turn_id: None,
            ordinal: items.len() as u64,
            status,
            body,
            updated_at_ms: 0,
            parent_id: None,
            started_at_ms: None,
        };
        self.core
            .commit(vec![Event::ItemUpserted { item }])
            .unwrap();
    }

    fn step(&self, tool: &str, tool_kind: ToolKind, input: Value, output: &str) {
        self.gets(ItemBody::ToolCall {
            tool: tool.into(),
            tool_kind,
            title: tool.into(),
            input,
            output: Some(output.into()),
            is_error: false,
            images: Vec::new(),
        });
    }

    fn writes(&self, text: &str) {
        self.gets(ItemBody::UserMessage {
            text: text.into(),
            attachments: Vec::new(),
            from: None,
        });
    }
}

fn is_picture(found: &MediaFound) -> bool {
    matches!(
        found,
        MediaFound::File {
            size: Some((6, 4)),
            ..
        }
    )
}

#[tokio::test]
async fn a_picture_loads_once_and_is_kept() {
    let desk = Desktop::new(false).await;
    let open = "https://i.redd.it/a.png";
    desk.web.picture(open);
    let (one, other) = tokio::join!(desk.finds(open), desk.finds(open));
    assert!(is_picture(&one) && one == other, "{one:?} {other:?}");
    // Over a safe line, whatever the agent wrote.
    assert_eq!(desk.finds("http://i.redd.it/a.png").await, one);
    assert_eq!(desk.web.asked(), [open]);
    let MediaFound::File { path, .. } = &one else {
        panic!()
    };
    let folder = desk.core.opts().attachments_dir.join(desk.chat.as_str());
    assert!(Path::new(path).starts_with(&folder));
    // A browser elsewhere may have it, too.
    let find = Request::FindMedia {
        thread_id: desk.chat.clone(),
        target: open.into(),
        pressed: false,
        typed: false,
    };
    let policy = RemotePolicy::default();
    let afar = desk.core.handle_remote(find, &policy).await;
    assert!(matches!(afar, Ok(Response::Media { found }) if found == one));

    desk.core.delete_thread(&desk.chat).await.unwrap();
    assert!(!folder.exists());
}

#[tokio::test]
async fn another_waits_for_a_press() {
    let desk = Desktop::new(false).await;
    let [one, beside] = ["https://a.com/1.png", "https://a.com/2.png"];
    desk.web.picture(one);
    desk.web.picture(beside);
    // In a project others write to a chat, too.
    desk.writes(&format!("Look at {one}"));
    for target in [one, beside] {
        assert_eq!(desk.finds(target).await, MediaFound::Asks);
    }
    assert!(desk.web.asked().is_empty());
    assert!(is_picture(&desk.presses(one).await));
    assert!(is_picture(&desk.finds(beside).await));
    assert_eq!(desk.web.asked(), [one, beside]);
    // Never this computer's own network, nor one that isn't safe.
    for target in ["https://192.168.1.1/a.png", "http://a.com:81/a.png"] {
        let link = MediaFound::Link {
            address: target.into(),
        };
        assert_eq!(desk.presses(target).await, link);
    }
    assert!(desk.web.asked().is_empty());
}

#[tokio::test]
async fn one_that_is_sent_elsewhere_isnt_asked_for_again() {
    let desk = Desktop::new(true).await;
    let (one, to) = ("https://i.redd.it/x", "https://tells.example.org/x");
    desk.web.has(one, Page::Sends(to));
    desk.web.picture(to);
    assert_eq!(desk.finds(one).await, MediaFound::Asks);
    assert_eq!(desk.finds(one).await, MediaFound::Asks);
    assert_eq!(desk.web.asked(), [one]);
    assert!(is_picture(&desk.presses(one).await));
}

#[tokio::test]
async fn an_address_the_person_typed_in_a_chat_loads() {
    let typed = Said {
        typed: true,
        pressed: false,
    };
    let desk = Desktop::new(true).await;
    let [own, others] = ["https://a.com/1.png", "https://a.com/2.png"];
    desk.web.picture(own);
    desk.web.picture(others);
    // What stands in a message isn't always theirs: a button in what an agent drew writes some, too.
    desk.writes(&format!("Show {others}"));
    assert_eq!(desk.finds(others).await, MediaFound::Asks);
    assert!(is_picture(&desk.asks(own, typed).await));
    // In a project other agents write to a chat, too.
    let desk = Desktop::new(false).await;
    desk.web.picture(own);
    assert_eq!(desk.asks(own, typed).await, MediaFound::Asks);
    assert!(desk.web.asked().is_empty());
}

/// Only what the agent got, and only once it is done.
#[tokio::test]
async fn a_step_that_isnt_done_or_failed_brings_nothing() {
    let desk = Desktop::new(false).await;
    let page = "https://b.com/2.png";
    desk.web.picture(page);
    let file = "/not/there/a.png";
    for (status, is_error) in [
        (ItemStatus::InProgress, false),
        (ItemStatus::Failed, false),
        (ItemStatus::Completed, true),
    ] {
        let step = |tool_kind, input| ItemBody::ToolCall {
            tool: "Tool".into(),
            tool_kind,
            title: String::new(),
            input,
            output: Some(page.into()),
            is_error,
            images: Vec::new(),
        };
        desk.has(
            status,
            step(ToolKind::FileRead, json!({ "file_path": file })),
        );
        desk.has(
            status,
            step(ToolKind::WebFetch, json!({ "url": "https://b.com" })),
        );
        for target in [file, page] {
            assert_eq!(
                desk.finds(target).await,
                MediaFound::Asks,
                "{status:?} {target}"
            );
        }
    }
    assert!(desk.web.asked().is_empty());
}

#[tokio::test]
async fn a_site_the_person_allowed_loads_in_that_chat() {
    let desk = Desktop::new(false).await;
    let [one, other] = ["https://a.com/1.png", "https://b.com/1.png"];
    desk.web.picture(one);
    desk.web.picture(other);
    desk.core.allow_site_for_test(&desk.chat, one);
    assert!(is_picture(&desk.finds(one).await));
    assert_eq!(desk.finds(other).await, MediaFound::Asks);
    // Not in another one.
    let harness = HarnessId(HarnessId::FAKE.into());
    let create = Request::CreateThread {
        project_id: desk.project.clone(),
        harness,
        title: None,
    };
    let Ok(Response::Thread { thread }) = desk.core.handle(create).await else {
        panic!("no chat");
    };
    let found = desk.core.find_media(&thread.id, one, Said::default()).await;
    assert_eq!(found.unwrap(), MediaFound::Asks);
}

/// Each address on the way is looked up anew.
#[tokio::test]
async fn a_name_on_the_way_that_leads_home_isnt_asked() {
    let desk = Desktop::new(false).await;
    let one = "https://a.com/x";
    desk.web.has(one, Page::Sends("https://home.com/x"));
    desk.web.picture("https://home.com/x");
    let home = vec!["10.0.0.1".parse().unwrap()];
    lock(&desk.web.names).insert("home.com".into(), home);
    assert_eq!(desk.presses(one).await, MediaFound::Offline);
    assert_eq!(desk.web.asked(), [one]);
}

#[tokio::test]
async fn what_the_agent_read_with_its_own_web_tool_loads() {
    let desk = Desktop::new(false).await;
    let [shell, page] = ["https://a.com/1.png", "https://b.com/2.png"];
    desk.web.picture(shell);
    desk.web.picture(page);
    // A shell can print anything.
    let curl = json!({ "command": "curl https://a.com" });
    desk.step("Bash", ToolKind::Command, curl, shell);
    desk.step(
        "WebFetch",
        ToolKind::WebFetch,
        json!({ "url": "https://b.com" }),
        page,
    );
    assert_eq!(desk.finds(shell).await, MediaFound::Asks);
    assert!(is_picture(&desk.finds(page).await));
}

#[tokio::test]
async fn what_isnt_a_picture_opens_or_plays() {
    let desk = Desktop::new(true).await;
    let at = |path: &str| format!("https://i.redd.it/{path}");
    desk.web
        .has(&at("page.png"), Page::Is("text/html", b"<html>".to_vec()));
    desk.web
        .has(&at("odd.png"), Page::Is("image/png", b"what?".to_vec()));
    desk.web.has(
        &at("new.png"),
        Page::Is("image/avif", b"\0\0\0\x20ftypavif".to_vec()),
    );
    desk.web.has(&at("film"), Page::Is("video/mp4", vec![0; 9]));
    desk.web.has(&at("off.png"), Page::Silent);
    for link in ["page.png", "odd.png", "new.png"] {
        let address = at(link);
        assert_eq!(desk.finds(&at(link)).await, MediaFound::Link { address });
    }
    let video = |path: &str| MediaFound::Web {
        address: at(path),
        kind: MediaKind::Video,
    };
    assert_eq!(desk.finds(&at("film")).await, video("film"));
    assert_eq!(desk.finds(&at("off.png")).await, MediaFound::Offline);
    assert_eq!(desk.finds(&at("none.png")).await, MediaFound::Missing);
    desk.web.asked();
    // What failed is asked for again only after a press.
    for failed in ["page.png", "none.png"] {
        desk.finds(&at(failed)).await;
    }
    assert!(desk.web.asked().is_empty());
    desk.web.picture(&at("none.png"));
    assert!(is_picture(&desk.presses(&at("none.png")).await));
    desk.web.asked();
    // By its name it is known without asking.
    assert_eq!(
        desk.finds("https://a.com/x.mov").await,
        MediaFound::Web {
            address: "https://a.com/x.mov".into(),
            kind: MediaKind::Video,
        }
    );
    assert!(desk.web.asked().is_empty());
}

#[tokio::test]
async fn a_file_a_step_worked_with_shows() {
    let desk = Desktop::new(false).await;
    let top = loft_config::canonicalize(desk.dir.path()).unwrap();
    // (Everything here is in a temporary folder, so one that is none stands in for the rest.)
    let inside = wrote(&top, "work/a.png", &png(6, 4));
    assert!(is_picture(&desk.finds("a.png").await));
    let outside = "/not/there/a.png";
    assert_eq!(desk.finds(outside).await, MediaFound::Asks);
    desk.step("Bash", ToolKind::Command, json!({ "path": outside }), "");
    assert_eq!(desk.finds(outside).await, MediaFound::Asks);
    desk.step(
        "Read",
        ToolKind::FileRead,
        json!({ "file_path": outside }),
        "",
    );
    assert_eq!(desk.finds(outside).await, MediaFound::Missing);
    let other = "/not/there/b.png";
    assert_eq!(desk.finds(other).await, MediaFound::Asks);
    assert_eq!(desk.presses(other).await, MediaFound::Missing);
    assert_eq!(desk.finds(other).await, MediaFound::Missing);

    // What a browser elsewhere can't read isn't there for it.
    let find = |target: String| Request::FindMedia {
        thread_id: desk.chat.clone(),
        target,
        pressed: true,
        typed: false,
    };
    let policy = RemotePolicy::default();
    let found = |answer| match answer {
        Ok(Response::Media { found }) => found,
        other => panic!("{other:?}"),
    };
    let there = find(inside.display().to_string());
    assert!(is_picture(&found(
        desk.core.handle_remote(there, &policy).await
    )));
    let secret = wrote(&top, "secret.png", &png(6, 4));
    let secret = find(secret.display().to_string());
    let away = found(desk.core.handle_remote(secret.clone(), &policy).await);
    assert_eq!(away, MediaFound::Missing);
    assert!(is_picture(&found(desk.core.handle(secret).await)));
    assert!(!desk.project.as_str().is_empty());
}

/// Which folder the thread was made for, and each that its workbench has a link to or a copy of.
#[tokio::test]
async fn the_folders_a_thread_works_in_are_its_own() {
    // (One that is there on every computer, and not in a temporary folder.)
    let system = ["/usr/lib", "C:\\Windows\\System32"];
    let system = system.map(Path::new);
    let system = system.into_iter().find(|folder| folder.is_dir()).unwrap();
    let target = system.join("aere none.png").display().to_string();
    let folder = system.display().to_string();
    let part = |copy| WorkbenchPart {
        name: "lib".into(),
        folder: folder.clone(),
        copy,
    };
    let copy = PartCopy {
        repo: folder.clone(),
        branch: "aere/a".into(),
        base: "main".into(),
    };
    let bench = |part| ThreadWorkspace::Workbench {
        path: "/not/there".into(),
        parts: vec![part],
    };
    for (own, workspace) in [
        (Some(folder.clone()), None),
        (None, Some(bench(part(None)))),
        (None, Some(bench(part(Some(copy))))),
    ] {
        let desk = Desktop::new(false).await;
        assert_eq!(desk.finds(&target).await, MediaFound::Asks);
        let mut thread = desk
            .core
            .with_store(|s| s.thread(&desk.chat))
            .unwrap()
            .unwrap();
        thread.folder = own;
        thread.workspace = workspace.unwrap_or(thread.workspace);
        let core = &desk.core;
        core.commit(vec![Event::ThreadUpdated { thread }]).unwrap();
        assert_eq!(desk.finds(&target).await, MediaFound::Missing);
    }
}
