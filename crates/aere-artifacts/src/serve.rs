//! What a page's requests get. Agent-made HTML is untrusted: a view shows one version of one artifact, on an origin of its own, and gets that
//! version's files, a few public libraries, and nothing else. The rules stand in the headers of every answer, in the page itself, and in what
//! is answered at all.

use std::borrow::Cow;
use std::io::Read as _;
use std::sync::OnceLock;

use percent_encoding::percent_decode_str;
use serde_json::Value;
use uuid::Uuid;

use crate::artifacts::{Look, file_of, files_of, name_of};
use crate::design::{DESIGN_FILE, Design, Files, is_page};
use crate::kit::notebook_css;
use crate::payload::{Kind, extension, is_safe_name, is_wide};
use crate::problem::Problem;
use crate::render::{canvas_html, canvas_state, doc_state, encoded, view_html};
use crate::store::Artifacts;
use crate::svg::{alone, as_text, starts, stripped};
use crate::words::is_unseen;

const SCHEME: &str = "aere-artifact";
/// The host of Aere's stylesheet for pages, `aere-artifact://kit/notebook.css`: what agents are told to link to.
const KIT_ADDRESS: &str = "aere-artifact://kit/notebook.css";

// Aere's own files. An agent can't store a name that begins with a dot, so nothing of its own can take these.

/// The HTML that shows a document, diagram or picture.
pub const VIEW_FILE: &str = ".aere-view.html";
pub const SCRIPT_FILE: &str = ".aere-view.js";
pub const MERMAID_FILE: &str = ".aere-mermaid.js";
pub const KIT_FILE: &str = ".aere-kit.css";
/// The canvas that a design is shown and changed on, the same in every Aere app.
pub const CANVAS_FILE: &str = ".aere-canvas.js";
pub const CANVAS_STYLE_FILE: &str = ".aere-canvas.css";
/// What makes a document's page one that is typed in, the same in every Aere app.
pub const DOC_FILE: &str = ".aere-doc.js";
const CANVAS: &str = concat!(
    include_str!("../assets/canvas/canvas-design.js"),
    "\n",
    include_str!("../assets/canvas/canvas-page.js"),
    "\n",
    include_str!("../assets/canvas/canvas.js"),
    "\n",
    include_str!("../assets/canvas/canvas-hands.js"),
    "\n",
    include_str!("../assets/canvas/canvas-slides.js"),
    "\n",
    include_str!("../assets/canvas/canvas-parts.js"),
);

pub(crate) const OWN: [&str; 7] = [
    VIEW_FILE,
    SCRIPT_FILE,
    MERMAID_FILE,
    KIT_FILE,
    CANVAS_FILE,
    CANVAS_STYLE_FILE,
    DOC_FILE,
];

/// Decompresses the embedded Mermaid bundle on first diagram request so the
/// daemon keeps ~2.5 MiB off its binary and allocates nothing until needed.
fn mermaid_js() -> &'static [u8] {
    static MERMAID_JS: OnceLock<Vec<u8>> = OnceLock::new();
    MERMAID_JS.get_or_init(|| {
        const GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mermaid.min.js.gz"));
        let mut out = Vec::with_capacity(3_600_000);
        match flate2::read::GzDecoder::new(GZ).read_to_end(&mut out) {
            Ok(_) => out,
            Err(err) => {
                debug_assert!(
                    false,
                    "embedded mermaid.min.js.gz failed to decompress: {err}"
                );
                Vec::new()
            }
        }
    })
}

/// The sites a page may load libraries and fonts from.
pub const LIBRARIES: [&str; 5] = [
    "cdn.jsdelivr.net",
    "unpkg.com",
    "cdnjs.cloudflare.com",
    "fonts.googleapis.com",
    "fonts.gstatic.com",
];

/// A drawing that is opened by itself, which no view of Aere's does, runs nothing and loads nothing either.
const DRAWING_POLICY: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; sandbox";

/// How the browser that shows a page reaches its files. Either way each version is an origin of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// `aere-artifact://<artifact>-v<version>/`: a WebKit view with a handler for that scheme (and [`webkit_rules`]).
    Scheme,
    /// `https://<artifact>-v<version>.invalid/`: a Chrome whose every request the host answers. The name exists nowhere, so one that slips
    /// by gets nothing.
    Web,
}

/// The version that a view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    artifact: Uuid,
    version: u32,
    kind: Kind,
    entry: String,
    origin: Origin,
    /// The frame of a design that is played, instead of its canvas.
    played: Option<String>,
    /// The version whose files it gets, where that isn't `version` any more.
    now: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// One of the version's files, or that there is no such file (404).
    Response(Response),
    /// Nothing of Aere's: the browser may load it itself. One of [`LIBRARIES`].
    Library,
    /// Not to be loaded at all.
    Refused,
}

/// A file's type ("text/html") and its bytes.
pub type Served = (&'static str, Cow<'static, [u8]>);

#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Cow<'static, [u8]>,
}

/// Says how much there is, not what.
impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Response({}, {} bytes)", self.status, self.body.len())
    }
}

/// What an address is, to the view that asks for it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    File(String),
    /// On the version's own origin or Aere's, but nothing that could be there.
    Nothing,
    Library,
    Elsewhere,
}

impl Shown {
    pub fn artifact(&self) -> Uuid {
        self.artifact
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    /// The same view, at its address, with the files of `version`: a design's canvas stays while what it shows is changed.
    pub fn with_files_of(mut self, version: u32) -> Self {
        self.now = Some(version);
        self
    }

    pub(crate) fn files_of(&self) -> u32 {
        self.now.unwrap_or(self.version)
    }

    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }

    /// Whether it is a page of the agent's own, and not Aere's view of something.
    pub fn is_page(&self) -> bool {
        self.kind == Kind::Page || self.played.is_some()
    }

    /// Whether the person can change it where it is shown: a design on its canvas, or a document.
    pub fn is_typed_in(&self) -> bool {
        self.kind.is_typed_in() && self.played.is_none()
    }

    /// Whether it is a design, or slides, on its canvas.
    pub fn is_canvas(&self) -> bool {
        self.kind.is_design() && self.played.is_none()
    }

    /// The same design with the frame `file` as the real page it is, to be used. `None`: it is no design, or that is no page's name.
    pub fn playing(mut self, file: &str) -> Option<Self> {
        if !self.kind.is_design() || !is_page(file) {
            return None;
        }
        self.played = Some(file.to_owned());
        Some(self)
    }

    pub fn is_played(&self) -> bool {
        self.played.is_some()
    }

