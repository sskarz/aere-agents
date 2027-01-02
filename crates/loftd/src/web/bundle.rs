// Changed for Aere Agents.
//! The web client's files (`cargo xtask web` → `target/web`, or the app
//! bundle's copy), served from a list made by reading the folder.
//!
//! A request path is only ever compared with that list: it is never joined
//! onto a directory, so there is nothing for `..` or an encoded slash to
//! escape from. Symlinks and odd names in the folder are left out of the
//! list altogether.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Files served before a browser has signed in: the page shell and what the
/// pairing screen needs. Everything else in the bundle (the app itself)
/// needs a session.
const PUBLIC: &[&str] = &[
    "index.html",
    "boot.js",
    "app.css",
    "favicon.svg",
    "favicon.ico",
    "icon.png",
    "manifest.webmanifest",
];

const MAX_FILES: usize = 512;
const MAX_DEPTH: usize = 3;
/// Largest decoded size of a single `.br`-only web asset (guard against
/// corrupt or hostile files in `$AERE_AGENTS_WEB_DIR`).
pub(crate) const MAX_DECODED_ASSET_BYTES: u64 = 256 * 1024 * 1024;
/// Largest `.br.size` sidecar file we read (ASCII u64 + newline).
const MAX_SIZE_SIDECAR_BYTES: u64 = 32;
/// Maximum concurrent on-the-fly Brotli fallback decoders across the daemon,
/// bounding aggregate decoder memory and blocking worker usage.
pub(crate) const MAX_BROTLI_DECODERS: usize = 4;
/// How long a listing is trusted before the folder is read again (a
/// rebuild replaces the files).
const LISTING_TTL: Duration = Duration::from_secs(2);

/// Shown at `/` when the bundle hasn't been built or installed.
pub(crate) const MISSING_PAGE: &str = "<!doctype html>\n<html lang=\"en\"><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Aere Agents</title>\
<body><h1>Aere Agents</h1><p>The web client isn't installed here. Build it with \
<code>cargo xtask web</code>, then reload.</p></body></html>\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileInfo {
    pub path: PathBuf,
    pub len: u64,
    pub modified_ms: u128,
}

