//! What a page's requests get. Agent-made HTML is untrusted: a view shows one version of one artifact, on an origin of its own, and gets that
//! version's files, a few public libraries, and nothing else. The rules stand in the headers of every answer, in the page itself, and in what
//! is answered at all.

use std::borrow::Cow;

use percent_encoding::percent_decode_str;
use uuid::Uuid;

use crate::artifacts::{Look, file_of, name_of};
use crate::kit::notebook_css;
use crate::payload::{Kind, extension, is_safe_name, is_wide};
use crate::problem::Problem;
use crate::render::{encoded, view_html};
use crate::store::Artifacts;
use crate::svg::{alone, as_text, is_no_xml, may_run, starts, stripped};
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
enum Asked {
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

    /// Whether it is a page of the agent's own, and not Aere's view of something.
    pub fn is_page(&self) -> bool {
        self.kind == Kind::Page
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
        let file = if self.kind == Kind::Page {
            &self.entry
        } else {
            VIEW_FILE
        };
        format!("{}/{}", self.origin(), encoded(file))
    }

    /// Whether the view may go to `address`: only its own first load, and jumps inside that document. (Only the view itself, never a frame
    /// in it, and never as a download.)
    pub fn may_go_to(&self, address: &str) -> bool {
        address.split('#').next() == Some(self.address().as_str())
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
        policy_of("'self'", kit)
    }

    fn asked(&self, address: &str) -> Asked {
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
        {
            return Asked::Library;
        }
        Asked::Elsewhere
    }

    fn response(&self, status: u16, mime: &str, body: Cow<'static, [u8]>) -> Response {
        let is_text = mime.starts_with("text/") || mime == "image/svg+xml";
        let headers = vec![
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
        Response {
            status,
            headers,
            body,
        }
    }

    /// A page with the policy as its first element: right after a leading doctype, so that it keeps its layout mode, else at the very start.
    /// So the policy holds even where the header is lost. (Never looks for a `<head>`, which a comment could fake: the HTML parser opens the
    /// head for a leading `<meta>` by itself.) The bytes of the `<meta>` read the same in every encoding that a page can be shown in.
    fn with_policy(&self, html: &[u8]) -> Vec<u8> {
        // (The header says it is UTF-8.)
        let (before, after) = at_doctype(html);
        let meta = policy_meta(&self.page_policy());
        [before, meta.as_bytes(), &self.with_kit(after)].concat()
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
    format!(
        "default-src 'none'; \
         script-src {own} 'unsafe-inline' https://cdn.jsdelivr.net https://unpkg.com https://cdnjs.cloudflare.com; \
         style-src {own} 'unsafe-inline' https://fonts.googleapis.com https://cdn.jsdelivr.net{kit}; \
         font-src {own} data: https://fonts.gstatic.com; img-src {own} data: blob:; media-src {own} data: blob:; \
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

/// A file for a browser that opens it without Aere, from a disk: in a page stands the policy, and in a drawing or another page of XML is
/// nothing that runs. Any other file stays as it is.
///
/// Weaker than in a view: nobody keeps the page from going elsewhere, nor a drawing from loading a picture.
pub(crate) fn for_browsers(name: &str, data: Vec<u8>) -> Vec<u8> {
    match extension(name).as_str() {
        "html" | "htm" | "shtml" | "shtm" => {
            // (A mark of UTF-16 would overrule what the page says of itself.)
            let data = if is_wide(&data) {
                as_text(&data).into_bytes()
            } else {
                data
            };
            // No header says that it is UTF-8, and what a page says of it has to be near its start.
            let charset = b"<meta charset=\"utf-8\">";
            // (`file:`, should a browser not take the files beside the page for its own.)
            let meta = policy_meta(&policy_of("'self' file:", ""));
            let (before, after) = at_doctype(&data);
            [before, charset, meta.as_bytes(), after].concat()
        }
        "svg" => alone(&as_text(&data)),
        "xhtml" | "xht" | "xhtm" | "xml" | "xsl" | "xslt" | "rdf" | "rss" | "atom" | "mml" => {
            // (Mere data stays as it is.)
            let text = as_text(&data);
            if data.iter().any(is_no_xml) || may_run(&text) {
                alone(&text)
            } else {
                data
            }
        }
        _ => data,
    }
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
        }))
    }

    /// The answer to a request that the view of `shown` makes: the page's own, a script's or a frame's. `address` as the browser gives it.
    pub fn answer(&self, shown: &Shown, method: &str, address: &str) -> Result<Answer, Problem> {
        if method != "GET" {
            return Ok(Answer::Refused);
        }
        let file = match shown.asked(address) {
            Asked::File(file) => self.served(shown, &file)?,
            Asked::Nothing => None,
            Asked::Library => return Ok(Answer::Library),
            Asked::Elsewhere => return Ok(Answer::Refused),
        };
        Ok(Answer::Response(match file {
            Some((mime, body)) => shown.response(200, mime, body),
            None => shown.response(404, "text/plain", Cow::Borrowed(b"")),
        }))
    }

