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
pub(crate) enum AssetBody {
    /// An uncompressed file on disk, with optional pre-compressed siblings.
    Plain {
        path: PathBuf,
        len: u64,
        /// A gzip copy (`<name>.gz`) next to it, for browsers that accept one.
        gzip: Option<(PathBuf, u64)>,
        /// A brotli copy (`<name>.br`), smaller still: preferred when accepted.
        brotli: Option<(PathBuf, u64)>,
    },
    /// Only `<name>.br` is on disk (release bundles drop the uncompressed and
    /// `.gz` copies to save ~51 MiB). Served as-is when `br` is accepted and
    /// decompressed on the fly otherwise.
    BrotliOnly {
        path: PathBuf,
        compressed_len: u64,
        modified_ms: u128,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asset {
    pub body: AssetBody,
    pub content_type: &'static str,
    /// Changes when the file does.
    pub etag: String,
    pub public: bool,
}

/// How the HTTP handler should deliver an [`Asset`] to a client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Stream a file directly from disk (optionally pre-encoded).
    File {
        path: PathBuf,
        len: u64,
        encoding: Option<&'static str>,
    },
    /// Stream on-the-fly Brotli decompression of a `.br`-only asset.
    DecompressBrotli { path: PathBuf, decoded_len: u64 },
}

impl Delivery {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::File { path, .. } | Self::DecompressBrotli { path, .. } => path,
        }
    }

    pub(crate) fn content_len(&self) -> u64 {
        match self {
            Self::File { len, .. } => *len,
            Self::DecompressBrotli { decoded_len, .. } => *decoded_len,
        }
    }

    pub(crate) fn encoding(&self) -> Option<&'static str> {
        match self {
            Self::File { encoding, .. } => *encoding,
            Self::DecompressBrotli { .. } => None,
        }
    }
}

impl Asset {
    /// Pick the best on-disk copy (or on-the-fly decompression) for a client's
    /// `Accept-Encoding` preferences. Returns `None` only when a `.br`-only
    /// asset needs decompression and its decoded length could not be read.
    pub(crate) fn select(
        &self,
        accepts_br: bool,
        accepts_gzip: bool,
        decoded_len: Option<u64>,
    ) -> Option<Delivery> {
        match &self.body {
            AssetBody::Plain {
                path,
                len,
                gzip,
                brotli,
            } => Some(match (brotli, gzip) {
                (Some((br, br_len)), _) if accepts_br => Delivery::File {
                    path: br.clone(),
                    len: *br_len,
                    encoding: Some("br"),
                },
                (_, Some((gz, gz_len))) if accepts_gzip => Delivery::File {
                    path: gz.clone(),
                    len: *gz_len,
                    encoding: Some("gzip"),
                },
                _ => Delivery::File {
                    path: path.clone(),
                    len: *len,
                    encoding: None,
                },
            }),
            AssetBody::BrotliOnly {
                path,
                compressed_len,
                ..
            } if accepts_br => Some(Delivery::File {
                path: path.clone(),
                len: *compressed_len,
                encoding: Some("br"),
            }),
            AssetBody::BrotliOnly { path, .. } => Some(Delivery::DecompressBrotli {
                path: path.clone(),
                decoded_len: decoded_len?,
            }),
        }
    }
}