impl FileInfo {
    fn etag(&self, suffix: &str) -> String {
        format!("\"{:x}-{:x}{suffix}\"", self.len, self.modified_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AssetBody {
    /// An uncompressed file on disk, with optional pre-compressed siblings.
    Plain {
        file: FileInfo,
        /// A gzip copy (`<name>.gz`) next to it, for browsers that accept one.
        gzip: Option<FileInfo>,
        /// A brotli copy (`<name>.br`), smaller still: preferred when accepted.
        brotli: Option<FileInfo>,
    },
    /// Only `<name>.br` is on disk (release bundles drop the uncompressed and
    /// `.gz` copies to save ~51 MiB). Served as-is when `br` is accepted and
    /// decompressed on the fly otherwise.
    BrotliOnly {
        file: FileInfo,
        /// Precomputed decoded byte count from `<name>.br.size`, when present.
        decoded_len: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asset {
    pub body: AssetBody,
    pub content_type: &'static str,
    pub public: bool,
}

/// Parsed `Accept-Encoding` preferences (RFC 9110 §12.5.3) as integer
/// thousandths (`0..=1000`, where `0` is explicitly forbidden).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AcceptEncoding {
    br: u16,
    gzip: u16,
    identity: u16,
}

impl AcceptEncoding {
    /// Parse zero or more `Accept-Encoding` header values.
    pub(crate) fn parse<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut saw_header = false;
        let mut br: Option<u16> = None;
        let mut gzip: Option<u16> = None;
        let mut identity: Option<u16> = None;
        let mut wildcard: Option<u16> = None;

        for header in values {
            saw_header = true;
            for item in header.split(',') {
                let item = item.trim();
                if item.is_empty() {
                    continue;
                }
                let mut parts = item.split(';');
                let coding = parts.next().unwrap_or("").trim();
                let mut q = Some(1000u16);
                for param in parts {
                    let Some((k, v)) = param.split_once('=') else {
                        continue;
                    };
                    if k.trim().eq_ignore_ascii_case("q") {
                        q = parse_qvalue(v.trim());
                    }
                }
                let Some(q) = q else {
                    continue;
                };
                let merge = |slot: &mut Option<u16>| {
                    *slot = Some(match (*slot, q) {
                        (Some(0), _) | (_, 0) => 0,
                        (Some(prev), q) => prev.max(q),
                        (None, q) => q,
                    });
                };
                if coding.eq_ignore_ascii_case("br") {
                    merge(&mut br);
                } else if coding.eq_ignore_ascii_case("gzip")
                    || coding.eq_ignore_ascii_case("x-gzip")
                {
                    merge(&mut gzip);
                } else if coding.eq_ignore_ascii_case("identity") {
                    merge(&mut identity);
                } else if coding == "*" {
                    merge(&mut wildcard);
                }
            }
        }

        if !saw_header {
            return Self {
                br: 0,
                gzip: 0,
                identity: 1000,
            };
        }
        Self {
            br: br.or(wildcard).unwrap_or(0),
            gzip: gzip.or(wildcard).unwrap_or(0),
            // RFC 9110 §12.5.3: identity remains acceptable unless explicitly
            // excluded by `identity;q=0` or `*;q=0`, at lowest preference.
            identity: identity.or(wildcard).unwrap_or(1),
        }
    }
}

/// Parse an RFC 9110 qvalue (`0`..=`1`, up to 3 decimal places) into `0..=1000`.
fn parse_qvalue(text: &str) -> Option<u16> {
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    if frac.len() > 3 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match whole {
        "1" => frac.bytes().all(|b| b == b'0').then_some(1000),
        "0" => {
            let mut val = 0u16;
            let mut mult = 100u16;
            for b in frac.bytes() {
                val += u16::from(b - b'0') * mult;
                mult /= 10;
            }
            Some(val)
        }
        _ => None,
    }
}

/// How the HTTP handler should deliver an [`Asset`] to a client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Stream a file directly from disk (optionally pre-encoded).
    File {
        path: PathBuf,
        content_len: u64,
        decoded_len: Option<u64>,
        encoding: Option<&'static str>,
        etag: String,
    },
    /// Stream on-the-fly Brotli decompression of a `.br`-only asset.
    DecompressBrotli {
        path: PathBuf,
        decoded_len: Option<u64>,
        etag: String,
    },
}

/// Result of negotiating an [`Asset`] against a client's `Accept-Encoding`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    Deliver(Delivery),
    NotAcceptable,
}

impl Delivery {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::File { path, .. } | Self::DecompressBrotli { path, .. } => path,
        }
    }

    pub(crate) fn decoded_len(&self) -> Option<u64> {
        match self {
            Self::File { decoded_len, .. } | Self::DecompressBrotli { decoded_len, .. } => {
                *decoded_len
            }
        }
    }

    pub(crate) fn encoding(&self) -> Option<&'static str> {
        match self {
            Self::File { encoding, .. } => *encoding,
            Self::DecompressBrotli { .. } => None,
        }
    }

    pub(crate) fn etag(&self) -> &str {
        match self {
            Self::File { etag, .. } | Self::DecompressBrotli { etag, .. } => etag,
        }
    }
}

impl Asset {
    /// Pick the highest-preference representation allowed by `accept`, with a
    /// representation-specific strong ETag.
    pub(crate) fn select(&self, accept: AcceptEncoding) -> Selection {
        // Tie-break order: br (2) > gzip (1) > identity (0).
        let mut best: Option<(u16, u8, Delivery)> = None;
        let mut consider = |q: u16, rank: u8, delivery: Delivery| {
            if q == 0 {
                return;
            }
            let replace = match &best {
                None => true,
                Some((best_q, best_rank, _)) => (q, rank) > (*best_q, *best_rank),
            };
            if replace {
                best = Some((q, rank, delivery));
            }
        };

        match &self.body {
            AssetBody::Plain { file, gzip, brotli } => {
                if let Some(br) = brotli {
                    consider(
                        accept.br,
                        2,
                        Delivery::File {
                            path: br.path.clone(),
                            content_len: br.len,
                            decoded_len: Some(file.len),
                            encoding: Some("br"),
                            etag: br.etag("-br"),
                        },
                    );
                }
                if let Some(gz) = gzip {
                    consider(
                        accept.gzip,
                        1,
                        Delivery::File {
                            path: gz.path.clone(),
                            content_len: gz.len,
                            decoded_len: Some(file.len),
                            encoding: Some("gzip"),
                            etag: gz.etag("-gz"),
                        },
                    );
                }
                consider(
                    accept.identity,
                    0,
                    Delivery::File {
                        path: file.path.clone(),
                        content_len: file.len,
                        decoded_len: Some(file.len),
                        encoding: None,
                        etag: file.etag(""),
                    },
                );
            }
            AssetBody::BrotliOnly { file, decoded_len } => {
                consider(
                    accept.br,
                    2,
                    Delivery::File {
                        path: file.path.clone(),
                        content_len: file.len,
                        decoded_len: *decoded_len,
                        encoding: Some("br"),
                        etag: file.etag("-br"),
                    },
                );
                consider(
                    accept.identity,
                    0,
                    Delivery::DecompressBrotli {
                        path: file.path.clone(),
                        decoded_len: *decoded_len,
                        etag: file.etag("-id"),
                    },
                );
            }
        }

        match best {
            Some((_, _, delivery)) => Selection::Deliver(delivery),
            None => Selection::NotAcceptable,
        }
    }
}