    /// The frame that is played at `address`: while a design is played, its pages lead from one to the next.
    pub fn played(&self, address: &str) -> Option<String> {
        self.played.as_ref()?;
        match self.asked(address) {
            Asked::File(file) if is_page(&file) => Some(file),
            _ => None,
        }
    }

    /// The page of a design as its canvas gets it. (Where no handler answers for Aere's scheme, its stylesheet is a file of the canvas's own
    /// origin.)
    fn on_canvas(&self, page: &[u8]) -> String {
        String::from_utf8_lossy(&self.with_kit(page)).into_owned()
    }

    /// What its page gets to show `files`: a document's text, or a design.
    pub(crate) fn state_of(&self, files: &Files, entry: &str) -> Value {
        if self.kind == Kind::Doc {
            return doc_state(files.get(entry).map_or(&[][..], Vec::as_slice));
        }
        canvas_state(files, |page| self.on_canvas(page))
    }

    /// The other way round: what the canvas says that a page is now, as it is stored.
    pub fn from_canvas(&self, page: &str) -> String {
        from_canvas(page, self.origin)
    }

    /// The version's origin, without a "/" at its end.
    pub fn origin(&self) -> String {
        match self.origin {
            Origin::Scheme => format!("{SCHEME}://{}", self.host()),
            Origin::Web => format!("https://{}", self.host()),
        }
    }

    fn host(&self) -> String {
        let end = if self.origin == Origin::Web {
            ".invalid"
        } else {
            ""
        };
        format!("{}-v{}{end}", self.artifact, self.version)
    }

    /// The one address the view loads: the page itself, or Aere's own of another kind.
    pub fn address(&self) -> String {
        let file = match &self.played {
            Some(file) => file,
            None if self.kind == Kind::Page => &self.entry,
            None => VIEW_FILE,
        };
        format!("{}/{}", self.origin(), encoded(file))
    }

    /// Whether the view may go to `address`: only its own first load, and jumps inside that document; and, while a design is played, from one of
    /// its frames to another. (Only the view itself, never a frame
    /// in it, and never as a download.)
    pub fn may_go_to(&self, address: &str) -> bool {
        address.split('#').next() == Some(self.address().as_str()) || self.played(address).is_some()
    }

    /// The policy that goes with every answer but a drawing's. No workers: a service worker would answer the page's next load itself, without
    /// any policy.
    pub fn policy(&self) -> String {
        match self.origin {
            Origin::Scheme => self.page_policy(),
            // (No new windows, downloads or dialogs. Forms are only for the page's own scripts: `form-action` lets none be sent.)
            Origin::Web => format!(
                "{}; sandbox allow-scripts allow-same-origin allow-forms",
                self.page_policy()
            ),
        }
    }

    /// What of it can stand in the page itself.
    fn page_policy(&self) -> String {
        let kit = if self.origin == Origin::Scheme {
            " aere-artifact://kit"
        } else {
            ""
        };
        // Nothing on Aere's own view of something runs but Aere's scripts, whatever an agent gets into it.
        if !self.is_page() && !self.is_canvas() {
            let scripts = match self.origin {
                Origin::Scheme => "'self'".to_owned(),
                Origin::Web => [SCRIPT_FILE, MERMAID_FILE, DOC_FILE]
                    .map(|file| format!("{}/{file}", self.origin()))
                    .join(" "),
            };
            let elsewhere = if matches!(self.kind, Kind::Doc | Kind::Video) {
                NOWHERE
            } else {
                STYLES
            };
            return policy_with(&scripts, "'self'", kit, elsewhere);
        }
        policy_of("'self'", kit)
    }

    pub(crate) fn asked(&self, address: &str) -> Asked {
        let address = address.split('#').next().unwrap_or_default();
        let Some((scheme, rest)) = address.split_once("://") else {
            return Asked::Elsewhere;
        };
        let (host, path) = rest
            .find(['/', '?'])
            .map_or((rest, ""), |at| rest.split_at(at));
        let is = |name: &str| host.eq_ignore_ascii_case(name);
        let own = match self.origin {
            Origin::Scheme => SCHEME,
            Origin::Web => "https",
        };
        if scheme.eq_ignore_ascii_case(own) && is(&self.host()) {
            return file_in(path).map_or(Asked::Nothing, Asked::File);
        }
        if self.origin == Origin::Scheme && scheme.eq_ignore_ascii_case(SCHEME) {
            let is_kit = is("kit") && path == "/notebook.css";
            return if is_kit {
                Asked::File(KIT_FILE.into())
            } else {
                Asked::Nothing
            };
        }
        if scheme.eq_ignore_ascii_case("https")
            && path.starts_with('/')
            && LIBRARIES.into_iter().any(is)
            && !matches!(self.kind, Kind::Doc | Kind::Video)
        {
            return Asked::Library;
        }
        Asked::Elsewhere
    }

    pub(crate) fn response(&self, status: u16, mime: &str, body: Cow<'static, [u8]>) -> Response {
        self.response_with_headers(status, mime, body, Vec::new())
    }

    pub(crate) fn response_with_headers(
        &self,
        status: u16,
        mime: &str,
        body: Cow<'static, [u8]>,
        extra: Vec<(&'static str, String)>,
    ) -> Response {
        let is_text = mime.starts_with("text/") || mime == "image/svg+xml";
        let mut headers = vec![
            (
                "Content-Type",
                format!("{mime}{}", if is_text { "; charset=utf-8" } else { "" }),
            ),
            ("Content-Length", body.len().to_string()),
            (
                "Content-Security-Policy",
                if mime == "image/svg+xml" {
                    DRAWING_POLICY.into()
                } else {
                    self.policy()
                },
            ),
            ("X-Content-Type-Options", "nosniff".into()),
            ("X-DNS-Prefetch-Control", "off".into()),
            ("Referrer-Policy", "no-referrer".into()),
            (
                "Permissions-Policy",
                "camera=(), microphone=(), geolocation=(), display-capture=()".into(),
            ),
            ("Cache-Control", "no-store".into()),
        ];
        headers.extend(extra);
        Response {
            status,
            headers,
            body,
        }
    }

    /// A page with the policy as its first element: right after a leading doctype, so that it keeps its layout mode, else at the very start.
    /// So the policy holds even where the header is lost. (Never looks for a `<head>`, which a comment could fake: the HTML parser opens the
    /// head for a leading `<meta>` by itself.) The bytes of the `<meta>` read the same in every encoding that a page can be shown in.
    ///
    /// `dials`: what a design's say, which goes before the page's own.
    fn with_policy(&self, html: &[u8], dials: &str) -> Vec<u8> {
        // (The header says it is UTF-8.)
        let (before, after) = at_doctype(html);
        let meta = policy_meta(&self.page_policy());
        [before, meta.as_bytes(), dials.as_bytes(), after].concat()
    }

    /// Where no handler answers for Aere's scheme, its stylesheet is a file of the page's own origin.
    fn with_kit<'a>(&self, text: &'a [u8]) -> Cow<'a, [u8]> {
        if self.origin == Origin::Scheme {
            return text.into();
        }
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(at) = rest
            .windows(KIT_ADDRESS.len())
            .position(|here| here == KIT_ADDRESS.as_bytes())
        {
            out.extend_from_slice(&rest[..at]);
            out.push(b'/');
            out.extend_from_slice(KIT_FILE.as_bytes());
            rest = &rest[at + KIT_ADDRESS.len()..];
        }
        if out.is_empty() {
            return text.into();
        }
        out.extend_from_slice(rest);
        out.into()
    }
}

