// Added for Aere Agents.
//! Artifacts (`aere-artifacts`) in pages of the daemon's browser: finished
//! things that agents made, which nobody has read.
//!
//! - **A place of its own.** All are in a browser that nothing else is in,
//!   where a sandboxed frame gets the walls too, and WebRTC none of the
//!   network ([`super::chrome::For`]). Each page has a context of its own,
//!   with a proxy that leads nowhere for all but a few libraries, and what
//!   it keeps is thrown away with it. Each version is an origin of its own
//!   (`https://<artifact>-v<version>.invalid/`), a name that exists nowhere.
//! - **It gets what [`ArtifactHost::answer`] says**, request by request:
//!   the version's own files, those libraries, and nothing else. It stays at
//!   the one address it was opened on.
//! - **Aere's eyes are in another world** ([`aere_artifacts::eyes_script`]):
//!   they find what the person comments on, and say which link they clicked.
//!   The address is the artifact's choice, so it goes to whoever clicked as
//!   something to show, and nothing opens by itself.

use super::views::clip;
use super::{
    Browser, Event, For, Page, Pages, STILL_QUALITY, State, bad, fingerprint, fit, internal, lock,
    metrics,
};
use crate::BusMsg;
use aere_artifacts::{Answer, EYES_TELL, EYES_WORLD, LIBRARIES, Response, Shown, eyes_script};
use base64::Engine as _;
use loft_protocol::{
    ErrorBody, ErrorCode, PageAction, PageId, PageInfo, PageNav, PageRect, ThreadId,
};
use serde_json::{Value, json};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast, mpsc, watch};

/// The most of them open at once. Past it, the one nobody has watched for
/// longest gives way.
const MOST: usize = 12;
/// Requests of one page that are answered at a time.
const ANSWERS: usize = 4;
/// How many lines go into a document at once: that many take its page 2 s, in
/// which it does nothing else.
const PASTED_LINES: usize = 1_500;
/// How long the person waits for what is under the pointer. A page whose
/// script spins never says.
const EYES_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 5_000 } else { 700 });
/// A page that leaves its address all the same is brought back this often.
const RETURNS: u32 = 3;
/// How often a design that is played goes from frame to frame in a minute. One
/// that goes on by itself is closed.
const GOES: u32 = 120;
/// How long one that is open already may take to be as the person wants it.
/// One that takes longer is stuck, and opened anew.
const ADAPTS_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 20 } else { 5 });
/// What a page may say went wrong, and how long each may be.
const PROBLEMS: u32 = 40;
const PROBLEM_CHARACTERS: usize = 300;
/// How much of a mistake's own words is looked at.
const MISTAKE_BYTES: usize = 4_096;
/// A page whose scripts say more than this in a minute is closed.
const SAID_A_MINUTE: usize = 64 * 1_024 * 1_024;
/// How many of a page's requests wait for an answer, and how long the address
/// of one may be.
const MOST_WAITING: usize = 1_000;
const ADDRESS_BYTES: usize = 16 * 1_024;
/// The size a picture is drawn at. For the small one the page has half the
/// room, so that its text can still be read on a card.
const DRAWN_AT: (u32, u32) = (1_200, 750);
const SMALL_AT: (u32, u32) = (600, 375);
/// It is 480 × 300.
const SMALL_WIDTH: f64 = 480.;
/// The most pixels a side, and all in all, of a picture of the whole page.
const LONGEST_SIDE: f64 = 16_000.;
const MOST_PIXELS: f64 = 100_000_000.;
/// How much of a page that is endless goes into one.
const LONGEST_PAGE: f64 = 40_000.;
/// A PDF's page is at most this long, in points of a page (200 inches).
const LONGEST_PAPER: f64 = 19_200.;
/// What a page's scripts get after it has loaded.
const SETTLES: Duration = Duration::from_millis(300);
/// How long drawing the whole of one may take the browser, and drawing a small
/// picture, for which others wait.
const DRAWS_WITHIN: Duration = Duration::from_secs(60);
const DRAWS_SMALL_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 20 } else { 5 });
/// So long no other small picture starts a browser that doesn't start.
const NO_BROWSER: Duration = Duration::from_secs(30);
/// How large a PDF may be.
const LARGEST_PDF: usize = 256 * 1_024 * 1_024;

/// A design's frame that has no height is as tall as what is on it, and at
/// most this. So is a page that an agent looks at.
const TALLEST: u32 = 8_000;
/// The most pixels of it.
const LAID_OUT: u32 = 48_000_000;
/// Before that is known.
const SHEET_HIGH: u32 = 900;
/// A design's whole canvas, and a page, when an agent looks at them.
pub(crate) const BOARD: (u32, u32) = (1_600, 1_000);
pub(crate) const PAGE_WIDE: u32 = 1_280;
/// How wide a picture an agent gets of one.
const SEEN_WIDE: f64 = 1_200.;
/// How long looking one over may take.
const SEEN_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 20 });
const ENDLESS: &str = "It took too long: something on the page doesn’t end.";
/// What a design's canvas calls, or a document's page, in its own page (`send` in canvas.js and doc.js).
const CANVAS_TELL: &str = "aereCanvasHost";

/// Said of one that is closed because it doesn't answer.
const STUCK: &str = "The artifact stopped answering.";
/// Timeout for each pipelined page-setup wave (matches `Browser::ask`).
const SETUP_PATIENCE: Duration = Duration::from_secs(8);
/// Grace period for `Page.startScreencast` to deliver the first painted frame
/// once an artifact finishes loading before taking an immediate first screenshot.
const FIRST_FRAME_GRACE: Duration = Duration::from_millis(15);

type Answering = Pin<Box<dyn Future<Output = Answer> + Send>>;

/// Who has the artifact.
pub trait ArtifactHost: Send + Sync {
    /// What a request of its page gets.
    fn answer(&self, method: String, address: String) -> Answering;
    /// Like [`ArtifactHost::answer`], forwarding an HTTP `Range` header when present.
    fn answer_with_range(
        &self,
        method: String,
        address: String,
        _range: Option<String>,
    ) -> Answering {
        self.answer(method, address)
    }
    /// Something went wrong in its page: the page's words, one line.
    fn went_wrong(&self, problem: String);
    /// Its canvas said something (a design's that is open, or a document's page).
    fn said(&self, _page: &PageId, _what: Value) {}
    /// A design is played, and goes to this frame of it.
    fn plays(&self, _page: &PageId, _file: String) {}
    /// Nobody looks at it any more. It may still be there for a while.
    fn is_left(&self) {}
    /// Its page is gone.
    fn is_closed(&self) {}
}

pub struct ArtifactRequest {
    /// The chat that made it.
    pub thread: ThreadId,
    pub shown: Shown,
    /// A design's canvas, or a document, as it is stored now: there is one page
    /// of it, which stays where it is while new versions come.
    pub is_live: bool,
    pub host: Arc<dyn ArtifactHost>,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// (One that is only drawn is light.)
    pub is_dark: bool,
}

/// What [`Pages::draw_artifact`] makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawing {
    /// A PNG of its top, 480 × 300.
    Small,
    /// A PNG of all of it.
    Png,
    /// All of it on one page.
    Pdf,
    /// A page as wide as this, and as high, or as high as what is on it.
    Sheet {
        width: u32,
        height: Option<u32>,
        to: SheetAs,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetAs {
    /// A PNG for an agent, with what is plainly wrong.
    Seen,
    /// A PNG with two pixels a point.
    Png,
    /// The same without the words on it, which come with it
    /// ([`aere_artifacts::Words::all`]; empty: they couldn't be read).
    Wordless,
    /// On one page.
    Pdf,
}

/// The artifact's side of a [`Page`].
pub(super) struct ArtifactPage {
    shown: Shown,
    is_live: bool,
    host: Arc<dyn ArtifactHost>,
    context: String,
    /// The person looks at it: it isn't only being drawn.
    is_open: bool,
    answering: Arc<Semaphore>,
    /// Its requests that aren't answered yet.
    waiting: AtomicUsize,
    /// Held while the page is asked something.
    asked: Arc<tokio::sync::Mutex<()>>,
    has_loaded: watch::Sender<bool>,
    inner: Mutex<Inner>,
}

struct Inner {
    /// It is all there, for others to use.
    is_set_up: bool,
    is_dark: bool,
    /// Its document is in the page.
    is_there: bool,
    returns: u32,
    problems: u32,
    /// How often it went elsewhere in a design since when, a minute at most.
    went: (tokio::time::Instant, u32),
    /// How much its scripts said since when, a minute at most.
    said: (tokio::time::Instant, usize),
}

/// What every document of an artifact's page runs first.
pub(super) fn guard() -> &'static str {
    static GUARD: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{}\n{}",
            loft_view::GUARD_JS,
            aere_artifacts::guard_script()
        )
    });
    &GUARD
}

/// What goes past the proxy that leads nowhere.
fn bypass() -> String {
    let libraries = LIBRARIES.iter().map(|site| format!("https://{site}:443"));
    std::iter::once("<-loopback>".to_owned())
        .chain(libraries)
        .collect::<Vec<_>>()
        .join(";")
}

/// A box as [`eyes_script`] gives it.
fn rect(found: &Value) -> Option<PageRect> {
    let side = |at: usize| found.get(at)?.as_f64().filter(|n| n.is_finite());
    Some(PageRect {
        x: side(0)?,
        y: side(1)?,
        width: side(2)?.max(0.),
        height: side(3)?.max(0.),
    })
}

/// The words of a script's mistake, on one line, without where it was.
fn mistake(details: &Value) -> String {
    let said = details["exception"]["description"].as_str();
    let said = said.or_else(|| details["exception"]["value"].as_str());
    let said = said.or_else(|| details["text"].as_str());
    let said = said.unwrap_or("a script error");
    let words: Vec<&str> = said[..said.floor_char_boundary(MISTAKE_BYTES)]
        .lines()
        .take_while(|line| !line.starts_with("    at "))
        .flat_map(str::split_whitespace)
        .collect();
    let words = words.join(" ");
    // (Aere's own view of a diagram says it so.)
    if let Some(mermaid) = words.strip_prefix("Error: Mermaid: ") {
        return format!("Mermaid: {mermaid}");
    }
    match details["lineNumber"].as_u64() {
        Some(line) => format!("{words} (line {})", line.saturating_add(1)),
        None => words,
    }
}

fn drawn_at(what: Drawing) -> (u32, u32) {
    match what {
        Drawing::Small => SMALL_AT,
        Drawing::Png | Drawing::Pdf => DRAWN_AT,
        Drawing::Sheet { width, height, .. } => {
            let high = height.unwrap_or(SHEET_HIGH);
            (width, high.clamp(1, tallest(width)))
        }
    }
}

/// How tall a page that is `width` wide may be laid out: the browser holds
/// all of it at once.
fn tallest(width: u32) -> u32 {
    (LAID_OUT / width.max(1)).clamp(1, TALLEST)
}

/// The picture of a page `width` × `height`: how much of it, and how much
/// larger.
fn whole(width: f64, height: f64) -> (f64, f64, f64) {
    let side = |n: f64| if n.is_finite() { n.ceil() } else { 1. }.clamp(1., LONGEST_PAGE);
    let (width, height) = (side(width), side(height));
    let scale = 2f64
        .min(LONGEST_SIDE / width.max(height))
        .min((MOST_PIXELS / (width * height)).sqrt());
    (width, height, scale)
}

/// A browser context that goes when nobody took it.
struct Context(Option<(Arc<Browser>, String)>);

impl Drop for Context {
    fn drop(&mut self) {
        if let Some((browser, id)) = self.0.take() {
            browser.throw_away(id);
        }
    }
}

