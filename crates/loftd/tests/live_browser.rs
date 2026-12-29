//! Setting up a browser for real: Google's own Chrome, downloaded, unpacked,
//! started and shown a page, on a computer with and without a browser. Each
//! downloads some 200 MB or needs a system prepared for it, so none runs by
//! default:
//!
//! `cargo test -p loftd --test live_browser -- --ignored <name>`
//!
//! `AERE_CHROME_FILES=<folder>`: take the files from there
//! (`<folder>/<version>/<platform>/chrome-<platform>.zip`), not from Google.

use aere_chrome::{Body, NEWEST, Source, Version};
use loft_core::{BrowserParts, Core, CoreOptions, Installed};
use loft_protocol::*;
use std::io::{Read, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A stable version from before today's.
const OLDER: &str = "158.0.8127.107";
const TITLE: &str = "drawn by the browser that was set up";

/// The way to Google, watched.
struct Way {
    google: Arc<dyn Source>,
    files: Option<PathBuf>,
    /// The version to be told is the newest, if not the real one.
    newest: Mutex<Option<&'static str>>,
    /// Each file that was asked for, and from which byte on.
    asked: Mutex<Vec<(String, u64)>>,
    /// The next download breaks off after so many bytes, for good.
    breaks_after: Mutex<Option<u64>>,
}

impl Way {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            google: loftd::browser_parts().source.unwrap(),
            files: std::env::var_os("AERE_CHROME_FILES").map(PathBuf::from),
            newest: Mutex::default(),
            asked: Mutex::default(),
            breaks_after: Mutex::default(),
        })
    }
}

/// [`Way`] as the engine holds it.
struct Watched(Arc<Way>);

impl Source for Watched {
    fn text(&self, address: &str) -> Result<String, String> {
        assert_eq!(address, NEWEST);
        if let Some(version) = *self.0.newest.lock().unwrap() {
            return Ok(version.into());
        }
        let Some(files) = &self.0.files else {
            return self.0.google.text(address);
        };
        let versions = std::fs::read_dir(files).unwrap().flatten();
        let newest = versions.filter_map(|v| Version::parse(v.file_name().to_str()?));
        Ok(newest.max().unwrap().to_string())
    }

    fn file(&self, address: &str, from: u64) -> Result<Body, String> {
        self.0.asked.lock().unwrap().push((address.into(), from));
        let breaks_after = *self.0.breaks_after.lock().unwrap();
        // Broken off, it stays so until the test mends it.
        if breaks_after.is_some_and(|after| from >= after) {
            return Err("the connection is gone".into());
        }
        let mut body = match &self.0.files {
            None => self.0.google.file(address, from)?,
            Some(files) => {
                let (_, rest) = address
                    .split_once("/chrome-for-testing-public/")
                    .expect(address);
                let mut file = std::fs::File::open(files.join(rest)).map_err(|e| e.to_string())?;
                let size = file.metadata().unwrap().len();
                file.seek(SeekFrom::Start(from)).unwrap();
                Body {
                    from,
                    size,
                    bytes: Box::new(file),
                }
            }
        };
        if let Some(after) = breaks_after {
            body.bytes = Box::new(body.bytes.take(after - body.from));
        }
        Ok(body)
    }
}

type Told = Arc<Mutex<Vec<String>>>;

struct Lab {
    core: Arc<Core>,
    way: Arc<Way>,
    thread: ThreadId,
    /// Where the test's own page is.
    page: String,
    /// What its pages said to their server.
    told: Told,
    home: PathBuf,
    browser: BrowserParts,
    dir: tempfile::TempDir,
}

/// The engine on a computer with these browsers.
async fn lab(installed: Installed) -> Lab {
    let way = Way::new();
    let parts = BrowserParts {
        installed,
        source: Some(Arc::new(Watched(way.clone()))),
        ..Default::default()
    };
    lab_of(way, parts).await
}

async fn lab_of(way: Arc<Way>, browser: BrowserParts) -> Lab {
    lab_in(tempfile::tempdir().unwrap(), way, browser).await
}