/// `own`: where the page's own files are.
fn policy_of(own: &str, kit: &str) -> String {
    let scripts = format!(
        "{own} 'unsafe-inline' https://cdn.jsdelivr.net https://unpkg.com https://cdnjs.cloudflare.com"
    );
    policy_with(&scripts, own, kit, STYLES)
}

/// Where styles and fonts may come from besides the page's own files.
type Elsewhere = (&'static str, &'static str);
const STYLES: Elsewhere = (
    " https://fonts.googleapis.com https://cdn.jsdelivr.net",
    " https://fonts.gstatic.com",
);
/// The page of a document reaches nothing outside this computer: Aere wrote all of it.
const NOWHERE: Elsewhere = ("", "");

fn policy_with(scripts: &str, own: &str, kit: &str, (styles, fonts): Elsewhere) -> String {
    format!(
        "default-src 'none'; \
         script-src {scripts}; \
         style-src {own} 'unsafe-inline'{styles}{kit}; \
         font-src {own} data:{fonts}; img-src {own} data: blob:; media-src {own} data: blob:; \
         connect-src 'none'; worker-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'"
    )
}

fn policy_meta(policy: &str) -> String {
    format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">")
}

/// The page without a mark of UTF-8, before and after the end of its doctype.
fn at_doctype(html: &[u8]) -> (&[u8], &[u8]) {
    let html = html.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(html);
    html.split_at(doctype_end(html))
}

/// A file for a browser that opens it without Aere, from a disk: in a page stands the policy, and in a drawing is nothing that runs. Another
/// file stays as it is. `None`: a browser may take it for a page too, and Aere wouldn't, so it is to be saved as text.
///
/// Weaker than in a view: nobody keeps the page from going elsewhere, nor a drawing from loading a picture.
pub(crate) fn for_browsers<'a>(name: &str, data: &'a [u8]) -> Option<Cow<'a, [u8]>> {
    match extension(name).as_str() {
        "html" | "htm" | "shtml" | "shtm" | "ehtml" => {
            // (A mark of UTF-16 would overrule what the page says of itself.)
            let data = if is_wide(data) {
                as_text(data).into_bytes().into()
            } else {
                Cow::from(data)
            };
            // No header says that it is UTF-8, and what a page says of it has to be near its start.
            let charset = b"<meta charset=\"utf-8\">";
            // (`file:`, should a browser not take the files beside the page for its own.)
            let meta = policy_meta(&policy_of("'self' file:", ""));
            let (before, after) = at_doctype(&data);
            Some([before, charset, meta.as_bytes(), after].concat().into())
        }
        "svg" => Some(alone(data).into()),
        // XML of every kind, by whatever name a system knows it.
        _ if mime(name) == OTHER && as_text(data).trim_start().starts_with('<') => None,
        _ => Some(data.into()),
    }
}

/// [`Shown::from_canvas`], for whoever has only the page.
pub fn from_canvas(page: &str, origin: Origin) -> String {
    match origin {
        Origin::Scheme => page.to_owned(),
        Origin::Web => page.replace(&format!("/{KIT_FILE}"), KIT_ADDRESS),
    }
}

/// A design's page with its dials as they stand, before the page's own and after its doctype.
pub(crate) fn dialled(page: &[u8], dials: &str) -> Vec<u8> {
    let (before, after) = at_doctype(page);
    [before, dials.as_bytes(), after].concat()
}

impl Artifacts {
    /// What a view of `version` needs. `None`: the artifact is deleted, or the version isn't kept any more.
    pub fn show(
        &self,
        artifact: Uuid,
        version: u32,
        origin: Origin,
    ) -> Result<Option<Shown>, Problem> {
        let Look::Here(found) = self.look(artifact)? else {
            return Ok(None);
        };
        let entry = self
            .versions(artifact)?
            .into_iter()
            .find(|kept| kept.version == version)
            .map(|kept| kept.entry);
        Ok(entry.map(|entry| Shown {
            artifact,
            version,
            kind: found.kind,
            entry,
            origin,
            played: None,
            now: None,
        }))
    }

    /// The answer to a request that the view of `shown` makes: the page's own, a script's or a frame's. `address` as the browser gives it.
    pub fn answer(&self, shown: &Shown, method: &str, address: &str) -> Result<Answer, Problem> {
        self.answer_range(shown, method, address, None)
    }

    /// The type and the bytes of `file` as a view gets it, made safe or written by Aere. For a view on another device, which asks by the
    /// file's name; what it shows gets the same headers there. `None`: there is no such file.
    pub fn served(&self, shown: &Shown, file: &str) -> Result<Option<Served>, Problem> {
        if self.look(shown.artifact)? == Look::Gone {
            return Ok(None);
        }
        let (id, version) = (shown.artifact, shown.files_of());
        let stored = |name: &str| match name_of(&self.db, id, version, name)? {
            Some(name) => file_of(&self.db, id, version, &name),
            None => Ok(None),
        };
        Ok(match file {
            KIT_FILE => Some(("text/css", Cow::Borrowed(notebook_css().as_bytes()))),
            SCRIPT_FILE => Some((
                "text/javascript",
                Cow::Borrowed(include_bytes!("../assets/view.js")),
            )),
            MERMAID_FILE => Some(("text/javascript", Cow::Borrowed(mermaid_js()))),
            CANVAS_FILE => Some(("text/javascript", Cow::Borrowed(CANVAS.as_bytes()))),
            DOC_FILE => Some((
                "text/javascript",
                Cow::Borrowed(include_bytes!("../assets/canvas/doc.js")),
            )),
            CANVAS_STYLE_FILE => Some((
                "text/css",
                Cow::Borrowed(include_bytes!("../assets/canvas/canvas.css")),
            )),
            VIEW_FILE if shown.kind.is_design() => self.canvas_state(shown)?.map(|state| {
                let html = canvas_html(&state);
                ("text/html", shown.with_policy(html.as_bytes(), "").into())
            }),
            VIEW_FILE if shown.kind != Kind::Page => {
                let entry = self.entry_now(shown)?;
                if matches!(shown.kind, Kind::Image | Kind::Video) {
                    (name_of(&self.db, id, version, &entry)?.is_some()).then(|| {
                        let html = view_html(shown.kind, &entry, &[]);
                        ("text/html", shown.with_policy(html.as_bytes(), "").into())
                    })
                } else {
                    stored(&entry)?.map(|data| {
                        let html = view_html(shown.kind, &entry, &data);
                        ("text/html", shown.with_policy(html.as_bytes(), "").into())
                    })
                }
            }
            file if is_safe_name(file) => {
                // (A frame of a design, played: as its dials stand.)
                let dials = if shown.kind.is_design() && mime(file) == "text/html" {
                    let design = stored(&shown.entry)?.unwrap_or_default();
                    Design::read(&design).dialled_html()
                } else {
                    String::new()
                };
                stored(file)?.map(|data| match mime(file) {
                    // A mark of UTF-16 overrules the header, and the policy in the page would not be read.
                    "text/html" if is_wide(&data) => ("text/plain", data.into()),
                    "text/html" => (
                        "text/html",
                        shown.with_policy(&shown.with_kit(&data), &dials).into(),
                    ),
                    "text/css" => ("text/css", shown.with_kit(&data).into_owned().into()),
                    "image/svg+xml" => ("image/svg+xml", stripped(&data).into()),
                    mime => (mime, data.into()),
                })
            }
            _ => None,
        })
    }