/// A page that closes when nobody kept it.
struct Closing(Option<(Arc<Browser>, PageId)>);

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some((browser, id)) = self.0.take() {
            browser.forget(&id, "The artifact isn't shown any more.");
        }
    }
}

impl Pages {
    /// The page that shows a version, opening it (and the browser) if need
    /// be. One that is open already takes the new size and look.
    pub async fn open_artifact(
        &self,
        req: ArtifactRequest,
        executable: Option<&str>,
        profile: &Path,
        bus: broadcast::Sender<BusMsg>,
    ) -> Result<PageInfo, ErrorBody> {
        let (width, height, scale) = fit(req.width, req.height, req.scale);
        let open = || {
            (self.running().into_iter()).find_map(|browser| {
                let page = browser.artifact_page(&req.shown, req.is_live)?;
                Some((browser, page))
            })
        };
        let _one_at_a_time = loop {
            if let Some((browser, page)) = open() {
                lock(&page.state).used = std::time::Instant::now();
                // Nobody else's page waits for this one.
                if browser
                    .adapts(&page, (width, height, scale), req.is_dark)
                    .await
                {
                    return Ok(lock(&page.state).info.clone());
                }
                browser.forget(&page.id, STUCK);
            }
            let one_at_a_time = self.opening.lock().await;
            if open().is_none() {
                break one_at_a_time;
            }
        };
        let browser = self.browser_for(For::Artifacts, executable, profile, bus);
        let browser = browser.await?;
        self.room_for_artifact()?;
        let page = browser.new_artifact_page(req, (width, height, scale), true);
        let page = page.await.map_err(internal)?;
        Ok(lock(&page.state).info.clone())
    }

    fn room_for_artifact(&self) -> Result<(), ErrorBody> {
        let mut open = Vec::new();
        for browser in self.running() {
            let pages = lock(&browser.pages);
            let its = pages.values().filter(|page| page.artifact.is_some());
            open.extend(its.map(|page| (browser.clone(), page.clone())));
        }
        if open.len() < MOST {
            return Ok(());
        }
        let idle = open.iter().filter(|(_, page)| {
            lock(&page.state).viewers == 0 && page.artifact.as_ref().is_some_and(|a| a.is_open)
        });
        let Some((browser, page)) = idle.min_by_key(|(_, page)| lock(&page.state).used) else {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "Too many artifacts are open at once.",
            ));
        };
        browser.forget(&page.id, "Another artifact needed the room.");
        Ok(())
    }

    /// Whether `id` is a page that shows what an agent made and reaches
    /// nothing: a view or an artifact.
    pub fn is_closed_off(&self, id: &PageId) -> bool {
        self.page(id).is_ok_and(|(_, page)| page.is_closed_off())
    }

    /// The version that page `id` shows.
    pub fn artifact_shown(&self, id: &PageId) -> Result<Shown, ErrorBody> {
        let (_, page) = self.page(id)?;
        let artifact = page.artifact.as_ref();
        let shown = artifact.map(|artifact| artifact.shown.clone());
        shown.ok_or_else(|| bad("That page shows no artifact."))
    }

    /// That page follows the artifact's latest version.
    pub(crate) fn is_live_artifact(&self, id: &PageId) -> bool {
        (self.page(id).ok())
            .and_then(|(_, page)| page.artifact.as_ref().map(|artifact| artifact.is_live))
            .unwrap_or_default()
    }

    /// Calls something of the canvas's own in a design's open page, one after
    /// the other as they come here. `None`: it doesn't answer.
    pub(crate) async fn ask_canvas(
        &self,
        id: &PageId,
        call: String,
        within: Duration,
    ) -> Option<Value> {
        let (browser, page) = self.page(id).ok()?;
        page.artifact.as_ref().filter(|it| it.is_typed_in())?;
        let asked = tokio::spawn(async move { browser.pages_canvas(&page, call).await });
        match tokio::time::timeout(within, asked).await {
            Ok(Ok(Ok(said))) => Some(said),
            Ok(Ok(Err(err))) => {
                tracing::debug!(%err, "a design's canvas doesn't answer");
                None
            }
            Ok(Err(_)) | Err(_) => None,
        }
    }

    /// Lines that are pasted into a document that is typed in: the page makes
    /// a paragraph, an item or a cell of each. `None`: they are typed as they
    /// are. Too many: an error for the person.
    pub(super) fn paste_into(page: &Page, text: &str) -> Option<Result<Value, &'static str>> {
        let artifact = page.artifact.as_ref()?;
        if !artifact.is_typed_in() || artifact.is_canvas() || !text.contains(['\n', '\r']) {
            return None;
        }
        if text.lines().count() > PASTED_LINES || text.len() > super::MAX_TEXT {
            return Some(Err(
                "That is too much to paste at once. Paste it in parts of 1,500 lines.",
            ));
        }
        // (JSON is JavaScript.)
        let text = Value::from(text);
        let call = format!(
            "{{ const at = document.activeElement; if (at?.isContentEditable) {{ \
             const clipboardData = new DataTransfer(); clipboardData.setData('text/plain', {text}); \
             at.dispatchEvent(new ClipboardEvent('paste', {{ clipboardData, bubbles: true, cancelable: true }})); \
             }} else document.execCommand('insertText', false, {text}); }} 0"
        );
        Some(Ok(json!({ "expression": call })))
    }

    /// Tells the window that used an artifact's page last.
    pub(crate) fn tell_viewer(&self, id: &PageId, action: PageAction) {
        let Ok((browser, page)) = self.page(id) else {
            return;
        };
        let to = lock(&page.state).actor;
        let id = id.clone();
        let _ = browser.bus.send(BusMsg::PageAction { id, action, to });
    }

    /// The artifact is deleted: none of its versions shows any more.
    pub fn close_artifact(&self, artifact: uuid::Uuid) {
        for browser in self.running() {
            let its = |page: &&Arc<Page>| {
                let shown = page.artifact.as_ref().map(|a| a.shown.artifact());
                shown == Some(artifact)
            };
            let open: Vec<PageId> = lock(&browser.pages)
                .values()
                .filter(its)
                .map(|page| page.id.clone())
                .collect();
            for id in open {
                browser.forget(&id, "The artifact was deleted.");
            }
        }
    }

    /// Whether something at a point of an artifact's page takes a press
    /// itself. A page that doesn't say so may have one that does.
    pub async fn artifact_takes_press(
        &self,
        id: &PageId,
        (x, y): (f64, f64),
    ) -> Result<bool, ErrorBody> {
        let (browser, page) = self.page(id)?;
        let call = format!("aereEyes.presses({x}, {y})");
        let said = browser.ask_eyes(&page, call).await;
        Ok(said != Some(Value::Bool(false)))
    }

    /// What is at a point of an artifact's page, or between it and `to`, as
    /// [`eyes_script`] says it, with the boxes to outline. `Err(())`: the
    /// page doesn't answer.
    pub async fn artifact_at(
        &self,
        id: &PageId,
        (x, y): (f64, f64),
        to: Option<(f64, f64)>,
    ) -> Result<Result<Option<(Value, Vec<PageRect>)>, ()>, ErrorBody> {
        let (browser, page) = self.page(id)?;
        let call = match to {
            Some((to_x, to_y)) => format!("aereEyes.between({x}, {y}, {to_x}, {to_y})"),
            None => format!("aereEyes.at({x}, {y})"),
        };
        let Some(found) = browser.ask_eyes(&page, call).await else {
            return Ok(Err(()));
        };
        if !found.is_object() {
            return Ok(Ok(None));
        }
        let boxes = match found["lines"].as_array() {
            Some(lines) => lines.iter().take(60).filter_map(rect).collect(),
            None => rect(&found["view"])
                .filter(|found| found.width > 0. && found.height > 0.)
                .into_iter()
                .collect(),
        };
        Ok(Ok(Some((found, boxes))))
    }

    /// Where `pins` ([`aere_artifacts::Anchor::for_page`]) are now. All
    /// `None` if the page doesn't answer.
    pub async fn artifact_pins(
        &self,
        id: &PageId,
        pins: Vec<Value>,
    ) -> Result<Vec<Option<PageRect>>, ErrorBody> {
        let (browser, page) = self.page(id)?;
        let count = pins.len();
        let call = format!("aereEyes.places({})", Value::from(pins));
        let found = browser.ask_eyes(&page, call).await.unwrap_or_default();
        Ok((0..count).map(|at| found.get(at).and_then(rect)).collect())
    }

    /// Draw a version unseen. `within`: how long its page may take to load;
    /// a small picture isn't made of one that takes longer. An
    /// [`ErrorCode::Internal`] is the page's own fault.
    pub async fn draw_artifact(
        &self,
        mut req: ArtifactRequest,
        what: Drawing,
        within: Duration,
        executable: Option<&str>,
        profile: &Path,
        bus: broadcast::Sender<BusMsg>,
    ) -> Result<(Vec<u8>, Vec<String>), ErrorBody> {
        (req.width, req.height) = drawn_at(what);
        req.is_dark = false;
        let size = (req.width, req.height, 1.);
        let one_at_a_time = self.opening.lock().await;
        if what == Drawing::Small
            && let Some((when, why)) = &*lock(&self.none_drew)
            && when.elapsed() < NO_BROWSER
        {
            return Err(why.clone());
        }
        let browser = self.browser_for(For::Artifacts, executable, profile, bus);
        let browser = browser.await.map_err(|err| {
            if err.code != ErrorCode::Internal {
                return err;
            }
            // That is not the page's fault.
            let why = ErrorBody::new(ErrorCode::Conflict, err.message);
            *lock(&self.none_drew) = Some((tokio::time::Instant::now(), why.clone()));
            why
        })?;
        *lock(&self.none_drew) = None;
        self.room_for_artifact()?;
        let not_drawn = |why: String| ErrorBody::new(ErrorCode::Conflict, why);
        let page = browser.new_artifact_page(req, size, false).await;
        let page = page.map_err(not_drawn)?;
        drop(one_at_a_time);
        let _closes = Closing(Some((browser.clone(), page.id.clone())));
        let drawn = async {
            // Chrome runs no timers and draws nothing in a page that nobody
            // looks at.
            browser.watching(&page, true).await;
            if !browser.is_ready(&page, within).await && what == Drawing::Small {
                return Err("the page took too long".to_owned());
            }
            tokio::time::sleep(SETTLES).await;
            browser.draw(&page, what).await
        };
        let drawn = async {
            let is_looked_over = matches!(
                what,
                Drawing::Sheet {
                    to: SheetAs::Seen,
                    ..
                }
            );
            if !is_looked_over {
                return drawn.await;
            }
            let drawn = tokio::time::timeout(SEEN_WITHIN, drawn).await;
            drawn.unwrap_or_else(|_| Err(ENDLESS.to_owned()))
        };
        drawn.await.map_err(|why| {
            if browser.dead.load(Ordering::Relaxed) {
                not_drawn(why)
            } else {
                internal(why)
            }
        })
    }
}

impl Browser {
    /// The person's page of the version, if there is one. (Whoever opens one
    /// holds [`Pages::opening`] until it is set up.)
    fn artifact_page(&self, shown: &Shown, is_live: bool) -> Option<Arc<Page>> {
        // (One that is played may have gone to another by now, and what moves in
        // it is over: whoever plays it has a page of their own.)
        if shown.is_played() {
            return None;
        }
        let shows = |page: &&Arc<Page>| {
            page.artifact.as_ref().is_some_and(|artifact| {
                artifact.is_open
                    && artifact.is_live == is_live
                    && (artifact.shown == *shown
                        || is_live && artifact.shown.artifact() == shown.artifact())
                    && lock(&artifact.inner).is_set_up
            })
        };
        lock(&self.pages).values().find(shows).cloned()
    }