/// Weak comparison for `If-None-Match` (RFC 9110 §13.1.2).
pub(crate) fn if_none_match(header: &str, etag: &str) -> bool {
    fn strip_weak(tag: &str) -> &str {
        tag.strip_prefix("W/").unwrap_or(tag)
    }
    let current = strip_weak(etag);
    header.split(',').any(|candidate| {
        let candidate = candidate.trim();
        candidate == "*" || strip_weak(candidate) == current
    })
}

/// Decompress a `.br` file on a blocking thread into a bounded channel of 64 KiB
/// chunks while holding `permit` until the stream finishes or drops.
pub(crate) fn decode_brotli_channel(
    file: std::fs::File,
    permit: OwnedSemaphorePermit,
) -> tokio::sync::mpsc::Receiver<std::io::Result<bytes::Bytes>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(4);
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        let _permit = permit;
        let mut decoder = brotli_decompressor::Decompressor::new(file, 64 * 1024);
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            match decoder.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total = total.saturating_add(n as u64);
                    if total > MAX_DECODED_ASSET_BYTES {
                        let _ = tx.blocking_send(Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "decoded web asset exceeded size limit",
                        )));
                        break;
                    }
                    if tx
                        .blocking_send(Ok(bytes::Bytes::copy_from_slice(&buf[..n])))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });
    rx
}

type Listing = HashMap<String, Asset>;

pub(crate) struct Bundle {
    /// Where to look, in order; the first folder with an `index.html` wins.
    candidates: Vec<PathBuf>,
    cache: Mutex<Option<(Instant, Arc<Listing>)>>,
    brotli_slots: Arc<Semaphore>,
}

fn content_type(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1 {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl Bundle {
    /// The usual places: `$AERE_AGENTS_WEB_DIR` (or `$AGENTLOFT_WEB_DIR`), then next to the daemon
    /// (`web/`), a dev build's `target/web`, and the app bundle's
    /// `Resources/web`.
    pub(crate) fn locate() -> Self {
        let mut candidates = Vec::new();
        if let Some(dir) = loft_config::env_var("WEB_DIR") {
            candidates.push(PathBuf::from(dir));
        }
        if let Some(bin) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
        {
            candidates.push(bin.join("web"));
            candidates.push(bin.join("../web"));
            candidates.push(bin.join("../Resources/web"));
        }
        Self::at(candidates)
    }

    pub(crate) fn at(candidates: Vec<PathBuf>) -> Self {
        Self {
            candidates,
            cache: Mutex::new(None),
            brotli_slots: Arc::new(Semaphore::new(MAX_BROTLI_DECODERS)),
        }
    }

    /// Claim one slot for on-the-fly Brotli decompression, or `None` when the
    /// daemon is already at [`MAX_BROTLI_DECODERS`] concurrent fallback streams.
    pub(crate) fn try_acquire_decoder(&self) -> Option<OwnedSemaphorePermit> {
        self.brotli_slots.clone().try_acquire_owned().ok()
    }

    fn listing(&self) -> Arc<Listing> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, listing)) = cache.as_ref()
            && at.elapsed() < LISTING_TTL
        {
            return listing.clone();
        }
        let listing = Arc::new(
            self.candidates
                .iter()
                .find(|dir| dir.join("index.html").is_file())
                .map(|dir| scan(dir))
                .unwrap_or_default(),
        );
        *cache = Some((Instant::now(), listing.clone()));
        listing
    }

    /// The bundle is there (it has an `index.html`).
    pub(crate) fn found(&self) -> bool {
        self.listing().contains_key("index.html")
    }

    /// The file a URL path names, if the bundle has it. `/` is the page.
    pub(crate) fn get(&self, url_path: &str) -> Option<Asset> {
        let name = match url_path.strip_prefix('/')? {
            "" => "index.html",
            rest => rest,
        };
        self.listing().get(name).cloned()
    }
}