async fn lab_in(dir: tempfile::TempDir, way: Arc<Way>, browser: BrowserParts) -> Lab {
    let home = dir.path().join("home");
    let paths = loft_config::Paths::new(&home);
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    let core = Core::new(
        loft_store::Store::open(&paths.db_file()).unwrap(),
        vec![Arc::new(loft_harness::fake::FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            secrets_dir: dir.path().join("secrets"),
            chats_dir: dir.path().join("chats"),
            scratch_dir: dir.path().join("scratch"),
            browser: browser.clone(),
            ..Default::default()
        },
    );
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let add = Request::AddProject {
        path: project.to_string_lossy().into_owned(),
        name: None,
    };
    let Response::Project { project } = core.handle(add).await.unwrap() else {
        panic!()
    };
    let create = Request::CreateThread {
        project_id: project.id,
        harness: HarnessId(HarnessId::FAKE.into()),
        title: None,
    };
    let Response::Thread { thread } = core.handle(create).await.unwrap() else {
        panic!()
    };
    let told = Told::default();
    Lab {
        core,
        way,
        thread: thread.id,
        page: serve(told.clone()),
        told,
        home,
        browser,
        dir,
    }
}

/// A web server with one page, until the test's process ends.
fn serve(told: Told) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // Chrome opens connections it may never use.
            let told = told.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut some = [0; 4096];
                if stream.read(&mut some).is_ok_and(|n| n > 0) {
                    let asked = String::from_utf8_lossy(&some);
                    let path = asked.split(' ').nth(1).unwrap_or_default();
                    if let Some(says) = path.strip_prefix("/told/") {
                        told.lock().unwrap().push(says.to_owned());
                    }
                    // The script gives the title: the page has to run.
                    let script = if path == "/devices" {
                        "navigator.mediaDevices.getUserMedia({ audio: true }).then(
                             () => fetch('/told/listens'),
                             (error) => fetch('/told/' + error.name));
                         navigator.mediaDevices.getUserMedia({ video: true }).then(
                             () => fetch('/told/sees'),
                             (error) => fetch('/told/' + error.name));
                         navigator.mediaDevices.getDisplayMedia().then(
                             () => fetch('/told/records'),
                             (error) => fetch('/told/' + error.name));
                         for (const name of ['microphone', 'camera'])
                             navigator.permissions.query({ name }).then(
                                 (may) => fetch('/told/' + name + '-' + may.state))"
                            .to_owned()
                    } else {
                        format!("document.title = '{TITLE}'")
                    };
                    let body = format!(
                        "<!doctype html><meta charset=utf-8><title>not run</title>\
                         <body style='background:#0a0'><script>{script}</script>"
                    );
                    let length = body.len();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                         Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                    );
                }
            });
        }
    });
    address
}

impl Lab {
    async fn restarted(self) -> Lab {
        self.core.shutdown().await;
        // Its database is closed with the last of it.
        let Lab {
            core,
            way,
            browser,
            dir,
            ..
        } = self;
        drop(core);
        lab_in(dir, way, browser).await
    }

    async fn app(&self, action: BrowserAppAction) -> BrowserApp {
        match self.core.handle(Request::BrowserApp { action }).await {
            Ok(Response::BrowserApp { app }) => app,
            other => panic!("{other:?}"),
        }
    }