    /// The artifact's own file in the version whose files `shown` gets: its next one may have another name.
    fn entry_now(&self, shown: &Shown) -> Result<String, Problem> {
        let versions = match shown.now {
            Some(_) => self.versions(shown.artifact)?,
            None => Vec::new(),
        };
        let now = (versions.into_iter()).find(|one| one.version == shown.files_of());
        Ok(now.map_or_else(|| shown.entry.clone(), |now| now.entry))
    }

    /// What the page of the document `shown` shows, for `aereCanvas.load` ([`doc_state`]). `None`: it is gone.
    pub fn doc_state(&self, shown: &Shown) -> Result<Option<Value>, Problem> {
        let entry = self.entry_now(shown)?;
        let data = file_of(&self.db, shown.artifact, shown.files_of(), &entry)?;
        Ok(data.map(|data| doc_state(&data)))
    }

    /// What the canvas of `shown` shows, for its page and for `aereCanvas.load`: `{"files": {name: page}, "design": text, …}`. `None`: it is
    /// gone.
    pub fn canvas_state(&self, shown: &Shown) -> Result<Option<Value>, Problem> {
        let files = files_of(&self.db, shown.artifact, shown.files_of())?;
        Ok(files
            .contains_key(DESIGN_FILE)
            .then(|| shown.state_of(&files, DESIGN_FILE)))
    }
}

/// The file that the path of an address names.
fn file_in(path: &str) -> Option<String> {
    let path = path.split('?').next()?.strip_prefix('/')?;
    let name = percent_decode_str(path).decode_utf8().ok()?;
    let is_own = OWN.contains(&&*name);
    (is_own || is_safe_name(&name)).then(|| name.into_owned())
}

/// Nothing that a view shows or runs.
const OTHER: &str = "application/octet-stream";

pub(crate) fn mime(file: &str) -> &'static str {
    match extension(file).as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "md" | "mmd" | "txt" => "text/plain",
        _ => OTHER,
    }
}

/// Where a leading doctype (after spaces and comments) ends. 0: there is none. Comments end where the HTML parser ends them (`<!-->` is a
/// whole one), so nothing that the page holds is ever taken for part of a comment. One pass.
fn doctype_end(html: &[u8]) -> usize {
    let mut at = 0;
    loop {
        while matches!(html.get(at), Some(b' ' | b'\t' | b'\n' | 0x0C | b'\r')) {
            at += 1;
        }
        if starts(html, at, "<!--") {
            let mut end = at + 2;
            while end < html.len()
                && !starts(html, end, "-->")
                && (end < at + 4 || !starts(html, end, "--!>"))
            {
                end += 1;
            }
            if end >= html.len() {
                return 0;
            }
            at = end + if starts(html, end, "-->") { 3 } else { 4 };
        } else if starts(html, at, "<!doctype") {
            return html[at..]
                .iter()
                .position(|byte| *byte == b'>')
                .map_or(0, |end| at + end + 1);
        } else {
            return 0;
        }
    }
}

/// The policy's sites once more as WebKit's content rules, which hold also where a policy has no say: all of the web is blocked but for the
/// libraries. For [`Origin::Scheme`].
pub fn webkit_rules() -> String {
    let blocked = ["^https?:", "^wss?:"].map(|site| {
        format!(r#"{{"trigger":{{"url-filter":"{site}"}},"action":{{"type":"block"}}}}"#)
    });
    let open = LIBRARIES.map(|site| {
        let site = site.replace('.', r"\\.");
        format!(r#"{{"trigger":{{"url-filter":"^https://{site}/"}},"action":{{"type":"ignore-previous-rules"}}}}"#)
    });
    format!("[{},{}]", blocked.join(","), open.join(","))
}

/// A script that the host runs in every frame before any of the page's own: a policy says nothing about these ways to another machine.
pub fn guard_script() -> &'static str {
    "for (const name of Object.getOwnPropertyNames(window)) {\n  \
       if (/^(webkit|moz)?RTC|^WebTransport/.test(name)) { try { delete window[name] } catch {} }\n\
     }\n"
}

/// The world that [`eyes_script`] runs in, apart from the page's own scripts.
pub const EYES_WORLD: &str = "aere-artifact";
/// The function that the host gives that world, and no other, before the script runs. It is called with one text, the JSON of
/// `{"clicked": address}` (the person clicked a link: see [`opens_outside`]), `{"goes": address}` (something that leads to another frame of
/// its design: see [`Shown::played`]) or `{"error": text}` (the page couldn't load something).
pub const EYES_TELL: &str = "aereTell";

/// Aere's eyes on a page, for a host that shows it in Chrome: runs in the view's own document (no frame of it) in [`EYES_WORLD`], before
/// anything of the page's. The host then calls, with points in the view:
///
/// - `aereEyes.at(x, y)` and `aereEyes.between(x, y, toX, toY)`: what is there, for [`crate::Anchor::from_page`], with `view`, a box
///   `[x, y, width, height]`, and for words `lines`, a list of those. `null`: there are no words between the two.
/// - `aereEyes.places(pins)`, each pin an [`crate::Anchor::for_page`]: a box or `null` for each.
///
/// What the page answers is an agent's all the same: a page can look like anything.
pub fn eyes_script() -> &'static str {
    include_str!("../assets/eyes.js")
}