    /// The type and the bytes of `file` as a view gets it, made safe or written by Aere. For a view on another device, which asks by the
    /// file's name; what it shows gets the same headers there. `None`: there is no such file.
    pub fn served(&self, shown: &Shown, file: &str) -> Result<Option<Served>, Problem> {
        if self.look(shown.artifact)? == Look::Gone {
            return Ok(None);
        }
        let (id, version) = (shown.artifact, shown.version);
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
            MERMAID_FILE => Some((
                "text/javascript",
                Cow::Borrowed(include_bytes!("../assets/mermaid.min.js")),
            )),
            VIEW_FILE if shown.kind != Kind::Page => stored(&shown.entry)?.map(|data| {
                let html = view_html(shown.kind, &shown.entry, &data);
                ("text/html", shown.with_policy(html.as_bytes()).into())
            }),
            file if is_safe_name(file) => stored(file)?.map(|data| match mime(file) {
                // A mark of UTF-16 overrules the header, and the policy in the page would not be read.
                "text/html" if is_wide(&data) => ("text/plain", data.into()),
                "text/html" => ("text/html", shown.with_policy(&data).into()),
                "text/css" => ("text/css", shown.with_kit(&data).into_owned().into()),
                "image/svg+xml" => ("image/svg+xml", stripped(&data).into()),
                mime => (mime, data.into()),
            }),
            _ => None,
        })
    }
}

/// The file that the path of an address names.
fn file_in(path: &str) -> Option<String> {
    let path = path.split('?').next()?.strip_prefix('/')?;
    let name = percent_decode_str(path).decode_utf8().ok()?;
    let is_own = [VIEW_FILE, SCRIPT_FILE, MERMAID_FILE, KIT_FILE].contains(&&*name);
    (is_own || is_safe_name(&name)).then(|| name.into_owned())
}

fn mime(file: &str) -> &'static str {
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
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "md" | "mmd" | "txt" => "text/plain",
        _ => "application/octet-stream",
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
/// `{"clicked": address}` (the person clicked a link: see [`opens_outside`]) or `{"error": text}` (the page couldn't load something).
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
    fn a_saved_file_has_its_limits_with_it() {
        let saved =
            |name: &str, data: &[u8]| String::from_utf8(for_browsers(name, data.to_vec())).unwrap();
        let wide =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let page = "\u{FEFF}<!doctype html><html><script>a()</script><p>caf\u{e9}";
        for (name, page) in [("a/B.HTM", page.into()), ("a.shtml", wide(page))] {
            let page = saved(name, &page);
            let held =
                page.strip_prefix("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=");
            let held = held.unwrap_or_else(|| panic!("{page}"));
            let (policy, rest) = held.split_once('>').unwrap();
            assert!(policy.contains("connect-src 'none'") && !policy.contains("aere-artifact"));
            assert_eq!(rest, "<html><script>a()</script><p>caf\u{e9}");
        }
        assert_eq!(saved("a.js", b"<script>"), "<script>");
        assert_eq!(saved("a.svg", b""), "");

        let drawing = "<?xml version='1.0' encoding='ISO-8859-1'?><svg onload=\"a()\"><path d=\"M0 0\"/>\u{e9}</svg>";
        let kept = " <svg  ><path d=\"M0 0\"/>\u{e9}</svg>";
        assert_eq!(saved("a.svg", drawing.as_bytes()), kept);
        assert_eq!(saved("a.svg", &wide(&format!("\u{FEFF}{drawing}"))), kept);
        // (Of Latin-1 only the letters are lost.)
        assert_eq!(
            saved("a.svg", b"<svg>\xE9<g/></svg>"),
            "<svg>\u{FFFD}<g/></svg>"
        );
        // A browser that goes by what these say of themselves reads a script.
        for hidden in [
            "<scr\x1B(Bipt>a()</script>",
            "<s\0c\0r\0i\0p\0t\0>a()</script>",
        ] {
            let page = format!("<?xml version='1.0' encoding='ISO-2022-JP'?><svg>{hidden}</svg>");
            for name in ["a.svg", "a.xhtml", "a.xml"] {
                let saved = saved(name, page.as_bytes());
                assert!(!saved.contains(['\x1B', '\0']), "{saved:?}");
                assert!(
                    !saved.contains("2022") && !saved.contains("<script"),
                    "{saved:?}"
                );
            }
        }
        let page = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><script>a()</script></html>";
        assert!(!saved("a.XHT", page.as_bytes()).contains("a()"));
        let facts = "<?xml version=\"1.0\"?><list one=\"1\"><object>a</object></list>";
        assert_eq!(saved("a.xml", facts.as_bytes()), facts);
        let latin = b"<?xml version='1.0' encoding='ISO-8859-1'?><a>\xE9</a>";
        assert_eq!(for_browsers("a.xml", latin.to_vec()), latin);
    }

    #[test]
    fn the_policy_comes_before_anything_the_page_holds() {
        let shown = shown(Origin::Scheme);
        let served = |html: &str| String::from_utf8(shown.with_policy(html.as_bytes())).unwrap();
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
        let latin = shown.with_policy(b"<!doctype html><p>caf\xE9</p>");
        assert!(latin.starts_with(format!("<!doctype html>{meta}<p>caf").as_bytes()));
        for piece in ["<!-- a -->", "<!--", "<!-- ", " ", "<!-->", "<!---"] {
            assert!(
                shown.with_policy(piece.repeat(1_000_000).as_bytes()).len() > 1_000_000,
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
}