    async fn until(&self, enough: impl Fn(&BrowserApp) -> bool) -> BrowserApp {
        // Longer than any connection takes that isn't broken.
        for _ in 0..1200 {
            let app = self.app(BrowserAppAction::Status).await;
            if enough(&app) {
                return app;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("{:?}", self.app(BrowserAppAction::Status).await);
    }

    async fn set_up(&self) -> BrowserApp {
        self.app(BrowserAppAction::SetUp).await;
        self.until(|app| !app.setup.is_busy()).await
    }

    async fn open(&self) -> Result<PageInfo, ErrorBody> {
        self.open_at(self.page.clone()).await
    }

    async fn title(&self, page: &PageInfo) -> String {
        let Response::Pages { pages } = self.core.handle(self.pages()).await.unwrap() else {
            panic!()
        };
        let now = pages.into_iter().find(|p| p.id == page.id);
        now.expect("it closed").title
    }

    async fn open_at(&self, url: String) -> Result<PageInfo, ErrorBody> {
        let open = Request::PageOpen {
            thread_id: self.thread.clone(),
            url: Some(url),
            width: 800,
            height: 600,
            scale: 1.0,
            tab: None,
            new_tab: true,
        };
        match self.core.handle(open).await? {
            Response::Page { page } => Ok(page),
            other => panic!("{other:?}"),
        }
    }

    fn pages(&self) -> Request {
        Request::PageList {
            thread_id: self.thread.clone(),
        }
    }

    /// A page opens, runs, and is drawn.
    async fn shows_a_page(&self) {
        let page = self.open().await.unwrap();
        for tries in 0.. {
            let title = self.title(&page).await;
            if title == TITLE {
                break;
            }
            assert!(tries < 1200, "{title}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let capture = Request::PageCapture { id: page.id };
        let Response::Picture { png } = self.core.handle(capture).await.unwrap() else {
            panic!()
        };
        let picture = image::load_from_memory(&png.0).unwrap().to_rgb8();
        let middle = picture.get_pixel(picture.width() / 2, picture.height() / 2);
        assert_eq!(middle.0, [0, 0xaa, 0], "the page's own green");
    }

    fn folder(&self) -> PathBuf {
        self.home.join("private").join("chrome")
    }

    fn asked(&self) -> Vec<(String, u64)> {
        self.way.asked.lock().unwrap().clone()
    }
}

fn none() -> Installed {
    Arc::new(Vec::new)
}

/// The whole life of a copy: nothing before the press, a download that
/// breaks off and goes on, a page, a newer version, and its end.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads Chrome twice"]
async fn live_a_computer_without_a_browser() {
    let lab = lab(none()).await;
    let err = lab.open().await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NoBrowser);
    assert_eq!(lab.asked(), []);
    let app = lab.app(BrowserAppAction::Status).await;
    assert_eq!(app.refused, None, "this computer takes no copy");

    *lab.way.newest.lock().unwrap() = Some(OLDER);
    *lab.way.breaks_after.lock().unwrap() = Some(50_000_000);
    let app = lab.set_up().await;
    assert!(matches!(app.setup, BrowserSetup::Failed { .. }), "{app:?}");
    assert_eq!((app.copy, app.program), (None, None));
    assert_eq!(lab.open().await.unwrap_err().code, ErrorCode::NoBrowser);

    *lab.way.breaks_after.lock().unwrap() = None;
    let app = lab.set_up().await;
    assert_eq!(app.setup, BrowserSetup::Idle);
    let copy = app.copy.unwrap();
    assert_eq!((copy.version.as_str(), copy.used), (OLDER, true));
    let went_on = lab.asked().last().unwrap().1;
    assert!(went_on > 1_000_000, "it began again: {:?}", lab.asked());
    lab.shows_a_page().await;

    // A day later there is a newer one. The page that is open stays.
    *lab.way.newest.lock().unwrap() = None;
    std::fs::write(lab.folder().join("looked"), "0").unwrap();
    lab.shows_a_page().await;
    let newer = |app: &BrowserApp| app.copy.as_ref().is_some_and(|c| c.version != OLDER);
    let app = lab.until(newer).await;
    println!("updated to {:?}", app.copy);
    lab.shows_a_page().await;
    assert!(lab.folder().join(OLDER).exists(), "it still runs");

    // The engine starts again: the newer one is there and is used, and the
    // old one goes.
    let asked = lab.asked().len();
    let lab = lab.restarted().await;
    lab.shows_a_page().await;
    for tries in 0.. {
        if !lab.folder().join(OLDER).exists() {
            break;
        }
        assert!(tries < 600, "the old one stays");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(lab.asked().len(), asked, "once a day");
    let app = lab.app(BrowserAppAction::Status).await;
    lets_the_sandbox_in(Path::new(&app.program.unwrap()));

    // Gone with all that ran from it.
    let app = lab.app(BrowserAppAction::Remove).await;
    assert_eq!((app.copy, app.program), (None, None));
    assert!(!lab.folder().exists());
    let Response::Pages { pages } = lab.core.handle(lab.pages()).await.unwrap() else {
        panic!()
    };
    assert_eq!(pages, []);
    assert_eq!(lab.open().await.unwrap_err().code, ErrorCode::NoBrowser);
    lab.core.shutdown().await;
}

fn chosen() -> Option<Installed> {
    let only = PathBuf::from(std::env::var_os("AERE_INSTALLED")?);
    Some(Arc::new(move || vec![only.clone()]))
}

/// The browser this computer has (or `AERE_INSTALLED`) is used, and nothing
/// is offered or fetched.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed browser"]
async fn live_a_computer_with_a_browser() {
    let lab = lab(chosen().unwrap_or(BrowserParts::default().installed)).await;
    lab.shows_a_page().await;
    let app = lab.app(BrowserAppAction::Status).await;
    println!("used: {:?}", app.program);
    assert!(app.program.is_some() && app.copy.is_none());
    assert_eq!(lab.asked(), []);
    lab.core.shutdown().await;
}

/// A page gets neither the microphone, the camera nor the screen. Chrome sees
/// only a stand-in for the first two, on a computer without any too: macOS
/// would ask for the real ones in the app's name.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads Chrome"]
async fn live_a_page_hears_and_sees_nothing() {
    let chosen = chosen();
    let sets_up = chosen.is_none();
    let lab = lab(chosen.unwrap_or_else(none)).await;
    if sets_up {
        lab.set_up().await;
    }
    let mut page = lab.page.clone();
    page.push_str("devices");
    lab.open_at(page).await.unwrap();
    let began = Instant::now();
    let told = loop {
        let mut told = lab.told.lock().unwrap().clone();
        if told.len() == 5 {
            told.sort();
            break told;
        }
        assert!(began.elapsed() < Duration::from_secs(120), "{told:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    println!("the page: {told:?}");
    // Refused, not "there is none": Chrome has the stand-ins.
    let refused = "NotAllowedError";
    assert_eq!(told[..3], [refused; 3]);
    assert_eq!(told[3..], ["camera-denied", "microphone-denied"]);
    lab.core.shutdown().await;
}

/// Installed browsers that don't start (`AERE_BROKEN`, else a file that is
/// no program) give way to a copy.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads Chrome"]
async fn live_a_computer_whose_browser_does_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let broken = std::env::var_os("AERE_BROKEN").map_or_else(
        || {
            let broken = dir.path().join("chrome");
            std::fs::write(&broken, "no program").unwrap();
            broken
        },
        PathBuf::from,
    );
    assert!(broken.is_file(), "{}", broken.display());
    let lab = lab(Arc::new(move || vec![broken.clone()])).await;
    let err = lab.open().await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NoBrowser, "{err:?}");
    let app = lab.set_up().await;
    assert!(app.copy.as_ref().is_some_and(|c| c.used), "{app:?}");
    lab.shows_a_page().await;
    lab.core.shutdown().await;
}

/// A system that runs only installed browsers says so before anything is
/// downloaded, and what it says is true: a copy doesn't start there.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a system that refuses a copy, and downloads Chrome"]
async fn live_a_system_that_refuses_a_copy() {
    let lab = lab(none()).await;
    let app = lab.app(BrowserAppAction::Status).await;
    let why = app.refused.expect("this system takes a copy");
    let action = BrowserAppAction::SetUp;
    let press = lab.core.handle(Request::BrowserApp { action }).await;
    assert_eq!(press.unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(lab.asked(), []);

    let way = Way::new();
    let parts = BrowserParts {
        installed: none(),
        source: Some(Arc::new(Watched(way.clone()))),
        refused: None,
        ..Default::default()
    };
    let lab = lab_of(way, parts).await;
    let app = lab.set_up().await;
    assert_eq!(app.setup, BrowserSetup::Failed { reason: why });
    assert_eq!(app.copy, None);
    assert!(is_empty(&lab.folder()));
}

/// A system without a library Chrome needs says which.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a system without Chrome's libraries, and downloads Chrome"]
async fn live_a_system_that_lacks_a_part() {
    let lab = lab(none()).await;
    let app = lab.set_up().await;
    let BrowserSetup::Failed { reason } = &app.setup else {
        panic!("{app:?}");
    };
    println!("{reason}");
    assert!(
        reason.starts_with("This system lacks a part Chrome needs: lib"),
        "{reason}"
    );
    // The same download isn't offered again.
    assert_eq!(app.refused.as_ref(), Some(reason));
    assert!(is_empty(&lab.folder()));
}

/// Windows lets Chrome's sandboxed processes ("app containers") read it.
fn lets_the_sandbox_in(program: &Path) {
    if cfg!(windows) {
        let may = std::process::Command::new("icacls").arg(program).output();
        let may = String::from_utf8_lossy(&may.unwrap().stdout).into_owned();
        println!("{may}");
        // What Google's program calls "chromeInstallFiles" and its sibling: a
        // right of these containers, which nothing but it puts there.
        assert!(may.contains("S-1-15-3-1024-"), "{may}");
    }
}

/// But for when it was last looked up.
fn is_empty(folder: &Path) -> bool {
    let entries = std::fs::read_dir(folder).unwrap().flatten();
    entries.map(|e| e.file_name()).all(|name| name == "looked")
}