fn scan(root: &Path) -> Listing {
    let mut files: HashMap<String, FileInfo> = HashMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if files.len() >= MAX_FILES {
                break;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            // `symlink_metadata`: a link is neither a file nor a directory
            // here, so nothing outside the folder is ever listed.
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !plain_name(&name) {
                continue;
            }
            let rel = format!("{prefix}{name}");
            if meta.is_dir() {
                if depth + 1 < MAX_DEPTH {
                    stack.push((entry.path(), format!("{rel}/"), depth + 1));
                }
            } else if meta.is_file() {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.insert(
                    rel,
                    FileInfo {
                        path: entry.path(),
                        len: meta.len(),
                        modified_ms: modified_ms(modified),
                    },
                );
            }
        }
    }
    let mut listing = Listing::new();
    for (rel, info) in &files {
        let Some(content_type) = content_type(rel) else {
            continue;
        };
        let copy = |ext: &str| files.get(&format!("{rel}.{ext}")).cloned();
        listing.insert(
            rel.clone(),
            Asset {
                body: AssetBody::Plain {
                    file: info.clone(),
                    gzip: copy("gz"),
                    brotli: copy("br"),
                },
                content_type,
                public: PUBLIC.contains(&rel.as_str()),
            },
        );
    }
    // Release web bundles ship only `<name>.br` (plus optional `<name>.br.size`
    // with the decoded byte count) for large JS/WASM assets; expose them under
    // `<name>` while keeping `.br` and `.br.size` themselves unlisted (404).
    for (rel, info) in &files {
        let Some(base) = rel.strip_suffix(".br") else {
            continue;
        };
        if listing.contains_key(base) {
            continue;
        }
        let Some(content_type) = content_type(base) else {
            continue;
        };
        let decoded_len = files
            .get(&format!("{rel}.size"))
            .and_then(read_size_sidecar);
        listing.insert(
            base.to_owned(),
            Asset {
                body: AssetBody::BrotliOnly {
                    file: info.clone(),
                    decoded_len,
                },
                content_type,
                public: PUBLIC.contains(&base),
            },
        );
    }
    listing
}

fn read_size_sidecar(info: &FileInfo) -> Option<u64> {
    if info.len == 0 || info.len > MAX_SIZE_SIDECAR_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&info.path).ok()?;
    let size: u64 = text.trim().parse().ok()?;
    (size <= MAX_DECODED_ASSET_BYTES).then_some(size)
}