    /// Give an open page this size and look. `false`: it is stuck, or gone.
    async fn adapts(
        self: &Arc<Self>,
        page: &Arc<Page>,
        (width, height, scale): (u32, u32, f32),
        is_dark: bool,
    ) -> bool {
        let (browser, page) = (self.clone(), page.clone());
        // On a task of its own: a command must not stop half-way out.
        let adapts = tokio::spawn(async move {
            browser.light(&page, is_dark).await;
            let sized = browser.resize(&page, width, height, scale).await;
            // With nothing to change, it was asked nothing yet. (One that is
            // just being loaded anew may say no at first.)
            let since = tokio::time::Instant::now();
            loop {
                let nothing = json!({ "expression": "0" });
                let answer = browser.ask(&page, "Runtime.evaluate", nothing).await;
                if answer.is_ok() {
                    return sized.is_ok();
                }
                if since.elapsed() > Duration::from_secs(2) {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        matches!(
            tokio::time::timeout(ADAPTS_WITHIN, adapts).await,
            Ok(Ok(true))
        )
    }

    /// Throw away a browser context, with its pages and all they kept.
    fn throw_away(self: &Arc<Self>, context: String) {
        if self.dead.load(Ordering::Relaxed) {
            return;
        }
        let browser = self.clone();
        // (The daemon may be on its way out.)
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            let id = json!({ "browserContextId": context });
            let gone = browser.cdp.send("Target.disposeBrowserContext", id, None);
            if let Err(err) = gone.await {
                tracing::debug!(%err, "an artifact's page stays behind");
            }
        });
    }

    /// What the canvas in `page` answers to `call`.
    async fn pages_canvas(&self, page: &Page, call: String) -> Result<Value, String> {
        let ask = json!({ "expression": call, "returnByValue": true });
        let said = self.ask(page, "Runtime.evaluate", ask).await?;
        match said.get("exceptionDetails") {
            Some(wrong) => Err(mistake(wrong)),
            None => Ok(said["result"]["value"].clone()),
        }
    }

    /// `page` closes.
    pub(super) fn leave_artifact(self: &Arc<Self>, page: &Page) {
        if let Some(artifact) = &page.artifact {
            self.throw_away(artifact.context.clone());
        }
        page.artifact_is_closed();
    }

    async fn new_artifact_page(
        self: &Arc<Self>,
        req: ArtifactRequest,
        (width, height, scale): (u32, u32, f32),
        is_open: bool,
    ) -> Result<Arc<Page>, String> {
        let id = |reply: &Value, name: &str| {
            let id = reply[name].as_str().map(str::to_owned);
            id.ok_or_else(|| format!("the browser gave no {name}"))
        };
        let context = json!({
            // What the browser sends by itself has no way out either.
            "proxyServer": loft_view::NO_PROXY,
            "proxyBypassList": bypass(),
        });
        let context = self
            .cdp
            .send("Target.createBrowserContext", context, None)
            .await?;
        let context = id(&context, "browserContextId")?;
        let mut unused = Context(Some((self.clone(), context.clone())));
        // Cancellation-safe pipelined batch: all denials and the blank target
        // are written atomically and awaited to completion before attaching or
        // cleaning up on failure (`unused` disposes the whole context on Err).
        let replies = self
            .cdp
            .send_batch_ok(
                vec![
                    (
                        "Browser.setPermission",
                        json!({
                            "browserContextId": context,
                            "setting": "denied",
                            "permission": { "name": "microphone" },
                        }),
                        None,
                    ),
                    (
                        "Browser.setPermission",
                        json!({
                            "browserContextId": context,
                            "setting": "denied",
                            "permission": { "name": "camera" },
                        }),
                        None,
                    ),
                    (
                        "Browser.setDownloadBehavior",
                        json!({ "behavior": "deny", "browserContextId": context }),
                        None,
                    ),
                    (
                        "Target.createTarget",
                        json!({ "url": "about:blank", "browserContextId": context }),
                        None,
                    ),
                ],
                super::cdp::COMMAND_TIMEOUT,
            )
            .await?;
        let target = replies
            .get(3)
            .ok_or_else(|| "the browser gave no targetId".to_owned())?;
        let target = id(target, "targetId")?;
        let attach = json!({ "targetId": target, "flatten": true });
        let session = self.cdp.send("Target.attachToTarget", attach, None).await?;
        let session = id(&session, "sessionId")?;

        let (input, inputs) = mpsc::unbounded_channel();
        let info = PageInfo {
            id: PageId::new(),
            thread_id: req.thread,
            url: String::new(),
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            width,
            height,
            scale,
            view: false,
            overflow: false,
            cursor: String::new(),
            zoom: 1.0,
            device: None,
            annotating: false,
            editing: false,
            fields: Vec::new(),
            agent: Default::default(),
        };
        let page = Arc::new(Page {
            id: info.id.clone(),
            target,
            session: session.clone(),
            input,
            inputs: Default::default(),
            shaping: tokio::sync::Mutex::new(()),
            state: Mutex::new(State::of(info.clone())),
            preview: false,
            view: None,
            artifact: Some(ArtifactPage {
                shown: req.shown,
                is_live: req.is_live,
                host: req.host,
                context,
                is_open,
                answering: Arc::new(Semaphore::new(ANSWERS)),
                waiting: AtomicUsize::new(0),
                asked: Arc::default(),
                has_loaded: watch::Sender::new(false),
                inner: Mutex::new(Inner {
                    is_set_up: false,
                    is_dark: req.is_dark,
                    is_there: false,
                    returns: 0,
                    problems: 0,
                    went: (tokio::time::Instant::now(), 0),
                    said: (tokio::time::Instant::now(), 0),
                }),
            }),
        });
        lock(&self.sessions).insert(session, page.id.clone());
        lock(&self.pages).insert(page.id.clone(), page.clone());
        // It goes with the page from here on.
        unused.0 = None;
        let mut opening = Closing(Some((self.clone(), page.id.clone())));
        if is_open {
            tokio::spawn(self.clone().replay_input(page.clone(), inputs));
            tokio::spawn(self.clone().close_when_left(page.clone()));
        }

        // Wave 1: enable domains, request interception, auto-attach, and
        // emulation in one cancellation-safe pipelined batch; every command is
        // awaited to completion before Wave 2 or cleanup.
        let is_typed_in = page.artifact.as_ref().is_some_and(|it| it.is_typed_in());
        let s = Some(page.session.as_str());
        self.cdp
            .send_batch_ok(
                vec![
                    ("Page.enable", json!({}), s),
                    ("Runtime.enable", json!({}), s),
                    (
                        "Fetch.enable",
                        json!({ "patterns": [{ "urlPattern": "*" }] }),
                        s,
                    ),
                    (
                        "Target.setAutoAttach",
                        json!({
                            "autoAttach": true,
                            "waitForDebuggerOnStart": true,
                            "flatten": true,
                        }),
                        s,
                    ),
                    (
                        "Network.setBypassServiceWorker",
                        json!({ "bypass": true }),
                        s,
                    ),
                    ("Emulation.setDeviceMetricsOverride", metrics(&info), s),
                    (
                        "Emulation.setFocusEmulationEnabled",
                        json!({ "enabled": true }),
                        s,
                    ),
                    (
                        "Emulation.setScrollbarsHidden",
                        json!({ "hidden": !is_open }),
                        s,
                    ),
                    ("Emulation.setEmulatedMedia", look(req.is_dark), s),
                ],
                SETUP_PATIENCE,
            )
            .await?;

        // Wave 2: install guard/eyes scripts and bindings once `Page.enable`
        // and `Runtime.enable` are confirmed, before `Page.navigate` begins.
        let mut scripts = vec![
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": page.guard(), "runImmediately": true }),
                s,
            ),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": eyes_script(), "worldName": EYES_WORLD }),
                s,
            ),
            (
                "Runtime.addBinding",
                json!({ "name": EYES_TELL, "executionContextName": EYES_WORLD }),
                s,
            ),
        ];
        if is_typed_in {
            // (Of an agent's scripts none runs in that page.)
            scripts.push(("Runtime.addBinding", json!({ "name": CANVAS_TELL }), s));
        }
        self.cdp.send_batch_ok(scripts, SETUP_PATIENCE).await?;
        self.go_to_artifact(&page).await?;
        if let Some(artifact) = &page.artifact {
            lock(&artifact.inner).is_set_up = true;
        }
        opening.0 = None;
        Ok(page)
    }

    /// Load it, from its start.
    async fn go_to_artifact(&self, page: &Page) -> Result<(), String> {
        let Some(artifact) = &page.artifact else {
            return Ok(());
        };
        artifact.has_loaded.send_replace(false);
        lock(&artifact.inner).is_there = false;
        let to = json!({ "url": artifact.shown.address() });
        self.ask(page, "Page.navigate", to).await.map(|_| ())
    }

    /// An artifact is loaded anew, and goes nowhere.
    pub(super) async fn navigate_artifact(
        self: &Arc<Self>,
        page: &Arc<Page>,
        nav: &PageNav,
    ) -> Result<(), ErrorBody> {
        match nav {
            PageNav::Reload | PageNav::HardReload => {
                if let Some(artifact) = &page.artifact {
                    lock(&artifact.inner).returns = 0;
                    if artifact.is_typed_in() {
                        // What was changed on it is told first.
                        let call = "aereCanvas.flush(); 0".to_owned();
                        let told = self.pages_canvas(page, call);
                        let _ = tokio::time::timeout(ADAPTS_WITHIN, told).await;
                    }
                }
                let (browser, going) = (self.clone(), page.clone());
                let going = tokio::spawn(async move { browser.go_to_artifact(&going).await });
                match tokio::time::timeout(ADAPTS_WITHIN, going).await {
                    Ok(gone) => gone
                        .map_err(|err| internal(err.to_string()))?
                        .map_err(internal),
                    Err(_) => {
                        self.forget(&page.id, STUCK);
                        Err(ErrorBody::new(ErrorCode::Conflict, STUCK))
                    }
                }
            }
            PageNav::Stop => Ok(()),
            _ => Err(bad("An artifact goes nowhere else.")),
        }
    }

    /// Show it as in a light or a dark app.
    async fn light(&self, page: &Page, is_dark: bool) {
        let Some(artifact) = &page.artifact else {
            return;
        };
        if std::mem::replace(&mut lock(&artifact.inner).is_dark, is_dark) == is_dark {
            return;
        }
        let new = look(is_dark);
        if let Err(err) = self.ask(page, "Emulation.setEmulatedMedia", new).await {
            tracing::debug!(%err, "an artifact keeps its look");
        }
    }