/// Decompress a `.br` file on a blocking thread into a bounded channel of 64 KiB chunks.
pub(crate) fn decode_brotli_channel(
    file: std::fs::File,
) -> tokio::sync::mpsc::Receiver<std::io::Result<bytes::Bytes>> {
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(4);
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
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
type DecodedLenCache = HashMap<(PathBuf, u64, u128), u64>;

pub(crate) struct Bundle {
    /// Where to look, in order; the first folder with an `index.html` wins.
    candidates: Vec<PathBuf>,
    cache: Mutex<Option<(Instant, Arc<Listing>)>>,
    decoded_lens: Mutex<DecodedLenCache>,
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
            decoded_lens: Mutex::new(HashMap::new()),
        }
    }

    /// Decoded byte length of a `.br`-only asset, cached per `(path, size, mtime)`.
    pub(crate) fn decoded_len(
        &self,
        path: &Path,
        compressed_len: u64,
        modified_ms: u128,
    ) -> Option<u64> {
        let key = (path.to_path_buf(), compressed_len, modified_ms);
        if let Some(&len) = self
            .decoded_lens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return Some(len);
        }
        let len = measure_brotli(path)?;
        let mut cache = self.decoded_lens.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_FILES {
            cache.clear();
        }
        cache.insert(key, len);
        Some(len)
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
    let mut files: HashMap<String, (PathBuf, u64, SystemTime)> = HashMap::new();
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
                files.insert(rel, (entry.path(), meta.len(), modified));
            }
        }
    }
    let mut listing = Listing::new();
    for (rel, (path, len, modified)) in &files {
        let Some(content_type) = content_type(rel) else {
            continue;
        };
        let stamp = modified_ms(*modified);
        let copy = |ext: &str| {
            files
                .get(&format!("{rel}.{ext}"))
                .map(|(p, l, _)| (p.clone(), *l))
        };
        let (gzip, brotli) = (copy("gz"), copy("br"));
        listing.insert(
            rel.clone(),
            Asset {
                body: AssetBody::Plain {
                    path: path.clone(),
                    len: *len,
                    gzip,
                    brotli,
                },
                content_type,
                etag: format!("\"{len:x}-{stamp:x}\""),
                public: PUBLIC.contains(&rel.as_str()),
            },
        );
    }
    // Release web bundles ship only `<name>.br` for large JS/WASM assets; expose
    // them under `<name>` while keeping `<name>.br` itself unlisted (404).
    for (rel, (path, len, modified)) in &files {
        let Some(base) = rel.strip_suffix(".br") else {
            continue;
        };
        if listing.contains_key(base) {
            continue;
        }
        let Some(content_type) = content_type(base) else {
            continue;
        };
        let stamp = modified_ms(*modified);
        listing.insert(
            base.to_owned(),
            Asset {
                body: AssetBody::BrotliOnly {
                    path: path.clone(),
                    compressed_len: *len,
                    modified_ms: stamp,
                },
                content_type,
                etag: format!("\"{len:x}-{stamp:x}\""),
                public: PUBLIC.contains(&base),
            },
        );
    }
    listing
}

fn modified_ms(modified: SystemTime) -> u128 {
    modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn measure_brotli(path: &Path) -> Option<u64> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = brotli_decompressor::Decompressor::new(file, 64 * 1024);
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = decoder.read(&mut buf).ok()?;
        if n == 0 {
            return Some(total);
        }
        total = total.checked_add(n as u64)?;
        if total > MAX_DECODED_ASSET_BYTES {
            return None;
        }
    }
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
                assert_eq!(gzip.as_ref().map(|g| g.1), Some(2));
                assert_eq!(brotli.as_ref().map(|b| b.1), Some(1));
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
    fn etag_follows_the_file() {
        let (dir, bundle) = bundle();
        let before = bundle.get("/boot.js").unwrap().etag;
        std::fs::write(dir.path().join("web/boot.js"), "// changed").unwrap();
        // Past the listing's lifetime, the new size shows.
        let fresh = Bundle::at(vec![dir.path().join("web")]);
        assert_ne!(fresh.get("/boot.js").unwrap().etag, before);
    }

    #[test]
    fn brotli_only_assets_are_listed_under_their_base_name() {
        // RFC 7932 uncompressed Brotli metablock encoding b"\0asm-only" (9 bytes).
        const BROTLI_WASM: &[u8] = &[
            0x80, 0x00, 0x10, 0x00, b'a', b's', b'm', b'-', b'o', b'n', b'l', b'y', 0x03,
        ];
        let dir = tempfile::tempdir().unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html>").unwrap();
        std::fs::write(web.join("loft_web_bg.wasm.br"), BROTLI_WASM).unwrap();
        std::fs::write(web.join("notes.md.br"), BROTLI_WASM).unwrap();
        std::fs::write(web.join(".hidden.js.br"), BROTLI_WASM).unwrap();
        let bundle = Bundle::at(vec![web]);

        let wasm = bundle.get("/loft_web_bg.wasm").unwrap();
        assert_eq!(wasm.content_type, "application/wasm");
        assert!(!wasm.public);
        match &wasm.body {
            AssetBody::BrotliOnly {
                path,
                compressed_len,
                modified_ms,
            } => {
                assert_eq!(*compressed_len, BROTLI_WASM.len() as u64);
                let decoded = bundle.decoded_len(path, *compressed_len, *modified_ms);
                assert_eq!(decoded, Some(9));
                assert_eq!(
                    wasm.select(true, true, decoded),
                    Some(Delivery::File {
                        path: path.clone(),
                        len: *compressed_len,
                        encoding: Some("br"),
                    })
                );
                assert_eq!(
                    wasm.select(false, true, decoded),
                    Some(Delivery::DecompressBrotli {
                        path: path.clone(),
                        decoded_len: 9,
                    })
                );
            }
            AssetBody::Plain { .. } => panic!("expected brotli-only asset"),
        }
        // `.br` itself, unknown base extensions, and hidden files stay unlisted.
        for path in ["/loft_web_bg.wasm.br", "/notes.md", "/.hidden.js"] {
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
        let mut rx = decode_brotli_channel(std::fs::File::open(&path).unwrap());
        let mut out = Vec::new();
        while let Some(chunk) = rx.recv().await {
            out.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(out, b"\0asm-only");
    }
}