/// The longest link that may leave the view.
const LINK_BYTES: usize = 8 * 1_024;

/// Whether a link may leave the view, once the person said so: to the web or to a mail address.
pub fn opens_outside(address: &str) -> bool {
    // (Or it could be shown as another one.)
    if address.len() > LINK_BYTES || address.chars().any(|c| is_unseen(c) || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = address.split_once(':') else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("mailto") {
        return true;
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let Some(rest) = rest.strip_prefix("//") else {
        return false;
    };
    let site = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    let host = site.rsplit('@').next().unwrap_or_default();
    !host.is_empty() && !host.starts_with(':')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(origin: Origin) -> Shown {
        Shown {
            artifact: Uuid::from_u128(0xAB),
            version: 3,
            kind: Kind::Page,
            entry: "index.html".into(),
            origin,
            played: None,
            now: None,
        }
    }

    const ID: &str = "00000000-0000-0000-0000-0000000000ab";

    #[test]
    fn a_view_asks_only_for_its_own_versions_files() {
        for (origin, own) in [
            (Origin::Scheme, format!("aere-artifact://{ID}-v3")),
            (Origin::Web, format!("https://{ID}-v3.invalid")),
        ] {
            let shown = shown(origin);
            assert_eq!(shown.origin(), own);
            let file = |path: &str| match shown.asked(&format!("{own}{path}")) {
                Asked::File(file) => Some(file),
                Asked::Nothing => None,
                other => panic!("{other:?}"),
            };
            assert_eq!(file("/index.html").as_deref(), Some("index.html"));
            assert_eq!(
                file("/a%20b/%C3%BC.png?x=/../y#z").as_deref(),
                Some("a b/ü.png")
            );
            assert_eq!(file("/a%2Fb.png").as_deref(), Some("a/b.png"));
            assert_eq!(file("/.aere-view.js").as_deref(), Some(SCRIPT_FILE));
            for nothing in [
                "",
                "/",
                "?x",
                "/../x",
                "/a/../../x",
                "/%2e%2e/x",
                "/a/%2e%2e%2fx",
                "//x",
                "//etc/passwd",
                "/%2Fetc/passwd",
                "/a\\b",
                "/..%5cx",
                "/%00",
                "/a%0Ab",
                "/%FF",
                "/.env",
                "/a/.aere-view.html",
                "/%252e%252e/x%00",
            ] {
                assert_eq!(file(nothing), None, "{nothing}");
            }
            // Not decoded twice.
            assert_eq!(file("/%252e%252e").as_deref(), Some("%2e%2e"));
        }
    }

    #[test]
    fn every_other_address_is_a_library_or_nothing() {
        for origin in [Origin::Scheme, Origin::Web] {
            let shown = shown(origin);
            for library in [
                "https://unpkg.com/x.js",
                "HTTPS://CDN.jsdelivr.net/npm/a",
                "https://fonts.gstatic.com/?x",
            ] {
                assert_eq!(shown.asked(library), Asked::Library, "{library}");
            }
            for elsewhere in [
                "https://example.com/",
                "http://unpkg.com/x.js",
                "https://unpkg.com",
                "https://unpkg.com:444/x",
                "https://unpkg.com@evil.test/x",
                "https://evil@unpkg.com/x",
                "https://unpkg.com.evil.test/x",
                "https://evil.test/unpkg.com/",
                "https://unpkg.com\\@evil.test/",
                "wss://unpkg.com/",
                "file:///etc/passwd",
                "data:text/html,x",
                "blob:https://x/1",
                "about:blank",
                "javascript:x()",
                "",
                "x",
                "://",
                "ftp://unpkg.com/x",
                "http://127.0.0.1/",
                "http://169.254.169.254/",
                "https://localhost/",
            ] {
                assert_eq!(shown.asked(elsewhere), Asked::Elsewhere, "{elsewhere}");
            }
        }
        // Another version, another artifact, and the other way to reach this one.
        let other = "00000000-0000-0000-0000-0000000000ac";
        for address in [
            format!("aere-artifact://{ID}-v2/index.html"),
            format!("aere-artifact://{ID}-v33/index.html"),
            format!("aere-artifact://{other}-v3/index.html"),
            format!("aere-artifact://{ID}-v3.invalid/index.html"),
        ] {
            assert_eq!(
                shown(Origin::Scheme).asked(&address),
                Asked::Nothing,
                "{address}"
            );
            assert_eq!(shown(Origin::Web).asked(&address), Asked::Elsewhere);
        }
        for address in [
            format!("https://{ID}-v2.invalid/index.html"),
            format!("https://{ID}-v3/index.html"),
            format!("http://{ID}-v3.invalid/index.html"),
            format!("https://{ID}-v3.invalid:8443/index.html"),
        ] {
            assert_eq!(
                shown(Origin::Web).asked(&address),
                Asked::Elsewhere,
                "{address}"
            );
            assert_eq!(shown(Origin::Scheme).asked(&address), Asked::Elsewhere);
        }
        assert_eq!(
            shown(Origin::Scheme).asked(KIT_ADDRESS),
            Asked::File(KIT_FILE.into())
        );
        assert_eq!(
            shown(Origin::Scheme).asked("aere-artifact://kit/index.html"),
            Asked::Nothing
        );
    }

    /// Aere wrote all that a document's page has: it needs nobody's styles or fonts.
    #[test]
    fn a_documents_page_reaches_nothing() {
        for origin in [Origin::Scheme, Origin::Web] {
            let mut shown = shown(origin);
            shown.kind = Kind::Doc;
            // (Its own scripts are there by their whole address.)
            let policy = shown.policy().replace(&shown.origin(), "own");
            assert!(!policy.contains("http"), "{policy}");
            assert!(
                policy.contains("style-src 'self' 'unsafe-inline'"),
                "{policy}"
            );
            assert!(policy.contains("font-src 'self' data:;"), "{policy}");
            for site in LIBRARIES {
                let asked = shown.asked(&format!("https://{site}/npm/a.css"));
                assert_eq!(asked, Asked::Elsewhere, "{site}");
            }
        }
    }

    #[test]
    fn the_policy_leaves_no_way_out() {
        let scheme = shown(Origin::Scheme).policy();
        assert_eq!(
            scheme,
            "default-src 'none'; script-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net https://unpkg.com https://cdnjs.cloudflare.com; \
             style-src 'self' 'unsafe-inline' https://fonts.googleapis.com https://cdn.jsdelivr.net aere-artifact://kit; \
             font-src 'self' data: https://fonts.gstatic.com; img-src 'self' data: blob:; media-src 'self' data: blob:; \
             connect-src 'none'; worker-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'"
        );
        let web = shown(Origin::Web).policy();
        assert_eq!(
            web,
            scheme.replace(" aere-artifact://kit", "")
                + "; sandbox allow-scripts allow-same-origin allow-forms"
        );
        // Every site it names is one of the libraries, which are all that is answered with `Library`.
        for policy in [scheme, web] {
            assert!(
                !policy.contains('"') && !policy.contains('*') && !policy.contains("unsafe-eval")
            );
            for site in policy
                .split([' ', ';'])
                .filter_map(|word| word.strip_prefix("https://"))
            {
                assert!(LIBRARIES.contains(&site), "{site}");
            }
        }
    }

    #[test]
    fn webkits_rules_leave_only_the_libraries() {
        let rules: serde_json::Value = serde_json::from_str(&webkit_rules()).unwrap();
        let rules: Vec<(&str, &str)> = rules
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| {
                (
                    rule["trigger"]["url-filter"].as_str().unwrap(),
                    rule["action"]["type"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(rules[..2], [("^https?:", "block"), ("^wss?:", "block")]);
        assert_eq!(
            rules[2],
            (r"^https://cdn\.jsdelivr\.net/", "ignore-previous-rules")
        );
        assert_eq!(rules.len(), 2 + LIBRARIES.len());
    }

    #[test]
    fn a_saved_page_has_its_policy_in_it() {
        let page = "\u{FEFF}<!doctype html><html><script>a()</script><p>caf\u{e9}";
        let wide: Vec<u8> = page.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for (name, page) in [("a/B.HTM", page.as_bytes()), ("a.ehtml", &wide)] {
            let page = for_browsers(name, page).unwrap().into_owned();
            let page = String::from_utf8(page).unwrap();
            let held =
                page.strip_prefix("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=");
            let held = held.unwrap_or_else(|| panic!("{page}"));
            let (policy, rest) = held.split_once('>').unwrap();
            assert!(policy.contains("connect-src 'none'") && !policy.contains("aere-artifact"));
            assert_eq!(rest, "<html><script>a()</script><p>caf\u{e9}");
        }
    }

    #[test]
    fn what_a_browser_may_take_for_a_page_is_saved_as_text() {
        let stays = |name: &str, data: &[u8]| {
            let kept = for_browsers(name, data);
            assert!(kept.as_deref().is_none_or(|kept| kept == data), "{name}");
            kept.is_some()
        };
        for name in ["a.xhtml", "a.XML", "a.xsd", "a.svgz", "a"] {
            for data in [
                &b"<a/>"[..],
                b"\n <a/>",
                b"\xEF\xBB\xBF<a/>",
                b"\xEF\xBB\xBF<a>\xE9</a>",
                b"\xFF\xFE<\0a\0",
                b"\0<\0a",
            ] {
                assert!(!stays(name, data), "{name}: {data:?}");
            }
        }
        for (name, data) in [
            ("a.js", &b"<script>"[..]),
            ("a.txt", b"<script>"),
            ("a.json", b"{}"),
            ("a.csv", b"a,b"),
            ("a.pdf", b"%PDF-1.7 http://www.w3.org/1999/xhtml <script>"),
            ("a.svgz", b"\x1F\x8B"),
            ("a.bin", b""),
        ] {
            assert!(stays(name, data), "{name}");
        }
    }

    #[test]
    fn the_policy_comes_before_anything_the_page_holds() {
        let shown = shown(Origin::Scheme);
        let served = |html: &str| {
            String::from_utf8(shown.with_policy(&shown.with_kit(html.as_bytes()), "")).unwrap()
        };
        let meta = format!(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
            shown.page_policy()
        );
        for (before, after) in [
            ("", "<script>a()</script>"),
            ("", "<html><head><title>x</title></head></html>"),
            ("", "<header><head>"),
            ("<!doctype html>", "<html><head></head></html>"),
            (" \n<!DOCTYPE HTML PUBLIC \"x\">", "<p>"),
            ("<!-- a --><!doctype html>", "<p>"),
            ("<!--><!doctype html>", "<p>"),
            ("<!---><!doctype html>", "<p>"),
            ("<!-- a --!><!doctype html>", "<p>"),
            ("<!-- <!doctype html> --><!doctype html>", "<p>"),
            ("", "<!--><script>a()</script><!-- --><!doctype html>"),
            ("", "<!-- a --!><script>a()</script><!-- --><!doctype html>"),
            ("", "<!-- never closed <!doctype html>"),
            ("", "<!doctype html"),
            ("", "x<!doctype html>"),
            ("", "\u{A0}<!doctype html>"),
            ("", ""),
        ] {
            assert_eq!(
                served(&format!("{before}{after}")),
                format!("{before}{meta}{after}")
            );
        }
        assert_eq!(
            served("\u{FEFF}<!doctype html><p>"),
            format!("<!doctype html>{meta}<p>")
        );
        let latin = shown.with_policy(b"<!doctype html><p>caf\xE9</p>", "");
        assert!(latin.starts_with(format!("<!doctype html>{meta}<p>caf").as_bytes()));
        for piece in ["<!-- a -->", "<!--", "<!-- ", " ", "<!-->", "<!---"] {
            assert!(
                shown
                    .with_policy(piece.repeat(1_000_000).as_bytes(), "")
                    .len()
                    > 1_000_000,
                "and it is quick"
            );
        }
    }

    #[test]
    fn marks_of_wide_text_are_known() {
        for mark in [
            &b"\xFF\xFE"[..],
            b"\xFE\xFF",
            b"\0\0\xFE\xFF",
            b"\xFF\xFE\0\0",
        ] {
            assert!(is_wide(&[mark, b"x"].concat()));
        }
        assert!(!is_wide(b"\xEF\xBB\xBF<"));
        assert!(!is_wide(b"\xFF"));
    }

    #[test]
    fn the_kit_is_where_a_page_can_reach_it() {
        let page = format!("<link href='{KIT_ADDRESS}'><link href='{KIT_ADDRESS}'>é");
        assert_eq!(
            shown(Origin::Scheme).with_kit(page.as_bytes()),
            page.as_bytes()
        );
        assert_eq!(
            *shown(Origin::Web).with_kit(page.as_bytes()),
            *"<link href='/.aere-kit.css'><link href='/.aere-kit.css'>é".as_bytes()
        );
        assert_eq!(
            *shown(Origin::Web).with_kit(KIT_ADDRESS.as_bytes()),
            *b"/.aere-kit.css"
        );
        assert_eq!(*shown(Origin::Web).with_kit(b""), *b"");
    }

    #[test]
    fn a_view_goes_nowhere_else() {
        for origin in [Origin::Scheme, Origin::Web] {
            let page = shown(origin);
            let own = page.address();
            assert!(own.ends_with("/index.html"));
            assert!(page.may_go_to(&own) && page.may_go_to(&format!("{own}#a#b")));
            for other in [
                "",
                "https://x.test/",
                &format!("{own}?x"),
                &page.origin(),
                &format!("{}/other.html", page.origin()),
                "about:blank",
            ] {
                assert!(!page.may_go_to(other), "{other}");
            }
            let doc = Shown {
                kind: Kind::Doc,
                entry: "doc.md".into(),
                ..page
            };
            assert!(doc.address().ends_with("/.aere-view.html"));
        }
    }

    #[test]
    fn only_web_and_mail_links_leave() {
        for good in [
            "https://x.test",
            "HTTP://x.test/a?b#c",
            "mailto:a@x.test",
            "https://a@x.test:80/",
            "https://[::1]/",
        ] {
            assert!(opens_outside(good), "{good}");
        }
        for bad in [
            "",
            "x",
            "#a",
            "/a",
            "//x.test",
            "javascript:a()",
            "file:///a",
            "data:text/html,a",
            "aere://settings",
            "http:",
            "http://",
            "https:///a",
            "https://?a",
            "https://:80/",
            "https://a@/",
            "https:x.test",
            " https://x.test",
            "https://x.test/\na",
            "java\tscript:a()",
            "smb://x/y",
            "ssh://-oProxyCommand=x",
            "mailto:a\0b",
            "https://x.test/a b",
            "https://x.test/\u{202E}moc.knab",
            "https://x.test/\u{200B}",
        ] {
            assert!(!opens_outside(bad), "{bad:?}");
        }
        let long = |by: usize| format!("https://x.test/{}", "a".repeat(LINK_BYTES + by - 15));
        assert!(opens_outside(&long(0)) && !opens_outside(&long(1)));
    }

    #[test]
    fn a_policy_lets_no_worker_in() {
        // A service worker would answer the page's next load by itself, without a policy.
        for origin in [Origin::Scheme, Origin::Web] {
            assert!(shown(origin).policy().contains("; worker-src 'none';"));
            assert!(shown(origin).page_policy().contains("; worker-src 'none';"));
        }
    }

    #[test]
    fn a_file_is_what_its_name_says() {
        for (name, is) in [
            ("a.HTM", "text/html"),
            ("a.html", "text/html"),
            ("a.mjs", "text/javascript"),
            ("a.svg", "image/svg+xml"),
            ("a.html.txt", "text/plain"),
            ("html", "application/octet-stream"),
            ("a.xhtml", "application/octet-stream"),
            ("a.xml", "application/octet-stream"),
        ] {
            assert_eq!(mime(name), is, "{name}");
        }
    }

    #[test]
    fn the_guard_takes_what_no_policy_covers() {
        let script = guard_script();
        assert!(
            script.contains("/^(webkit|moz)?RTC|^WebTransport/")
                && script.contains("delete window[name]")
        );
    }

    #[test]
    fn a_design_is_shown_on_its_canvas_and_played() {
        let folder = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&folder.path().join("a.db")).unwrap();
        let by = crate::artifacts::Maker {
            place: crate::artifacts::Place::Chats,
            chat: Uuid::from_u128(1),
            label: "chat".into(),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: None,
        };
        let page = format!("<!doctype html><link href='{KIT_ADDRESS}'></script><p>Hi");
        let design = r#"{"frames": [{"file": "a.html"}, {"file": "in/b.html"}], "dials": [{"id": "round", "kind": "range", "value": 4}]}"#;
        let files = [
            ("design.json", design),
            ("a.html", &page),
            ("in/b.html", "<p>B"),
            ("one.css", "a{}"),
        ];
        let files = files.map(|(name, data)| (name.to_owned(), data.as_bytes().to_vec()));
        let payload = crate::Payload::design(files.into(), Kind::Design, false).unwrap();
        let id = Uuid::from_u128(2);
        all.create(id, "Shop", "", &payload, &by, 1).unwrap();
        let shown = all.show(id, 1, Origin::Web).unwrap().unwrap();
        assert!(shown.is_canvas() && !shown.is_page());
        let get = |shown: &Shown, address: &str| match all.answer(shown, "GET", address).unwrap() {
            Answer::Response(found) => {
                (found.status, String::from_utf8(found.body.into()).unwrap())
            }
            other => panic!("{other:?}"),
        };
        let (_, html) = get(&shown, &shown.address());
        assert!(html.starts_with("<!doctype html><meta http-equiv=\"Content-Security-Policy\""));
        assert_eq!(html.matches("</script>").count(), 2, "{html}");
        let state = html.split("id=\"aere-state\">").nth(1).unwrap();
        let state: Value = serde_json::from_str(state.split("</script>").next().unwrap()).unwrap();
        assert_eq!(Some(&state), all.canvas_state(&shown).unwrap().as_ref());
        let there = state["files"]["a.html"].as_str().unwrap();
        assert!(there.contains("'/.aere-kit.css'"), "{there}");
        assert_eq!(shown.from_canvas(there), page);
        assert!(state["files"].get("one.css").is_none());
        for file in [CANVAS_FILE, CANVAS_STYLE_FILE, KIT_FILE] {
            assert_eq!(get(&shown, &format!("{}/{file}", shown.origin())).0, 200);
        }
        // Its canvas goes nowhere; played, one frame leads to another, and to nothing else.
        let at = |file: &str| format!("{}/{file}", shown.origin());
        assert!(!shown.may_go_to(&at("a.html")));
        assert!(shown.clone().playing("one.css").is_none());
        let played = shown.clone().playing("a.html").unwrap();
        assert!(played.is_page() && !played.is_canvas());
        assert_eq!(played.address(), at("a.html"));
        assert_eq!(
            played.played(&at("in/b.html#top")).as_deref(),
            Some("in/b.html")
        );
        for file in ["one.css", VIEW_FILE, "../a.html", ".x.html"] {
            assert!(!played.may_go_to(&at(file)), "{file}");
        }
        assert!(!played.may_go_to("https://unpkg.com/a.html"));
        let (_, html) = get(&played, &played.address());
        let dials = "<style data-aere-own>:root:root:root{--round:4}</style>";
        assert!(
            html.contains(&format!("\">{dials}<link href='/.aere-kit.css'>")),
            "{html}"
        );
        // Outside Aere: the pages as the dials stand, and nothing of Aere's own.
        let saved = payload.for_browsers();
        assert!(!saved.files().contains_key("design.json"));
        assert!(String::from_utf8_lossy(&saved.files()["in/b.html"]).contains(dials));
    }

    #[test]
    fn on_a_document_only_aeres_scripts_run() {
        let folder = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&folder.path().join("a.db")).unwrap();
        let by = crate::Maker {
            place: crate::Place::Chats,
            chat: Uuid::from_u128(1),
            label: "chat".into(),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: None,
        };
        let payload = crate::Payload::from_content("# Plan\n\n</script>", Kind::Doc).unwrap();
        let id = Uuid::from_u128(2);
        all.create(id, "Plan", "", &payload, &by, 1).unwrap();
        let shown = all.show(id, 1, Origin::Web).unwrap().unwrap();
        assert!(shown.is_typed_in() && !shown.is_canvas() && !shown.is_page());
        let policy = shown.policy();
        let scripts = policy
            .split("; ")
            .find(|rule| rule.starts_with("script-src"));
        let origin = shown.origin();
        assert_eq!(
            scripts,
            Some(&*format!(
                "script-src {origin}/.aere-view.js {origin}/.aere-mermaid.js {origin}/.aere-doc.js"
            ))
        );
        let Answer::Response(page) = all.answer(&shown, "GET", &shown.address()).unwrap() else {
            panic!()
        };
        let html = String::from_utf8(page.body.into()).unwrap();
        assert!(
            html.contains("<h1 data-at=\"0-1\" id=\"plan\">Plan</h1>"),
            "{html}"
        );
        let state = html.split("id=\"aere-state\">").nth(1).unwrap();
        let state: Value = serde_json::from_str(state.split("</script>").next().unwrap()).unwrap();
        assert_eq!(state["design"], "# Plan\n\n</script>");
        assert_eq!(state["file"], "doc.md");
        // The same page, with what is stored now: also under another name.
        let files = [("plan.md".to_owned(), b"# Next".to_vec())].into();
        let next = crate::Payload::checked(Kind::Doc, "plan.md".into(), files).unwrap();
        let change = crate::Change {
            payload: Some(&next),
            ..Default::default()
        };
        all.update(id, &change, &by, 2).unwrap();
        let now = shown.with_files_of(2);
        let state = all.doc_state(&now).unwrap().unwrap();
        assert_eq!(
            (&state["design"], &state["canEdit"]),
            (&"# Next".into(), &true.into())
        );
        let Answer::Response(page) = all.answer(&now, "GET", &now.address()).unwrap() else {
            panic!()
        };
        assert!(String::from_utf8_lossy(&page.body).contains(">Next</h1>"));
    }

    #[test]
    fn a_video_view_serves_with_strict_policy_and_video_mime() {
        let folder = tempfile::tempdir().unwrap();
        let mut all = Artifacts::open(&folder.path().join("a.db")).unwrap();
        let by = crate::Maker {
            place: crate::Place::Chats,
            chat: Uuid::from_u128(1),
            label: "chat".into(),
            agent: "claude".into(),
            earlier: vec![],
            turn_ms: None,
        };
        let bytes = crate::video::test_fixtures::mov();
        let total = bytes.len() as u64;
        let payload = crate::Payload::single(Kind::Video, "video.mov", bytes.clone()).unwrap();
        let id = Uuid::from_u128(9);
        all.create(id, "Clip", "", &payload, &by, 1).unwrap();
        for origin in [Origin::Web, Origin::Scheme] {
            let shown = all.show(id, 1, origin).unwrap().unwrap();
            let Answer::Response(page) = all.answer(&shown, "GET", &shown.address()).unwrap()
            else {
                panic!("expected view response")
            };
            let html = String::from_utf8(page.body.into()).unwrap();
            assert!(html.contains("<video class=\"video\""), "{html}");
            assert!(html.contains("src=\"video.mov\""), "{html}");
            assert_eq!(
                all.answer(&shown, "GET", "https://cdn.jsdelivr.net/npm/a.js")
                    .unwrap(),
                Answer::Refused
            );
            let clip_url = format!("{}/video.mov", shown.origin());
            // Full GET advertises Accept-Ranges: bytes.
            let Answer::Response(full) = all.answer(&shown, "GET", &clip_url).unwrap() else {
                panic!("expected GET response")
            };
            assert_eq!(full.status, 200);
            assert_eq!(full.body.as_ref(), bytes.as_slice());
            assert!(
                full.headers
                    .iter()
                    .any(|(k, v)| *k == "Accept-Ranges" && v == "bytes")
            );
            // Bounded Range: bytes=0-15 -> 206 Partial Content.
            let Answer::Response(partial) = all
                .answer_range(&shown, "GET", &clip_url, Some("bytes=0-15"))
                .unwrap()
            else {
                panic!("expected 206 response")
            };
            assert_eq!(partial.status, 206);
            assert_eq!(partial.body.as_ref(), &bytes[..16]);
            assert!(
                partial
                    .headers
                    .iter()
                    .any(|(k, v)| *k == "Content-Range" && v == &format!("bytes 0-15/{total}"))
            );
            assert!(
                partial
                    .headers
                    .iter()
                    .any(|(k, v)| *k == "Content-Type" && v == "video/quicktime")
            );
            // Open-ended and suffix ranges.
            let Answer::Response(tail) = all
                .answer_range(&shown, "GET", &clip_url, Some("bytes=16-"))
                .unwrap()
            else {
                panic!("expected open-ended 206")
            };
            assert_eq!(tail.status, 206);
            assert_eq!(tail.body.as_ref(), &bytes[16..]);
            let Answer::Response(suffix) = all
                .answer_range(&shown, "GET", &clip_url, Some("bytes=-8"))
                .unwrap()
            else {
                panic!("expected suffix 206")
            };
            assert_eq!(suffix.status, 206);
            assert_eq!(suffix.body.as_ref(), &bytes[bytes.len() - 8..]);
            // Unsatisfiable range -> 416.
            let Answer::Response(bad) = all
                .answer_range(&shown, "GET", &clip_url, Some("bytes=99999-"))
                .unwrap()
            else {
                panic!("expected 416 response")
            };
            assert_eq!(bad.status, 416);
            assert!(bad.body.is_empty());
            assert!(
                bad.headers
                    .iter()
                    .any(|(k, v)| *k == "Content-Range" && v == &format!("bytes */{total}"))
            );
            // Direct served_part bounded slice.
            let slice = all
                .served_part(&shown, "video.mov", 8, 12)
                .unwrap()
                .unwrap();
            assert_eq!(
                (slice.mime, slice.total, slice.data.as_ref()),
                ("video/quicktime", total, &bytes[8..20])
            );
        }
        assert_eq!(mime("video.mp4"), "video/mp4");
        assert_eq!(mime("video.mov"), "video/quicktime");
        assert_eq!(mime("video.webm"), "video/webm");
    }
}