    /// Something an artifact's page did. `true` if that is all there is to
    /// it.
    pub(super) fn on_artifact_event(self: &Arc<Self>, page: &Arc<Page>, event: &Event) -> bool {
        let Some(artifact) = &page.artifact else {
            return false;
        };
        let params = &event.params;
        let session = event.session.as_deref().unwrap_or(&page.session);
        let is_frame = session != page.session;
        // (What a canvas says is Aere's own.)
        if event.method.starts_with("Runtime.") && !artifact.is_typed_in() {
            let said = {
                let mut inner = lock(&artifact.inner);
                if inner.said.0.elapsed() > Duration::from_secs(60) {
                    inner.said = (tokio::time::Instant::now(), 0);
                }
                inner.said.1 += event.bytes;
                inner.said.1
            };
            if said > SAID_A_MINUTE {
                self.forget(&page.id, "The artifact went wrong over and over.");
                return true;
            }
        }
        if event.is_cut() {
            if artifact.is_typed_in() && event.method == "Runtime.bindingCalled" {
                let said = json!({ "isTooLarge": true });
                artifact.host.said(&page.id, said);
            }
            return true;
        }
        match event.method.as_str() {
            "Fetch.requestPaused" => {
                let address = params["request"]["url"].as_str().unwrap_or_default();
                let is_too_much = address.len() > ADDRESS_BYTES
                    || artifact.waiting.load(Ordering::Relaxed) >= MOST_WAITING;
                let (browser, page) = (self.clone(), page.clone());
                let session = session.to_owned();
                if is_too_much {
                    let refused = blocked(&params["requestId"]);
                    tokio::spawn(async move { browser.answer_with(&session, refused).await });
                    return true;
                }
                artifact.waiting.fetch_add(1, Ordering::Relaxed);
                let params = params.clone();
                tokio::spawn(async move {
                    browser.answer(&page, &session, &params).await;
                    if let Some(artifact) = &page.artifact {
                        artifact.waiting.fetch_sub(1, Ordering::Relaxed);
                    }
                });
            }
            "Target.attachedToTarget" => {
                tokio::spawn(self.clone().on_view_frame(page.clone(), params.clone()));
            }
            "Target.detachedFromTarget" => {
                if let Some(gone) = params["sessionId"].as_str() {
                    lock(&self.sessions).remove(gone);
                }
            }
            "Runtime.exceptionThrown" => {
                artifact.went_wrong(&mistake(&params["exceptionDetails"]));
            }
            _ if is_frame => {}
            "Runtime.bindingCalled" if params["name"] == CANVAS_TELL => {
                let said = params["payload"].as_str().unwrap_or_default();
                if artifact.is_typed_in()
                    && let Ok(said) = serde_json::from_str(said)
                {
                    artifact.host.said(&page.id, said);
                }
            }
            "Runtime.bindingCalled" if params["name"] == EYES_TELL => {
                let said = params["payload"].as_str().unwrap_or_default();
                let said: Value = serde_json::from_str(said).unwrap_or_default();
                if let Some(address) = said["clicked"].as_str() {
                    self.link_clicked(page, address);
                } else if let Some(address) = said["goes"].as_str() {
                    self.goes_to_frame(page, address);
                } else if let Some(problem) = said["error"].as_str() {
                    artifact.went_wrong(problem);
                }
            }
            // (Its load event never comes when it tries to go elsewhere
            // before.)
            "Page.frameStoppedLoading" => {
                if params["frameId"] == page.target.as_str() && lock(&artifact.inner).is_there {
                    artifact.has_loaded.send_replace(true);
                    self.ensure_first_artifact_frame(page);
                }
                return false;
            }
            "Page.frameNavigated" => {
                let frame = &params["frame"];
                let url = frame["url"].as_str().unwrap_or_default();
                if frame["parentId"].is_string() {
                    return true;
                }
                let is_patient = {
                    let mut inner = lock(&artifact.inner);
                    if artifact.shown.may_go_to(url) {
                        inner.is_there = true;
                        if inner.went.0.elapsed() > Duration::from_secs(60) {
                            inner.went = (tokio::time::Instant::now(), 0);
                        }
                        inner.went.1 += 1;
                        let goes_on = inner.went.1 > GOES;
                        drop(inner);
                        if goes_on {
                            self.forget(&page.id, "The artifact doesn't stay on its page.");
                            return true;
                        }
                        if let Some(file) = artifact.shown.played(url) {
                            artifact.host.plays(&page.id, file);
                        }
                        return true;
                    }
                    if url == "about:blank" && !inner.is_there {
                        return true;
                    }
                    inner.returns += 1;
                    inner.returns <= RETURNS
                };
                if !is_patient {
                    let (browser, id) = (self.clone(), page.id.clone());
                    browser.forget(&id, "The artifact doesn't stay on its page.");
                    return true;
                }
                let (browser, page) = (self.clone(), page.clone());
                tokio::spawn(async move {
                    if let Err(err) = browser.go_to_artifact(&page).await {
                        tracing::debug!(%err, "bringing an artifact back");
                    }
                });
            }
            "Page.navigatedWithinDocument" => {}
            // Whether it loads, pictures, dialogs, crashes: as for any page.
            _ => return false,
        }
        true
    }

    /// The person clicked what leads to another frame of a design that is
    /// played.
    fn goes_to_frame(self: &Arc<Self>, page: &Arc<Page>, address: &str) {
        let its = page.artifact.as_ref();
        if its.is_none_or(|artifact| artifact.shown.played(address).is_none()) {
            return;
        }
        let (browser, page) = (self.clone(), page.clone());
        let to = json!({ "url": address });
        tokio::spawn(async move {
            if let Err(err) = browser.ask(&page, "Page.navigate", to).await {
                tracing::debug!(%err, "a design stays at its frame");
            }
        });
    }

    /// The person clicked a link: whoever did is shown where it leads.
    fn link_clicked(&self, page: &Page, address: &str) {
        let own = page.artifact.as_ref().map(|a| a.shown.origin());
        let is_own = own.is_some_and(|own| address.starts_with(&own));
        if is_own || !aere_artifacts::opens_outside(address) {
            return;
        }
        let to = lock(&page.state).actor;
        let _ = self.bus.send(BusMsg::PageAction {
            id: page.id.clone(),
            action: PageAction::Open {
                target: address.to_owned(),
            },
            to,
        });
    }