fn modified_ms(modified: SystemTime) -> u128 {
    modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle() -> (tempfile::TempDir, Bundle) {
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(web.join("fonts")).unwrap();
        for (name, body) in [
            ("index.html", "<!doctype html>"),
            ("boot.js", "//"),
            ("loft_web.js", "//"),
            ("loft_web_bg.wasm", "\0asm"),
            ("loft_web_bg.wasm.gz", "gz"),
            ("loft_web_bg.wasm.br", "b"),
            ("fonts/Inter-Regular.ttf", "ttf"),
            (".env", "SECRET=1"),
            ("notes.md", "unknown type"),
        ] {
            std::fs::write(web.join(name), body).unwrap();
        }
        std::fs::write(dir.path().join("secret.txt"), "hunter2").unwrap();
        let bundle = Bundle::at(vec![dir.path().join("missing"), web]);
        (dir, bundle)
    }

    #[test]
    fn serves_only_listed_files() {
        let (_dir, bundle) = bundle();
        assert!(bundle.found());
        assert_eq!(bundle.get("/").unwrap(), bundle.get("/index.html").unwrap());
        let wasm = bundle.get("/loft_web_bg.wasm").unwrap();
        assert_eq!(wasm.content_type, "application/wasm");
        assert!(!wasm.public, "the app needs a session");
        match &wasm.body {
            AssetBody::Plain { gzip, brotli, .. } => {
                assert_eq!(gzip.as_ref().map(|g| g.len), Some(2));
                assert_eq!(brotli.as_ref().map(|b| b.len), Some(1));
            }
            AssetBody::BrotliOnly { .. } => panic!("expected plain asset"),
        }
        assert!(bundle.get("/index.html").unwrap().public);
        assert!(bundle.get("/boot.js").unwrap().public);
        assert!(bundle.get("/fonts/Inter-Regular.ttf").is_some());
        // Hidden files, unknown types and compressed copies aren't served.
        for path in [
            "/.env",
            "/notes.md",
            "/loft_web_bg.wasm.gz",
            "/loft_web_bg.wasm.br",
            "/nope.js",
        ] {
            assert!(bundle.get(path).is_none(), "{path}");
        }
    }

    #[test]
    fn traversal_has_nothing_to_escape_from() {
        let (_dir, bundle) = bundle();
        for path in [
            "/../secret.txt",
            "/..%2fsecret.txt",
            "/%2e%2e/secret.txt",
            "/fonts/../../secret.txt",
            "//secret.txt",
            "/fonts/..\\..\\secret.txt",
            "secret.txt",
            "/index.html/",
            "/./index.html",
            "/index.html%00.js",
            "",
        ] {
            assert!(bundle.get(path).is_none(), "{path:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_in_the_folder_are_ignored() {
        let (dir, bundle) = bundle();
        let web = dir.path().join("web");
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), web.join("leak.txt")).unwrap();
        std::os::unix::fs::symlink(dir.path(), web.join("up")).unwrap();
        assert!(bundle.get("/leak.txt").is_none());
        assert!(bundle.get("/up/secret.txt").is_none());
    }

    #[test]
    fn a_missing_bundle_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = Bundle::at(vec![dir.path().join("nope")]);
        assert!(!bundle.found());
        assert!(bundle.get("/").is_none());
    }

    #[test]
    fn etag_follows_the_file_and_representation() {
        let (dir, bundle) = bundle();
        let plain = AcceptEncoding::parse(std::iter::empty());
        let Selection::Deliver(before) = bundle.get("/boot.js").unwrap().select(plain) else {
            panic!("expected delivery");
        };
        std::fs::write(dir.path().join("web/boot.js"), "// changed").unwrap();
        let fresh = Bundle::at(vec![dir.path().join("web")]);
        let Selection::Deliver(after) = fresh.get("/boot.js").unwrap().select(plain) else {
            panic!("expected delivery");
        };
        assert_ne!(after.etag(), before.etag());

        // Plain vs gzip vs br siblings have distinct strong ETags.
        let wasm = bundle.get("/loft_web_bg.wasm").unwrap();
        let Selection::Deliver(d_id) = wasm.select(AcceptEncoding::parse(["identity"])) else {
            panic!("expected identity");
        };
        let Selection::Deliver(d_gz) = wasm.select(AcceptEncoding::parse(["gzip"])) else {
            panic!("expected gzip");
        };
        let Selection::Deliver(d_br) = wasm.select(AcceptEncoding::parse(["br"])) else {
            panic!("expected br");
        };
        assert_ne!(d_id.etag(), d_gz.etag());
        assert_ne!(d_id.etag(), d_br.etag());
        assert_ne!(d_gz.etag(), d_br.etag());
    }

    #[test]
    fn accept_encoding_honors_qvalues_wildcards_and_exclusions() {
        let (_dir, bundle) = bundle();
        let wasm = bundle.get("/loft_web_bg.wasm").unwrap();
        let index = bundle.get("/index.html").unwrap();

        let Selection::Deliver(d) = wasm.select(AcceptEncoding::parse(["*"])) else {
            panic!("wildcard should pick br");
        };
        assert_eq!(d.encoding(), Some("br"));

        let Selection::Deliver(d) = wasm.select(AcceptEncoding::parse(["gzip;q=0.9, br;q=0.5"]))
        else {
            panic!("higher qvalue should win");
        };
        assert_eq!(d.encoding(), Some("gzip"));

        let Selection::Deliver(d) = wasm.select(AcceptEncoding::parse(["BR;q=0, GZIP"])) else {
            panic!("case-insensitive q=0 excludes br");
        };
        assert_eq!(d.encoding(), Some("gzip"));

        assert_eq!(
            index.select(AcceptEncoding::parse(["identity;q=0"])),
            Selection::NotAcceptable
        );
        assert_eq!(
            wasm.select(AcceptEncoding::parse(["*;q=0"])),
            Selection::NotAcceptable
        );

        // Explicit q=0 exclusion wins across duplicate codings in either order.
        for headers in [
            ["br;q=0", "br, gzip"],
            ["br, gzip", "br;q=0"],
            ["br;q=0, br;q=0.9, gzip", ""],
            ["br;q=0.9, br;q=0, gzip", ""],
        ] {
            let Selection::Deliver(d) = wasm.select(AcceptEncoding::parse(headers)) else {
                panic!("expected gzip fallback for {headers:?}");
            };
            assert_eq!(d.encoding(), Some("gzip"), "{headers:?}");
        }
        let Selection::Deliver(d) =
            wasm.select(AcceptEncoding::parse(["br;q=0.2", "br;q=0.8, gzip;q=0.5"]))
        else {
            panic!("positive duplicate codings should take max weight");
        };
        assert_eq!(d.encoding(), Some("br"));
        assert!(if_none_match("W/\"a-1-br\"", "\"a-1-br\""));
        assert!(if_none_match("*", "\"a-1-br\""));
        assert!(!if_none_match("\"a-1-id\"", "\"a-1-br\""));
    }

    #[test]
    fn brotli_only_assets_use_sidecar_size_and_distinct_etags() {
        // RFC 7932 uncompressed Brotli metablock encoding b"\0asm-only" (9 bytes).
        const BROTLI_WASM: &[u8] = &[
            0x80, 0x00, 0x10, 0x00, b'a', b's', b'm', b'-', b'o', b'n', b'l', b'y', 0x03,
        ];
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(web.join("loft_web_bg.wasm.br"), BROTLI_WASM).unwrap();
        std::fs::write(web.join("loft_web_bg.wasm.br.size"), "9\n").unwrap();
        std::fs::write(web.join("notes.md.br"), BROTLI_WASM).unwrap();
        std::fs::write(web.join(".hidden.js.br"), BROTLI_WASM).unwrap();
        let bundle = Bundle::at(vec![web]);

        let wasm = bundle.get("/loft_web_bg.wasm").unwrap();
        assert_eq!(wasm.content_type, "application/wasm");
        assert!(!wasm.public);
        let Selection::Deliver(br_delivery) = wasm.select(AcceptEncoding::parse(["gzip, br"]))
        else {
            panic!("expected br delivery");
        };
        assert_eq!(br_delivery.encoding(), Some("br"));
        assert_eq!(br_delivery.decoded_len(), Some(9));

        let Selection::Deliver(id_delivery) = wasm.select(AcceptEncoding::parse(["gzip"])) else {
            panic!("expected identity fallback");
        };
        assert_eq!(id_delivery.encoding(), None);
        assert_eq!(id_delivery.decoded_len(), Some(9));
        assert_ne!(br_delivery.etag(), id_delivery.etag());

        // `gzip` alone is unavailable for a `.br`-only asset, and `identity;q=0`
        // forbids falling back to identity.
        assert_eq!(
            wasm.select(AcceptEncoding::parse(["gzip, identity;q=0"])),
            Selection::NotAcceptable
        );

        // `.br`, `.br.size`, unknown base extensions, and hidden files stay unlisted.
        for path in [
            "/loft_web_bg.wasm.br",
            "/loft_web_bg.wasm.br.size",
            "/notes.md",
            "/.hidden.js",
        ] {
            assert!(bundle.get(path).is_none(), "{path}");
        }
    }

    #[tokio::test]
    async fn brotli_channel_decodes_on_the_fly() {
        // RFC 7932 uncompressed Brotli metablock encoding b"\0asm-only" (9 bytes).
        const BROTLI_WASM: &[u8] = &[
            0x80, 0x00, 0x10, 0x00, b'a', b's', b'm', b'-', b'o', b'n', b'l', b'y', 0x03,
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loft_web_bg.wasm.br");
        std::fs::write(&path, BROTLI_WASM).unwrap();
        let bundle = Bundle::at(vec![dir.path().to_path_buf()]);
        let permit = bundle.try_acquire_decoder().unwrap();
        let mut rx = decode_brotli_channel(std::fs::File::open(&path).unwrap(), permit);
        let mut out = Vec::new();
        while let Some(chunk) = rx.recv().await {
            out.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(out, b"\0asm-only");
    }
}