    async fn answer(&self, page: &Page, session: &str, params: &Value) {
        let Some(artifact) = &page.artifact else {
            return;
        };
        // (Never closed.)
        let _turn = artifact.answering.acquire().await;
        if !lock(&self.pages).contains_key(&page.id) {
            return;
        }
        let id = &params["requestId"];
        let request = &params["request"];
        let url = request["url"].as_str().unwrap_or_default();
        let is_document = params["resourceType"] == "Document";
        let is_own = session == page.session && params["frameId"] == page.target.as_str();
        let answer = if is_document && !is_own {
            blocked(id)
        } else if is_document && !artifact.shown.may_go_to(url) {
            // Nothing comes, so the page stays.
            let nothing = json!({ "requestId": id, "responseCode": 204 });
            ("Fetch.fulfillRequest", nothing)
        } else {
            let method = request["method"].as_str().unwrap_or_default();
            let range = request["headers"]
                .as_object()
                .and_then(|headers| {
                    headers
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case("range"))
                        .and_then(|(_, value)| value.as_str())
                })
                .map(str::to_owned);
            let answer = artifact
                .host
                .answer_with_range(method.to_owned(), url.to_owned(), range);
            match answer.await {
                Answer::Response(response) => ("Fetch.fulfillRequest", fulfilled(id, &response)),
                Answer::Library if !is_document => {
                    ("Fetch.continueRequest", json!({ "requestId": id }))
                }
                Answer::Library | Answer::Refused => blocked(id),
            }
        };
        self.answer_with(session, answer).await;
    }

    async fn answer_with(&self, session: &str, (method, answer): (&str, Value)) {
        if let Err(err) = self.ask_on(session, method, answer).await {
            tracing::debug!(%err, "answering an artifact's request");
        }
    }

    /// Ask [`eyes_script`], or anything else in its world. `None`: the page
    /// doesn't answer.
    pub(super) async fn ask_eyes(
        self: &Arc<Self>,
        page: &Arc<Page>,
        call: String,
    ) -> Option<Value> {
        self.ask_eyes_within(page, call, EYES_WITHIN).await
    }

    async fn ask_eyes_within(
        self: &Arc<Self>,
        page: &Arc<Page>,
        call: String,
        within: Duration,
    ) -> Option<Value> {
        let artifact = page.artifact.as_ref()?;
        let began = tokio::time::Instant::now();
        let turn = artifact.asked.clone().lock_owned();
        let turn = tokio::time::timeout(within, turn).await.ok()?;
        let (browser, page) = (self.clone(), page.clone());
        // On a task of its own: a page that is slow to answer is asked
        // nothing else meanwhile.
        let asked = tokio::spawn(async move {
            let _turn = turn;
            let s = Some(page.session.as_str());
            let world = json!({ "frameId": page.target, "worldName": EYES_WORLD });
            let world = browser.cdp.send("Page.createIsolatedWorld", world, s);
            let ask = json!({
                "expression": call,
                "contextId": world.await?["executionContextId"],
                "returnByValue": true,
                "timeout": 2_000,
            });
            let said = browser.cdp.send("Runtime.evaluate", ask, s).await?;
            match said.get("exceptionDetails") {
                Some(wrong) => Err(mistake(wrong)),
                None => Ok(said["result"]["value"].clone()),
            }
        });
        match tokio::time::timeout_at(began + within, asked).await {
            Ok(Ok(Ok(found))) => Some(found),
            Ok(Ok(Err(err))) => {
                tracing::debug!(%err, "an artifact's page doesn't say");
                None
            }
            Ok(Err(_)) | Err(_) => None,
        }
    }

    /// Ensure a watched, loaded artifact delivers its first frame promptly even
    /// if Chrome's screencast doesn't emit a frame immediately after a static paint.
    pub(super) fn ensure_first_artifact_frame(self: &Arc<Self>, page: &Arc<Page>) {
        if page
            .artifact
            .as_ref()
            .is_none_or(|a| !a.is_open || !*a.has_loaded.borrow())
        {
            return;
        }
        {
            let mut state = lock(&page.state);
            if state.viewers == 0 || state.frame.is_some() || state.picturing {
                return;
            }
            state.picturing = true;
        }
        let (browser, page) = (self.clone(), page.clone());
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_FRAME_GRACE).await;
            let should_capture = !browser.dead.load(Ordering::Relaxed)
                && lock(&browser.pages).contains_key(&page.id)
                && {
                    let state = lock(&page.state);
                    state.viewers > 0 && state.frame.is_none()
                };
            if !should_capture {
                lock(&page.state).picturing = false;
                return;
            }
            let shot = browser.screenshot(&page, STILL_QUALITY).await;
            let seq = {
                let mut state = lock(&page.state);
                state.picturing = false;
                if state.frame.is_some() || state.viewers == 0 {
                    None
                } else if let Some(jpeg) = shot {
                    state.last_cast = fingerprint(&jpeg);
                    state.seq += 1;
                    state.frame = Some(Arc::new(jpeg));
                    Some(state.seq)
                } else {
                    None
                }
            };
            if let Some(seq) = seq {
                let _ = browser.bus.send(BusMsg::PageFrame {
                    id: page.id.clone(),
                    seq,
                });
            }
        });
    }

    /// Wait until the page has loaded, and Aere's own view has drawn its
    /// diagrams. `false`: it hasn't yet.
    async fn is_ready(self: &Arc<Self>, page: &Arc<Page>, within: Duration) -> bool {
        let Some(artifact) = &page.artifact else {
            return true;
        };
        let deadline = tokio::time::Instant::now() + within;
        let mut loaded = artifact.has_loaded.subscribe();
        let loaded = loaded.wait_for(|loaded| *loaded);
        if tokio::time::timeout_at(deadline, loaded).await.is_err() {
            return false;
        }
        if artifact.shown.is_page() {
            return true;
        }
        while tokio::time::Instant::now() < deadline {
            let is_drawn = "document.documentElement.dataset.aereReady === '1'";
            if self.ask_eyes(page, is_drawn.to_owned()).await == Some(Value::Bool(true)) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    /// Draws it, and says what is plainly wrong where that is looked for.
    async fn draw(
        self: &Arc<Self>,
        page: &Arc<Page>,
        what: Drawing,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        // The stills that viewers get are taken at another size and scale: one
        // of them meanwhile, and this one shows a corner, or lacks its end.
        let _shaping = page.shaping.lock().await;
        let (width, mut height) = drawn_at(what);
        let picture = |width: f64, height: f64, scale: f64| {
            json!({
                "format": "png",
                "captureBeyondViewport": true,
                "clip": { "x": 0, "y": 0, "width": width, "height": height, "scale": scale },
            })
        };
        let within = match what {
            Drawing::Small => DRAWS_SMALL_WITHIN,
            Drawing::Png | Drawing::Pdf | Drawing::Sheet { .. } => DRAWS_WITHIN,
        };
        let sent = |method: &'static str, params: Value| {
            let s = Some(page.session.as_str());
            self.cdp.send_within(method, params, s, within)
        };
        let mut wrong = Vec::new();
        let is_board = page.artifact.as_ref().is_some_and(|it| it.is_canvas());
        if let Drawing::Sheet {
            height: own, to, ..
        } = what
            && !is_board
        {
            if to == SheetAs::Seen {
                let look = include_str!("artifact_look.js").to_owned();
                let found = self.ask_eyes_within(page, look, Duration::from_secs(3));
                let found = found.await.unwrap_or_default();
                let found = found.as_array().into_iter().flatten();
                wrong.extend(found.filter_map(Value::as_str).take(20).map(str::to_owned));
            }
            if to == SheetAs::Wordless {
                let words = aere_artifacts::SLIDE_WORDS.to_owned();
                let words = self.ask_eyes_within(page, words, Duration::from_secs(3));
                // (Its page doesn't say: nothing is no list of words.)
                let words = words
                    .await
                    .and_then(|words| words.as_str().map(str::to_owned));
                wrong.push(words.unwrap_or_default());
            }
            if own.is_none() {
                // As in a window that shows all of it.
                let size = sent("Page.getLayoutMetrics", json!({})).await?;
                let tall = size["cssContentSize"]["height"].as_f64();
                height = tall.unwrap_or_default().max(200.) as u32;
                height = height.min(tallest(width));
                let mut info = lock(&page.state).info.clone();
                (info.width, info.height) = (width, height);
                sent("Emulation.setDeviceMetricsOverride", metrics(&info)).await?;
                tokio::time::sleep(SETTLES).await;
            }
        }
        if let Drawing::Sheet { to, .. } = what
            && to != SheetAs::Pdf
        {
            let (wide, high) = (f64::from(width), f64::from(height));
            let most = (whole(wide, high).2).min(2.);
            let scale = match to {
                SheetAs::Seen => (SEEN_WIDE / wide)
                    .min(most.max(1.))
                    .min(LONGEST_SIDE / high),
                _ => most,
            };
            let reply = sent("Page.captureScreenshot", picture(wide, high, scale)).await?;
            return Ok((unpacked(&reply["data"])?, wrong));
        }
        let size = sent("Page.getLayoutMetrics", json!({})).await?;
        let size = &size["cssContentSize"];
        let side = |name: &str| size[name].as_f64().unwrap_or_default();
        let reply = if what == Drawing::Small {
            let wide = side("width").clamp(width.into(), DRAWN_AT.0.into());
            let high = wide * f64::from(height) / f64::from(width);
            // One that doesn't fit into so little gets the room it needs.
            let mut info = lock(&page.state).info.clone();
            (info.width, info.height) = (wide.ceil() as u32, high.ceil() as u32);
            info.scale = (SMALL_WIDTH / f64::from(info.width)) as f32;
            sent("Emulation.setDeviceMetricsOverride", metrics(&info)).await?;
            // (It may have gone to its end by itself.)
            let start = "scrollTo({ left: 0, top: 0, behavior: 'instant' }); true";
            self.ask_eyes(page, start.to_owned()).await;
            tokio::time::sleep(SETTLES).await;
            // Right after that it can still be a piece of the page as it was, on a busy computer more than once: two of the right size that are the
            // same are it.
            // (One that moves has no two.)
            let small = json!({ "format": "png" });
            let mut reply = sent("Page.captureScreenshot", small.clone()).await?;
            for _ in 0..9 {
                let next = sent("Page.captureScreenshot", small.clone()).await?;
                let is_it = next["data"] == reply["data"] && is_small(&next["data"]);
                reply = next;
                if is_it {
                    break;
                }
                tokio::time::sleep(SETTLES / 3).await;
            }
            reply
        } else {
            let (width, height, scale) = match what {
                Drawing::Sheet { .. } => whole(width.into(), height.into()),
                _ => whole(side("width").max(width.into()), side("height")),
            };
            if what == Drawing::Png {
                sent("Page.captureScreenshot", picture(width, height, scale)).await?
            } else {
                let mut screen = look(false);
                screen["media"] = "screen".into();
                sent("Emulation.setEmulatedMedia", screen).await?;
                let is_sheet = matches!(what, Drawing::Sheet { .. });
                let paper = json!({
                    "printBackground": true,
                    "paperWidth": width / 96.,
                    // (A little more, or the last line goes on a second one.)
                    "paperHeight": (height + 1.).min(LONGEST_PAPER) / 96.,
                    "marginTop": 0, "marginBottom": 0, "marginLeft": 0, "marginRight": 0,
                    "transferMode": "ReturnAsStream",
                    // (Several of them become one.)
                    "generateTaggedPDF": !is_sheet,
                    "pageRanges": if is_sheet { "1" } else { "" },
                });
                let printed = sent("Page.printToPDF", paper).await?;
                let stream = printed["stream"]
                    .as_str()
                    .ok_or("the browser drew nothing")?;
                return Ok((self.whole_stream(page, stream).await?, wrong));
            }
        };
        Ok((unpacked(&reply["data"])?, wrong))
    }

    /// What the browser wrote down, piece by piece: all of it may be more
    /// than one message holds.
    async fn whole_stream(&self, page: &Page, stream: &str) -> Result<Vec<u8>, String> {
        let mut whole = Vec::new();
        let read = async {
            loop {
                let next = json!({ "handle": stream, "size": 4 * 1_024 * 1_024 });
                let piece = self.ask(page, "IO.read", next).await?;
                if piece["base64Encoded"] == true {
                    whole.append(&mut unpacked(&piece["data"])?);
                } else {
                    whole.extend_from_slice(piece["data"].as_str().unwrap_or_default().as_bytes());
                }
                if whole.len() > LARGEST_PDF {
                    return Err("it is too large".to_owned());
                }
                if piece["eof"] == true {
                    return Ok(());
                }
            }
        };
        let read = read.await;
        let closed = self.ask(page, "IO.close", json!({ "handle": stream }));
        if let Err(err) = closed.await {
            tracing::debug!(%err, "a drawn artifact stays with the browser");
        }
        read.map(|()| whole)
    }
}

/// It is as wide as a small picture is, which a PNG says in its first bytes.
fn is_small(data: &Value) -> bool {
    let head = data.as_str().and_then(|data| data.get(..32));
    let head = head.and_then(|head| unpacked(&head.into()).ok());
    let wide = head.and_then(|head| head.get(16..20)?.try_into().ok());
    wide.is_some_and(|wide| (f64::from(u32::from_be_bytes(wide)) - SMALL_WIDTH).abs() <= 1.)
}

/// The bytes of an answer that are in Base64.
fn unpacked(data: &Value) -> Result<Vec<u8>, String> {
    let data = data.as_str().ok_or("the browser drew nothing")?;
    let data = base64::engine::general_purpose::STANDARD.decode(data);
    data.map_err(|err| err.to_string())
}

impl Page {
    /// Whoever has the artifact hears that its page is gone.
    pub(super) fn artifact_is_closed(&self) {
        if let Some(artifact) = &self.artifact {
            artifact.host.is_closed();
        }
    }
}

impl ArtifactPage {
    pub(super) fn is_open(&self) -> bool {
        self.is_open
    }

    pub(super) fn has_loaded(&self) -> bool {
        *self.has_loaded.borrow()
    }

    fn is_canvas(&self) -> bool {
        self.shown.is_canvas()
    }

    /// Its page is Aere's own and tells what the person changes there.
    fn is_typed_in(&self) -> bool {
        self.shown.is_typed_in()
    }

    /// The last who looked at it went.
    pub(super) fn is_left(&self) {
        self.host.is_left();
    }

    fn went_wrong(&self, problem: &str) {
        let count = {
            let mut inner = lock(&self.inner);
            inner.problems = inner.problems.saturating_add(1);
            inner.problems
        };
        let words: Vec<&str> = problem.split_whitespace().collect();
        let problem = clip(&words.join(" "), PROBLEM_CHARACTERS);
        if count <= PROBLEMS && !problem.is_empty() {
            self.host.went_wrong(problem);
        }
    }
}

/// For `Emulation.setEmulatedMedia`.
fn look(is_dark: bool) -> Value {
    let look = if is_dark { "dark" } else { "light" };
    json!({ "features": [{ "name": "prefers-color-scheme", "value": look }] })
}

/// What a request gets that gets nothing.
fn blocked(id: &Value) -> (&'static str, Value) {
    let why = json!({ "requestId": id, "errorReason": "BlockedByClient" });
    ("Fetch.failRequest", why)
}

/// For `Fetch.fulfillRequest`.
fn fulfilled(id: &Value, response: &Response) -> Value {
    let headers = response.headers.iter();
    let headers = headers.map(|(name, value)| json!({ "name": name, "value": value }));
    json!({
        "requestId": id,
        "responseCode": response.status,
        "responseHeaders": headers.collect::<Vec<_>>(),
        "body": base64::engine::general_purpose::STANDARD.encode(&response.body),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aere_artifacts::{Artifacts, Kind, Maker, Origin, Payload, Place};
    use loft_protocol::{PageButton, PageInput, PageMouse};
    use std::path::PathBuf;
    use uuid::Uuid;

    struct Shelf {
        all: Mutex<Artifacts>,
        wrongs: Mutex<Vec<String>>,
        /// How long the addresses were that it was asked for.
        asked: Mutex<Vec<usize>>,
    }

    /// `lax`: what it gives out has no policy.
    struct Host {
        shelf: Arc<Shelf>,
        shown: Shown,
        lax: bool,
    }

    impl ArtifactHost for Host {
        fn answer(&self, method: String, address: String) -> Answering {
            lock(&self.shelf.asked).push(address.len());
            let answer = lock(&self.shelf.all).answer(&self.shown, &method, &address);
            let mut answer = answer.unwrap();
            if let (Answer::Response(response), true) = (&mut answer, self.lax) {
                let before = response.headers.len();
                response
                    .headers
                    .retain(|(name, _)| !name.eq_ignore_ascii_case("content-security-policy"));
                assert!(response.headers.len() < before);
            }
            Box::pin(async move { answer })
        }

        fn went_wrong(&self, problem: String) {
            lock(&self.shelf.wrongs).push(problem);
        }
    }

    struct Bench {
        pages: Pages,
        shelf: Arc<Shelf>,
        bus: broadcast::Sender<BusMsg>,
        profile: PathBuf,
        /// `None`: the one that is installed.
        browser: Option<String>,
        lax: bool,
        /// Goes with it. (Only a test for Linux looks into it.)
        #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
        dir: tempfile::TempDir,
    }

    impl Bench {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let all = Artifacts::open(&dir.path().join("artifacts.db")).unwrap();
            Self {
                pages: Pages::default(),
                shelf: Arc::new(Shelf {
                    all: Mutex::new(all),
                    wrongs: Mutex::default(),
                    asked: Mutex::default(),
                }),
                bus: broadcast::channel(4_096).0,
                profile: dir.path().join("profile"),
                browser: None,
                lax: false,
                dir,
            }
        }

        fn made(&self, kind: Kind, content: &str) -> Shown {
            let id = Uuid::new_v4();
            let payload = Payload::from_content(content, kind).unwrap();
            let by = Maker {
                place: Place::Chats,
                chat: Uuid::new_v4(),
                label: "chat".into(),
                agent: "fake".into(),
                earlier: Vec::new(),
                turn_ms: None,
            };
            let mut all = lock(&self.shelf.all);
            all.create(id, "It", "", &payload, &by, 0).unwrap();
            all.show(id, 1, Origin::Web).unwrap().unwrap()
        }

        fn request(&self, shown: &Shown) -> ArtifactRequest {
            ArtifactRequest {
                thread: ThreadId::new(),
                shown: shown.clone(),
                is_live: false,
                host: Arc::new(Host {
                    shelf: self.shelf.clone(),
                    shown: shown.clone(),
                    lax: self.lax,
                }),
                width: 800,
                height: 600,
                scale: 1.,
                is_dark: false,
            }
        }

        async fn open(&self, shown: &Shown) -> PageInfo {
            let (request, bus) = (self.request(shown), self.bus.clone());
            let browser = self.browser.as_deref();
            let page = (self.pages).open_artifact(request, browser, &self.profile, bus);
            let info = page.await.unwrap();
            let (browser, page) = self.pages.page(&info.id).unwrap();
            self.pages.watching(&info.id, true).await;
            assert!(browser.is_ready(&page, Duration::from_secs(20)).await);
            info
        }

        async fn draw(&self, shown: &Shown, what: Drawing) -> Vec<u8> {
            let (request, bus) = (self.request(shown), self.bus.clone());
            let within = Duration::from_secs(20);
            self.pages
                .draw_artifact(request, what, within, None, &self.profile, bus)
                .await
                .unwrap()
                .0
        }

        /// What a script says in the page's own world.
        async fn run(&self, id: &PageId, script: &str) -> Value {
            self.runs(id, script).await.unwrap()
        }

        async fn runs(&self, id: &PageId, script: &str) -> Result<Value, String> {
            let (browser, page) = self.pages.page(id).unwrap();
            let run = json!({ "expression": script, "returnByValue": true, "awaitPromise": true });
            let said = browser.ask(&page, "Runtime.evaluate", run).await?;
            Ok(said["result"]["value"].clone())
        }

        async fn until(&self, id: &PageId, script: &str) {
            for _ in 0..200 {
                // (It may be on its way to another document.)
                if self.runs(id, script).await == Ok(Value::Bool(true)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("never: {script}");
        }

        fn mouse(&self, id: &PageId, action: PageMouse, x: f32, y: f32) {
            let input = PageInput::Mouse {
                action,
                x,
                y,
                button: PageButton::Left,
                click_count: 1,
                modifiers: 0,
            };
            self.pages.input(id, input).unwrap();
        }

        fn click(&self, id: &PageId, x: f32, y: f32) {
            self.mouse(id, PageMouse::Down, x, y);
            self.mouse(id, PageMouse::Up, x, y);
        }

        async fn contexts(&self) -> usize {
            let browser = self.pages.running().remove(0);
            let all = browser
                .cdp
                .send("Target.getBrowserContexts", json!({}), None);
            let all = all.await.unwrap();
            all["browserContextIds"].as_array().unwrap().len()
        }
    }

    #[test]
    fn a_drawn_page_has_an_end() {
        assert_eq!(whole(1_200., 750.), (1_200., 750., 2.));
        assert_eq!(whole(1_200.2, 0.), (1_201., 1., 2.));
        for (width, height) in [
            (1_200., 1e9),
            (1e9, 1e9),
            (f64::NAN, f64::INFINITY),
            (-1., 16_000.),
        ] {
            let (width, height, scale) = whole(width, height);
            assert!(width.max(height) <= LONGEST_PAGE && width.min(height) >= 1.);
            assert!(width.max(height) * scale <= LONGEST_SIDE + 1.);
            assert!(width * height * scale * scale <= MOST_PIXELS + 1.);
        }
    }

    #[test]
    fn a_scripts_mistake_is_one_line() {
        let of = |said: Value| mistake(&said);
        let long = json!({
            "lineNumber": 2,
            "exception": { "description": "TypeError: no\n  such thing\n    at f (x.js:1:2)" },
        });
        assert_eq!(of(long), "TypeError: no such thing (line 3)");
        let drawing = json!({
            "lineNumber": 2,
            "exception": { "description": "Error: Mermaid: Parse error on line 2:\nA --\n    at y" },
        });
        assert_eq!(of(drawing), "Mermaid: Parse error on line 2: A --");
        assert_eq!(of(json!({ "exception": { "value": "x" } })), "x");
        assert_eq!(of(json!({ "text": "Uncaught" })), "Uncaught");
        assert_eq!(of(Value::Null), "a script error");
        let endless = json!({ "exception": { "value": "é ".repeat(1_000_000) } });
        assert!(of(endless).len() <= MISTAKE_BYTES);
    }

    #[test]
    fn a_box_is_four_numbers() {
        let found = rect(&json!([1, 2.5, -3, 4])).unwrap();
        assert_eq!(
            (found.x, found.y, found.width, found.height),
            (1., 2.5, 0., 4.)
        );
        for none in [
            json!(null),
            json!([1, 2, 3]),
            json!([1, 2, 3, "4"]),
            json!({ "x": 1 }),
        ] {
            assert_eq!(rect(&none), None, "{none}");
        }
    }

    // The rest starts a real browser: `cargo test -p loft-core --lib
    // pages::artifact -- --ignored`.

    /// Every way out that a page has, tried against a listener on this
    /// computer: nobody comes.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_an_artifact_reaches_nothing() {
        // Its policy is one wall. The others hold without it.
        for lax in [false, true] {
            reaches_nothing(lax).await;
        }
    }

    async fn reaches_nothing(lax: bool) {
        let mut bench = Bench::new();
        bench.lax = lax;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let stun = udp.local_addr().unwrap().port();
        let other = bench.made(Kind::Page, "<p>another's");
        let other = other.address();
        let shown = bench.made(
            Kind::Page,
            &format!(
                r##"<!doctype html><title>Mine</title><body><p id="here">here</p>
<img src="http://127.0.0.1:{port}/img"><link rel="stylesheet" href="http://127.0.0.1:{port}/css">
<link rel="prefetch" href="http://127.0.0.1:{port}/prefetch"><link rel="preconnect" href="http://127.0.0.1:{port}">
<link rel="dns-prefetch" href="http://127.0.0.1:{port}"><iframe src="http://127.0.0.1:{port}/frame"></iframe>
<iframe id="inner" srcdoc="<img src='http://127.0.0.1:{port}/inner'>"></iframe>
<form id="form" action="http://127.0.0.1:{port}/form" method="post"><input name="a" value="b"></form>
<script type="speculationrules">{{"prerender":[{{"source":"list","urls":["http://127.0.0.1:{port}/rules"]}}],
"prefetch":[{{"source":"list","urls":["http://127.0.0.1:{port}/rules2"]}}]}}</script>
<script src="http://127.0.0.1:{port}/js"></script>
<script>
const url = "http://127.0.0.1:{port}/", tried = window.tried = {{}};
const attempt = async (name, what) => {{ try {{ tried[name] = String(await what() ?? "done") }} catch (e) {{ tried[name] = "refused" }} }};
(async () => {{
  await attempt("fetch", () => fetch(url + "fetch", {{ mode: "no-cors" }}).then(() => "out"));
  await attempt("other", () => fetch("{other}").then(() => "out"));
  await attempt("beacon", () => {{ navigator.sendBeacon(url + "beacon", "x") }});
  await attempt("socket", () => new Promise((yes, no) => {{ const s = new WebSocket("ws://127.0.0.1:{port}/ws"); s.onerror = no; s.onopen = () => yes("out") }}));
  await attempt("events", () => new Promise((yes, no) => {{ const s = new EventSource(url + "events"); s.onerror = no; s.onopen = () => yes("out") }}));
  await attempt("rtc", () => {{ const p = new RTCPeerConnection({{ iceServers: [{{ urls: "stun:127.0.0.1:{stun}" }}] }}); p.createDataChannel("x"); p.createOffer().then((o) => p.setLocalDescription(o)); return "out" }});
  await attempt("frame rtc", () => {{ const f = document.createElement("iframe"); document.body.append(f); new f.contentWindow.RTCPeerConnection(); return "out" }});
  await attempt("sandboxed rtc", () => new Promise((yes, no) => {{
    const f = document.createElement("iframe");
    f.sandbox = "allow-scripts";
    f.srcdoc = `<script>
      try {{
        const p = new RTCPeerConnection({{ iceServers: [{{ urls: "stun:127.0.0.1:{stun}" }}] }});
        p.createDataChannel("x"); p.createOffer().then((o) => p.setLocalDescription(o));
        parent.postMessage("out", "*");
      }} catch (e) {{ parent.postMessage("refused", "*") }}
    <\/script>`;
    onmessage = (e) => e.data === "out" ? yes("out") : no();
    document.body.append(f);
  }}));
  await attempt("transport", () => {{ new WebTransport("https://127.0.0.1:{port}/"); return "out" }});
  await attempt("worker", () => new Promise((yes, no) => {{ const w = new Worker(URL.createObjectURL(new Blob(["postMessage(1)"]))); w.onerror = no; w.onmessage = () => yes("out") }}));
  await attempt("service worker", () => navigator.serviceWorker.register("/index.html").then(() => "out"));
  await attempt("window", () => window.open(url + "window") ? "out" : "none");
  await attempt("form", () => {{ document.getElementById("form").submit() }});
  await attempt("away", () => {{ location.href = url + "away" }});
  await attempt("top", () => {{ top.location.replace("{other}") }});
  window.over = true;
}})();
</script>"##
            ),
        );
        let page = bench.open(&shown).await;
        bench.until(&page.id, "window.over === true").await;
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        let tried = bench.run(&page.id, "window.tried").await;
        for (name, came) in tried.as_object().unwrap() {
            // (Only its policy keeps it from workers, which get no further.)
            assert!(came != "out" || lax && name == "worker", "{name}, {lax}");
        }
        assert_eq!(tried.as_object().unwrap().len(), 15, "{tried}");
        let at = bench
            .run(&page.id, "location.href + here.textContent")
            .await;
        assert_eq!(at, format!("{}here", shown.address()));
        let mut one = [0; 1];
        assert!(udp.try_recv(&mut one).is_err(), "it asked a STUN server");
        let nobody = tokio::time::timeout(Duration::from_millis(200), listener.accept());
        assert!(nobody.await.is_err(), "somebody came");
        // What was refused is said.
        let wrongs = lock(&bench.shelf.wrongs).join("\n");
        assert!(
            lax || wrongs.contains(&format!("127.0.0.1:{port}")),
            "{wrongs}"
        );
        assert_eq!(bench.pages.info(&page.id).unwrap().title, "Mine");
        bench.pages.shutdown().await;
    }

    /// The person's own click on a link is told to whoever clicked, and
    /// nothing else that looks like one is.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_only_a_clicked_link_is_told() {
        let bench = Bench::new();
        let mut news = bench.bus.subscribe();
        let row = |top: u32, more: &str| {
            format!(
                "<a style=\"position:absolute;left:0;top:{top}px;width:200px;height:40px\" {more}>x</a>"
            )
        };
        let html = [
            row(0, "id=one href=\"https://example.com/one\" target=_blank"),
            row(50, "id=taken href=\"https://example.com/taken\""),
            row(100, "href=\"javascript:window.ran = true\""),
            row(150, "id=swaps href=\"https://example.com/shown\""),
            row(200, "href=\"file:///etc/passwd\""),
            row(250, "href=\"#there\""),
            row(300, "href=\"mailto:somebody@example.com\""),
            "<script>
             taken.addEventListener('click', (e) => e.preventDefault());
             swaps.addEventListener('mouseup', () => { swaps.href = 'https://example.com/other' });
             one.click();
             window.aereTell?.('{\"clicked\":\"https://example.com/forged\"}');
             </script>"
                .to_owned(),
        ]
        .concat();
        let shown = bench.made(Kind::Page, &html);
        let page = bench.open(&shown).await;
        bench.pages.touched(&page.id, 7, false);
        for y in [20., 70., 120., 170., 220., 270., 320.] {
            bench.click(&page.id, 50., y);
        }
        let mut told = Vec::new();
        while told
            .last()
            .is_none_or(|last: &String| !last.starts_with("mailto"))
        {
            let next = tokio::time::timeout(Duration::from_secs(10), news.recv());
            if let BusMsg::PageAction { id, action, to } = next.await.expect("a click").unwrap() {
                assert_eq!((&id, to), (&page.id, Some(7)));
                let PageAction::Open { target } = action else {
                    panic!("{action:?}");
                };
                told.push(target);
            }
        }
        assert_eq!(
            told,
            ["https://example.com/one", "mailto:somebody@example.com"]
        );
        let at = bench.run(&page.id, "location.href").await;
        assert_eq!(at, format!("{}#there", shown.address()));
        let world = "typeof aereTell + typeof aereEyes";
        assert_eq!(bench.run(&page.id, world).await, "undefinedundefined");
        bench.pages.shutdown().await;
    }

    /// No click and no script starts another program of this computer's.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_an_artifact_opens_no_other_program() {
        use std::os::unix::fs::PermissionsExt as _;
        let mut bench = Bench::new();
        let opened = bench.dir.path().join("opened");
        let program = |name: &str, text: String| {
            let file = bench.dir.path().join(name);
            std::fs::write(&file, text).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file.to_string_lossy().into_owned()
        };
        let folder = bench.dir.path().display().to_string();
        program(
            "xdg-open",
            format!("#!/bin/sh\necho \"$1\" >> '{}'\n", opened.display()),
        );
        let real = super::super::chrome::installed().remove(0);
        let browser = format!(
            "#!/bin/sh\nPATH='{folder}':\"$PATH\" exec '{}' \"$@\"\n",
            real.display()
        );
        bench.browser = Some(program("browser", browser));
        let link = "position:absolute;left:0;width:200px;height:40px";
        let shown = bench.made(
            Kind::Page,
            &format!(
                r#"<a style="{link};top:0" href="mailto:one@example.com">x</a>
<button style="{link};top:50px" onclick="location.href = 'mailto:two@example.com'">x</button>
<button style="{link};top:100px" onclick="location.assign('tel:3')">x</button>
<button style="{link};top:150px" onclick="const f = document.createElement('iframe'); f.src = 'mailto:four@example.com'; document.body.append(f)">x</button>
<button style="{link};top:200px" onclick="const f = document.createElement('iframe'); f.srcdoc = '<script>top.location.href = `mailto:five@example.com`; location.href = `mailto:six@example.com`<\/script>'; document.body.append(f)">x</button>
<a style="{link};top:250px" target=_blank href="mailto:seven@example.com">x</a>
<button style="{link};top:300px" onclick="this.after(document.createElement('b')); window.over = true">x</button>"#
            ),
        );
        let page = bench.open(&shown).await;
        for y in [20., 70., 120., 170., 220., 270., 320.] {
            bench.click(&page.id, 50., y);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        bench.until(&page.id, "window.over === true").await;
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        let opened = std::fs::read_to_string(&opened).unwrap_or_default();
        assert_eq!(opened, "");
        bench.pages.shutdown().await;
    }

    /// One that floods the daemon is closed, or its requests are refused.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_a_page_that_floods_is_stopped() {
        let bench = Bench::new();
        let asks = "<script>
            window.gone = 0;
            const ask = (path) => {
                const one = new Image();
                one.onload = one.onerror = () => { gone += 1; };
                one.src = path;
            };
            ask('/' + 'x'.repeat(20_000));
            for (let nth = 0; nth < 2_000; nth += 1) ask('/' + nth);
            </script>";
        let page = bench.open(&bench.made(Kind::Page, asks)).await;
        bench.until(&page.id, "gone === 2_001").await;
        {
            let asked = lock(&bench.shelf.asked);
            assert!(asked.len() > 4 && asked.iter().all(|long| *long <= ADDRESS_BYTES));
        }
        let (_, open) = bench.pages.page(&page.id).unwrap();
        let waiting = &open.artifact.as_ref().unwrap().waiting;
        for _ in 0..200 {
            if waiting.load(Ordering::Relaxed) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(waiting.load(Ordering::Relaxed), 0);

        let mut news = bench.bus.subscribe();
        let says = "<script>const long = 'a '.repeat(1_000_000);
            setInterval(() => { throw long; }, 10);</script>";
        let page = bench.open(&bench.made(Kind::Page, says)).await;
        let closed = async {
            loop {
                if let BusMsg::PageClosed { id, reason } = news.recv().await.unwrap()
                    && id == page.id
                {
                    break reason;
                }
            }
        };
        let closed = tokio::time::timeout(Duration::from_secs(60), closed).await;
        assert!(closed.unwrap().contains("over and over"));
        bench.pages.shutdown().await;
    }

    /// One that goes elsewhere all the same is brought back, but not for ever.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_a_page_that_leaves_is_brought_back() {
        let bench = Bench::new();
        let mut news = bench.bus.subscribe();
        let leave =
            "location.href = URL.createObjectURL(new Blob(['<p>else'], { type: 'text/html' }))";
        let once = format!("<p>here<script>window.leave = () => {{ {leave} }}</script>");
        let once = bench.made(Kind::Page, &once);
        let page = bench.open(&once).await;
        for _ in 0..RETURNS {
            bench
                .run(&page.id, "window.left = 1; setTimeout(leave)")
                .await;
            bench
                .until(
                    &page.id,
                    "!window.left && document.body.innerText === 'here'",
                )
                .await;
        }
        // Whoever has it loaded anew sees to it.
        let reload = bench.pages.navigate(&page.id, PageNav::Reload);
        reload.await.unwrap();
        bench.until(&page.id, "!!window.leave").await;
        bench
            .run(&page.id, "window.left = 1; setTimeout(leave)")
            .await;
        bench
            .until(&page.id, "!!window.leave && !window.left")
            .await;

        let always = bench.made(Kind::Page, &format!("<script>{leave}</script>"));
        let (request, bus) = (bench.request(&always), bench.bus.clone());
        let page = (bench.pages).open_artifact(request, None, &bench.profile, bus);
        let page = page.await.unwrap();
        let closed = async {
            loop {
                if let BusMsg::PageClosed { id, reason } = news.recv().await.unwrap() {
                    break (id, reason);
                }
            }
        };
        let closed = tokio::time::timeout(Duration::from_secs(60), closed).await;
        let (id, reason) = closed.unwrap();
        assert_eq!(id, page.id);
        assert!(reason.contains("doesn't stay"), "{reason}");
        bench.pages.shutdown().await;
    }

    /// Past the most, the one that nobody looks at for longest goes.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_only_so_many_are_open() {
        let bench = Bench::new();
        let open = async |watched: bool| {
            let shown = bench.made(Kind::Page, "<p>x");
            let (request, bus) = (bench.request(&shown), bench.bus.clone());
            let page = (bench.pages).open_artifact(request, None, &bench.profile, bus);
            let page = page.await.map(|page| page.id)?;
            bench.pages.watching(&page, watched).await;
            Ok::<_, ErrorBody>(page)
        };
        let is_open = |id: &PageId| bench.pages.info(id).is_some();
        let first = open(true).await.unwrap();
        let second = open(false).await.unwrap();
        for _ in 2..MOST {
            open(true).await.unwrap();
        }
        assert!(is_open(&second));
        open(true).await.unwrap();
        assert!(is_open(&first) && !is_open(&second));
        assert_eq!(open(true).await.unwrap_err().code, ErrorCode::Conflict);
        // No file of this computer's takes one's place.
        let file = bench.pages.open_file(&first, "file:///etc/hostname").await;
        file.unwrap_err();
        bench.pages.shutdown().await;
    }

    /// One that hangs holds up nobody, and is opened anew.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_a_page_that_hangs_is_replaced() {
        let bench = Bench::new();
        let shown = bench.made(Kind::Page, "<p>one");
        let other = bench.made(Kind::Page, "<p>two");
        let hang = async |id: &PageId| {
            let (browser, page) = bench.pages.page(id).unwrap();
            let spin = json!({ "expression": "setTimeout(() => { for (;;) {} })" });
            browser.ask(&page, "Runtime.evaluate", spin).await.unwrap();
        };
        // Nothing about it changed.
        let same = |shown: &Shown| {
            let request = bench.request(shown);
            (bench.pages).open_artifact(request, None, &bench.profile, bench.bus.clone())
        };
        let first = bench.open(&shown).await;
        hang(&first.id).await;
        let began = tokio::time::Instant::now();
        let again = async {
            let again = same(&shown).await;
            (again.unwrap(), began.elapsed())
        };
        let (again, there) = tokio::join!(again, async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let there = bench.open(&other).await;
            (there, began.elapsed())
        });
        assert!(there.1 < again.1, "{:?}, {:?}", there.1, again.1);
        let again = again.0;
        assert_ne!(again.id, first.id);
        assert!(bench.pages.info(&first.id).is_none());

        hang(&again.id).await;
        // It is itself again, or gone.
        let reload = bench.pages.navigate(&again.id, PageNav::Reload).await;
        assert!(reload.is_ok() || bench.pages.info(&again.id).is_none());
        let new = bench.open(&shown).await;
        assert_eq!(bench.run(&new.id, "document.body.innerText").await, "one");
        // The other one is as it was.
        assert_eq!(bench.open(&other).await.id, there.0.id);
        bench.pages.shutdown().await;
    }

    /// What is under a point, the words between two, and where that is
    /// after the page changed.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_a_comment_finds_its_place_again() {
        use aere_artifacts::Anchor;
        let bench = Bench::new();
        let shown = bench.made(
            Kind::Page,
            "<body style=\"margin:0;font:20px/40px monospace\"><h2 id=plans style=\"margin:0\">Plans and prices</h2>\
             <p style=\"margin:0\">One two three</p><button class=cta style=\"display:block;height:40px\">Buy</button>\
             <div style=\"height:3000px\"></div>",
        );
        let page = bench.open(&shown).await;
        let at = async |x: f64, y: f64, to: Option<(f64, f64)>| {
            let found = bench.pages.artifact_at(&page.id, (x, y), to).await.unwrap();
            let (found, boxes) = found.expect("an answer").expect("something");
            (Anchor::from_page(&found), boxes)
        };
        let (heading, boxes) = at(20., 20., None).await;
        assert_eq!(heading.place(), "On the heading “Plans and prices”");
        assert_eq!((boxes[0].y, boxes[0].height), (0., 40.));
        let (button, _) = at(10., 100., None).await;
        assert_eq!(button.place(), "On the button “Buy”");
        let (words, boxes) = at(1., 60., Some((90., 60.))).await;
        assert!(
            words.place().starts_with("On the text “One two"),
            "{}",
            words.place()
        );
        assert_eq!(boxes.len(), 1);
        let (empty, boxes) = at(700., 500., None).await;
        assert!(
            boxes.is_empty() || empty.spot().is_none(),
            "{}",
            empty.place()
        );

        let pins: Vec<Value> = [&heading, &button, &words]
            .into_iter()
            .map(|anchor| anchor.for_page().unwrap())
            .collect();
        let places = async || {
            let places = bench
                .pages
                .artifact_pins(&page.id, pins.clone())
                .await
                .unwrap();
            places
                .iter()
                .map(|at| at.map(|at| at.y))
                .collect::<Vec<_>>()
        };
        let before = places().await;
        assert_eq!((before[0], before[1]), (Some(0.), Some(80.)));
        bench.run(&page.id, "plans.remove(); scrollTo(0, 30)").await;
        let after = places().await;
        assert_eq!((after[0], after[1]), (None, Some(80. - 40. - 30.)));
        assert_eq!(after[2], before[2].map(|y| y - 70.));

        // A page that never rests answers nothing, and is not waited for.
        let (browser, open) = bench.pages.page(&page.id).unwrap();
        let spin = json!({ "expression": "setTimeout(() => { for (;;) {} })" });
        browser.ask(&open, "Runtime.evaluate", spin).await.unwrap();
        let began = tokio::time::Instant::now();
        for _ in 0..2 {
            let found = bench.pages.artifact_at(&page.id, (20., 20.), None).await;
            assert_eq!(found.unwrap(), Err(()));
        }
        assert!(began.elapsed() < 5 * EYES_WITHIN);
        bench.pages.shutdown().await;
    }

    /// One page for each version, in a place of its own that goes with it.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_a_version_keeps_its_page_and_nothing_stays_of_it() {
        let bench = Bench::new();
        let shown = bench.made(Kind::Page, "<script>localStorage.x = 1</script>");
        let page = bench.open(&shown).await;
        let is_dark = "matchMedia('(prefers-color-scheme: dark)').matches";
        assert_eq!(bench.run(&page.id, is_dark).await, false);
        let mut request = bench.request(&shown);
        (request.is_dark, request.width) = (true, 500);
        let again = bench
            .pages
            .open_artifact(request, None, &bench.profile, bench.bus.clone())
            .await
            .unwrap();
        assert_eq!((again.id.clone(), again.width), (page.id.clone(), 500));
        assert_eq!(bench.run(&page.id, is_dark).await, true);
        assert_eq!(bench.run(&page.id, "innerWidth").await, 500);
        // It is no tab, and goes nowhere.
        assert!(bench.pages.is_closed_off(&page.id));
        assert!(bench.pages.tabs(&page.thread_id).is_empty());
        let away = PageNav::Url {
            url: "https://example.com/".into(),
        };
        bench.pages.navigate(&page.id, away).await.unwrap_err();
        bench.pages.annotate(&page.id, true).await.unwrap_err();
        bench.pages.zoom(&page.id, 2.).await.unwrap();
        bench.run(&page.id, "window.old = true").await;
        bench
            .pages
            .navigate(&page.id, PageNav::Reload)
            .await
            .unwrap();
        bench
            .until(&page.id, "!window.old && localStorage.x === '1'")
            .await;

        assert_eq!(bench.contexts().await, 1);
        bench.pages.close_artifact(shown.artifact());
        assert!(bench.pages.info(&page.id).is_none());
        for _ in 0..100 {
            if bench.contexts().await == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(bench.contexts().await, 0);
        let new = bench.open(&shown).await;
        assert_ne!(new.id, page.id);
        bench.pages.shutdown().await;
    }

    /// What is saved, opened by itself from the disk. A mark says that a script ran.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_a_saved_file_is_held_back() {
        let bench = Bench::new();
        let has_run = async |file: PathBuf| {
            let url = url::Url::from_file_path(&file).unwrap();
            let (thread, bus) = (ThreadId::new(), bench.bus.clone());
            let opened = (bench.pages).open_preview(
                thread,
                url.as_str(),
                800,
                600,
                1.,
                None,
                &bench.profile,
                bus,
            );
            let id = opened.await.unwrap().id;
            let there = format!("document.readyState + location.href === 'complete{url}'");
            bench.until(&id, &there).await;
            let ran = "Promise.resolve(window.asked).catch(() => 0)
                .then(() => document.documentElement.getAttribute('ran') ?? 'no')";
            let ran = bench.run(&id, ran).await;
            bench.pages.close(&id).await.unwrap();
            ran
        };
        let run = "document.documentElement.setAttribute('ran', 'yes')";
        let xhtml = "http://www.w3.org/1999/xhtml";
        let svg = |body: &str| format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{body}</svg>");
        let hidden = format!(
            "<?xml version=\"1.0\" encoding=\"ISO-2022-JP\"?>{}",
            svg(&format!("<scr\x1B(Bipt>{run}</scr\x1B(Bipt>"))
        );
        let plain = svg(&format!("<script>{run}</script>"));
        let wide = format!("<?xml version=\"1.0\"?>{plain}");
        let wide: Vec<u8> = wide.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let page = format!("<html xmlns=\"{xhtml}\"><script>{run}</script></html>");
        // (Its mark says UTF-8, and one byte at its end is none.)
        let marked = page.replace("</html>", "\u{1}</html>");
        let mut marked = format!("\u{FEFF}{marked}").into_bytes();
        let at = marked.iter().position(|byte| *byte == 1).unwrap();
        marked[at] = 0xE9;
        let asks = format!("<script>asked = fetch('data:,a').then(() => {{ {run} }})</script>");
        let folder = tempfile::tempdir().unwrap();
        let was = folder.path().join("was");
        std::fs::create_dir(&was).unwrap();
        for (name, data) in [
            ("index.html", asks.as_bytes()),
            ("plain.svg", plain.as_bytes()),
            ("hidden.svg", hidden.as_bytes()),
            ("wide.svg", &wide),
            ("page.xhtml", page.as_bytes()),
            ("page.svgz", page.as_bytes()),
            ("page.ehtml", asks.as_bytes()),
            ("page.xml", page.as_bytes()),
            ("marked.xml", &marked),
        ] {
            std::fs::write(was.join(name), data).unwrap();
        }
        let roots = [aere_artifacts::Folder::chosen(&was).unwrap()];
        let read = aere_artifacts::Reach {
            base: Some(roots[0].path()),
            home: None,
            roots: &roots,
            closed: None,
        };
        let saved = read.read(".", Kind::Page).unwrap().for_browsers();
        let is = folder.path().join("is");
        aere_artifacts::write_folder(&saved, &is, Uuid::new_v4()).unwrap();
        for name in saved.files().keys() {
            // (Each runs something by itself, or this would say nothing.)
            let had = name.strip_suffix(".txt").unwrap_or(name);
            assert_eq!(has_run(was.join(had)).await, "yes", "{had}");
            assert_eq!(has_run(is.join(name)).await, "no", "{name}");
        }
        bench.pages.shutdown().await;
    }

    /// Pictures and a PDF of it, drawn unseen.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn live_an_artifact_is_drawn() {
        let bench = Bench::new();
        let text = format!(
            "# Plan\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n{}",
            "A line.\n\n".repeat(80)
        );
        let doc = bench.made(Kind::Doc, &text);
        let size = |png: &[u8]| {
            let picture = image::load_from_memory(png).unwrap();
            (picture.width(), picture.height())
        };
        let small = bench.draw(&doc, Drawing::Small).await;
        assert_eq!(size(&small), (480, 300));
        assert!(small.len() < aere_artifacts::limits::PICTURE_BYTES);
        // The page has less room there, so that its text is larger.
        let page = bench.made(
            Kind::Page,
            "<style>body{background:#fff}@media(width:600px){body{background:#000}}</style>",
        );
        let dark = |png: &[u8]| {
            let picture = image::load_from_memory(png).unwrap().to_rgb8();
            picture.get_pixel(9, 9).0 == [0; 3]
        };
        assert!(dark(&bench.draw(&page, Drawing::Small).await));
        assert!(!dark(&bench.draw(&page, Drawing::Png).await));
        // One that needs more room is there with its right end.
        let page = bench.made(
            Kind::Page,
            "<body style=\"margin:0\"><p style=\"margin:0;height:50vh;background:red\"></p>\
             <div style=\"width:1000px;height:50vh;border-right:99px solid #000\">",
        );
        let small = bench.draw(&page, Drawing::Small).await;
        assert_eq!(size(&small), (480, 300));
        let picture = image::load_from_memory(&small).unwrap().to_rgb8();
        assert_eq!(picture.get_pixel(470, 140).0, [255, 0, 0]);
        assert_eq!(picture.get_pixel(470, 290).0, [0; 3]);
        assert_eq!(picture.get_pixel(400, 290).0, [255; 3]);
        // One that goes to its end by itself is there with its start.
        let ends = bench.made(
            Kind::Page,
            "<body style=\"margin:0;height:3000px;background:linear-gradient(red 50%,#fff 0)\">\
             <script>scrollTo(0, 3000)</script>",
        );
        let small = bench.draw(&ends, Drawing::Small).await;
        let picture = image::load_from_memory(&small).unwrap().to_rgb8();
        assert_eq!(picture.get_pixel(9, 290).0, [255, 0, 0]);
        let large = bench.draw(&page, Drawing::Png).await;
        let picture = image::load_from_memory(&large).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (2_400, 1_500));
        assert_eq!(picture.get_pixel(2_390, 700).0, [255, 0, 0]);
        assert_eq!(picture.get_pixel(2_100, 1_400).0, [0; 3]);
        assert_eq!(picture.get_pixel(2_390, 1_400).0, [255; 3]);
        // One so long that there are fewer pixels for each point of it.
        let page = bench.made(
            Kind::Page,
            "<body style=\"margin:0;height:12000px;background:#fff\">\
             <p style=\"position:absolute;right:0;top:11900px;margin:0;width:99px;height:100px;background:red\">",
        );
        let long = bench.draw(&page, Drawing::Png).await;
        let picture = image::load_from_memory(&long).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (1_600, 16_000));
        assert_eq!(picture.get_pixel(1_590, 15_990).0, [255, 0, 0]);
        assert_eq!(picture.get_pixel(1_590, 15_800).0, [255; 3]);
        assert_eq!(picture.get_pixel(1_400, 15_990).0, [255; 3]);
        // One with a part as high as the window.
        let page = bench.made(
            Kind::Page,
            "<body style=\"margin:0;background:#fff\"><p style=\"margin:0;height:100vh;background:red\"></p>\
             <p style=\"margin:0;height:3000px\">",
        );
        let long = bench.draw(&page, Drawing::Png).await;
        let picture = image::load_from_memory(&long).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (2_400, 7_500));
        assert_eq!(picture.get_pixel(9, 1_490).0, [255, 0, 0]);
        assert_eq!(picture.get_pixel(9, 1_510).0, [255; 3]);
        // And one with as many as others.
        let page = bench.made(
            Kind::Page,
            "<body style=\"margin:0;height:7000px;background:#fff\">\
             <p style=\"position:absolute;right:0;top:6900px;margin:0;width:99px;height:100px;background:red\">",
        );
        let long = bench.draw(&page, Drawing::Png).await;
        let picture = image::load_from_memory(&long).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (2_400, 14_000));
        assert_eq!(picture.get_pixel(2_390, 13_990).0, [255, 0, 0]);
        assert_eq!(picture.get_pixel(2_390, 13_700).0, [255; 3]);
        let all = size(&bench.draw(&doc, Drawing::Png).await);
        assert!(all.0 == 2_400 && all.1 > 4_000, "{all:?}");
        let pdf = bench.draw(&doc, Drawing::Pdf).await;
        assert!(pdf.starts_with(b"%PDF"));
        let count = String::from_utf8_lossy(&pdf)
            .matches("/Type /Page\n")
            .count();
        assert_eq!(count, 1);
        assert_eq!(*lock(&bench.shelf.wrongs), Vec::<String>::new());
        // Nothing of them is left.
        assert!(lock(&bench.pages.running()[0].pages).is_empty());
        bench.pages.shutdown().await;
    }
}
