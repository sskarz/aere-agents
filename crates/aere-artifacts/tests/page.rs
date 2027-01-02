//! A page that tries each way out, against what its view is given.

use aere_artifacts::{
    Answer, Artifacts, Change, Folder, Kind, LIBRARIES, Maker, Origin, Payload, Place, Reach,
    Response, Shown,
};
use uuid::Uuid;

const PROJECT: Uuid = Uuid::from_u128(0xF00);
const PAGE: Uuid = Uuid::from_u128(1);
const OTHER: Uuid = Uuid::from_u128(2);

struct Scratch {
    // (Dropped first: Windows deletes no folder with an open file in it.)
    store: Artifacts,
    _folder: tempfile::TempDir,
}

fn maker() -> Maker {
    Maker {
        place: Place::Project(PROJECT),
        chat: Uuid::from_u128(3),
        label: "t1".into(),
        agent: "claude".into(),
        earlier: vec![],
        turn_ms: None,
    }
}

impl Scratch {
    /// A page with files of every sort (version 1 and 2), and another artifact beside it.
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut store = Artifacts::open(&folder.path().join("home/artifacts.db")).unwrap();
        let site = folder.path().join("site");
        std::fs::create_dir_all(site.join("img")).unwrap();
        for (name, data) in [
            ("index.html", &b"<!doctype html><link rel=stylesheet href=aere-artifact://kit/notebook.css><p>two"[..]),
            ("other.html", b"<script>a()</script>"),
            ("wide.html", b"\xFF\xFE<\0s\0"),
            ("a.css", b"@import 'aere-artifact://kit/notebook.css';"),
            ("a.js", b"x()"),
            ("img/a b.svg", b"<svg onload=\"a()\"/>"),
            ("img/a.png", b"\x89PNG"),
            ("data", b"?"),
            ("cafe\u{301}.txt", b"e"),
        ] {
            std::fs::write(site.join(name), data).unwrap();
        }
        let roots = [Folder::chosen(&site).unwrap()];
        let read = Reach {
            base: Some(roots[0].path()),
            home: None,
            roots: &roots,
            closed: None,
        }
        .read(".", Kind::Page)
        .unwrap();
        let first = Payload::from_content("one", Kind::Page).unwrap();
        store.create(PAGE, "Page", "", &first, &maker(), 0).unwrap();
        store
            .update(
                PAGE,
                &Change {
                    payload: Some(&read),
                    ..Change::default()
                },
                &maker(),
                0,
            )
            .unwrap();
        store
            .create(
                OTHER,
                "Other",
                "",
                &Payload::from_content("secret", Kind::Page).unwrap(),
                &maker(),
                0,
            )
            .unwrap();
        Self {
            _folder: folder,
            store,
        }
    }

    fn response(&self, shown: &Shown, address: &str) -> Response {
        match self.store.answer(shown, "GET", address).unwrap() {
            Answer::Response(response) => response,
            other => panic!("{address}: {other:?}"),
        }
    }
}

fn header<'a>(response: &'a Response, name: &str) -> &'a str {
    &response
        .headers
        .iter()
        .find(|(header, _)| *header == name)
        .unwrap()
        .1
}

const ORIGINS: [Origin; 2] = [Origin::Scheme, Origin::Web];

#[test]
fn a_view_gets_its_files_with_the_rules_on_each() {
    let s = Scratch::new();
    for origin in ORIGINS {
        let shown = s.store.show(PAGE, 2, origin).unwrap().unwrap();
        let own = shown.origin();
        for (file, mime, body) in [
            ("a.js", "text/javascript; charset=utf-8", "x()"),
            ("img/a%20b.svg", "image/svg+xml; charset=utf-8", "<svg  />"),
            ("data", "application/octet-stream", "?"),
            // As the disk of a Mac or of Windows takes it.
            ("IMG/A%20b.svg", "image/svg+xml; charset=utf-8", "<svg  />"),
            ("caf%C3%A9.txt", "text/plain; charset=utf-8", "e"),
            ("wide.html", "text/plain; charset=utf-8", ""),
            (".aere-mermaid.js", "text/javascript; charset=utf-8", ""),
            (".aere-kit.css", "text/css; charset=utf-8", ""),
            ("nothing.png", "text/plain; charset=utf-8", ""),
            ("../../etc/passwd", "text/plain; charset=utf-8", ""),
        ] {
            let response = s.response(&shown, &format!("{own}/{file}"));
            assert_eq!(header(&response, "Content-Type"), mime, "{file}");
            let policy = header(&response, "Content-Security-Policy");
            if mime.starts_with("image/svg") {
                assert!(policy.starts_with("default-src 'none'") && policy.ends_with("; sandbox"));
            } else {
                assert_eq!(policy, shown.policy());
            }
            assert_eq!(header(&response, "X-Content-Type-Options"), "nosniff");
            assert_eq!(header(&response, "X-DNS-Prefetch-Control"), "off");
            assert_eq!(header(&response, "Referrer-Policy"), "no-referrer");
            assert_eq!(header(&response, "Cache-Control"), "no-store");
            assert_eq!(
                header(&response, "Permissions-Policy"),
                "camera=(), microphone=(), geolocation=(), display-capture=()"
            );
            assert_eq!(
                header(&response, "Content-Length"),
                response.body.len().to_string()
            );
            let is_there = !["nothing.png", "../../etc/passwd"].contains(&file);
            assert_eq!(response.status, if is_there { 200 } else { 404 });
            if !body.is_empty() {
                assert_eq!(*response.body, *body.as_bytes(), "{file}");
            }
        }
        for page in ["index.html", "other.html"] {
            let html = String::from_utf8(
                s.response(&shown, &format!("{own}/{page}"))
                    .body
                    .into_owned(),
            )
            .unwrap();
            let meta = html
                .find("<meta http-equiv=\"Content-Security-Policy\"")
                .unwrap();
            assert!(
                html[..meta].is_empty() || &html[..meta] == "<!doctype html>",
                "{html}"
            );
        }
        // The stylesheet that pages are told to link to is one they can load.
        let page =
            String::from_utf8(s.response(&shown, &shown.address()).body.into_owned()).unwrap();
        let css = String::from_utf8(
            s.response(&shown, &format!("{own}/a.css"))
                .body
                .into_owned(),
        )
        .unwrap();
        let kit = if origin == Origin::Web {
            "/.aere-kit.css"
        } else {
            "aere-artifact://kit/notebook.css"
        };
        assert!(
            page.contains(&format!("href={kit}>")) && css.contains(&format!("'{kit}'")),
            "{page} {css}"
        );
        let kit = if origin == Origin::Web {
            format!("{own}{kit}")
        } else {
            kit.to_owned()
        };
        assert!(s.response(&shown, &kit).body.starts_with(b"/* Aere"));
    }
}

#[test]
fn a_page_that_tries_each_way_out_gets_nowhere() {
    let s = Scratch::new();
    for origin in ORIGINS {
        let shown = s.store.show(PAGE, 2, origin).unwrap().unwrap();
        let of = |id: Uuid, version: u32| {
            shown
                .origin()
                .replace(&PAGE.to_string(), &id.to_string())
                .replace("-v2", &format!("-v{version}"))
        };
        let secret = |address: &str| {
            for method in ["GET", "POST", "HEAD", "PUT", "OPTIONS", "get", ""] {
                match s.store.answer(&shown, method, address).unwrap() {
                    Answer::Refused => {}
                    Answer::Response(response) => {
                        assert_eq!(
                            (method, response.status, response.body.len()),
                            ("GET", 404, 0),
                            "{address}"
                        );
                    }
                    Answer::Library => panic!("{method} {address} goes out"),
                }
            }
        };
        // Other artifacts, other versions, Aere itself, the disk.
        for address in [
            of(OTHER, 1) + "/index.html",
            of(PAGE, 1) + "/index.html",
            format!("{}/../{}-v1/index.html", shown.origin(), OTHER),
            "aere://settings".into(),
            "file:///etc/passwd".into(),
            format!("{}/%2e%2e/artifacts.db", shown.origin()),
            format!("{}//artifacts.db", shown.origin()),
        ] {
            secret(&address);
        }
        // The network, this computer and those beside it, by every sort of address.
        for address in [
            "https://evil.test/?secret",
            "http://evil.test/",
            "//evil.test/",
            "wss://evil.test/",
            "ws://127.0.0.1:9/",
            "http://127.0.0.1:4096/",
            "http://localhost/",
            "http://[::1]/",
            "http://169.254.169.254/latest",
            "https://unpkg.com.evil.test/",
            "https://unpkg.com@evil.test/",
            "http://unpkg.com/",
            "https://unpkg.com:8443/",
            "ftp://evil.test/",
            "ipp://printer.local/",
            "smb://evil.test/x",
            "view-source:https://evil.test/",
            "blob:https://evil.test/1",
            "data:text/html,<script>a()</script>",
            "javascript:a()",
            "about:srcdoc",
            "chrome://version/",
            "filesystem:https://evil.test/temporary/x",
            "ws+unix:///x",
            "mailto:a@evil.test",
        ] {
            secret(address);
            assert!(!shown.may_go_to(address));
        }
        // What is left: the libraries, to be read only.
        for library in LIBRARIES {
            let address = format!("https://{library}/x.js");
            assert_eq!(
                s.store.answer(&shown, "GET", &address).unwrap(),
                Answer::Library
            );
            assert_eq!(
                s.store.answer(&shown, "POST", &address).unwrap(),
                Answer::Refused
            );
        }
    }
}

#[test]
fn a_view_of_what_is_no_page_is_aeres_own() {
    let mut s = Scratch::new();
    for (number, kind, text) in [
        (10, Kind::Doc, "# Hi <script>a()</script>"),
        (11, Kind::Diagram, "graph TD"),
        (12, Kind::Diagram, "<svg/>"),
    ] {
        let id = Uuid::from_u128(number);
        s.store
            .create(
                id,
                "x",
                "",
                &Payload::from_content(text, kind).unwrap(),
                &maker(),
                0,
            )
            .unwrap();
        for origin in ORIGINS {
            let shown = s.store.show(id, 1, origin).unwrap().unwrap();
            let response = s.response(&shown, &shown.address());
            assert_eq!(
                header(&response, "Content-Type"),
                "text/html; charset=utf-8"
            );
            let html = String::from_utf8(response.body.into_owned()).unwrap();
            assert!(
                html.starts_with("<!doctype html><meta http-equiv=\"Content-Security-Policy\"")
            );
            assert!(!html.contains("<script>a"));
            // Everything it asks for is there.
            let mut asked = 0;
            for part in html
                .split(" src=\"")
                .skip(1)
                .chain(html.split(" href=\"").skip(1))
            {
                let file = part.split('"').next().unwrap().trim_start_matches('/');
                assert_eq!(
                    s.response(&shown, &format!("{}/{file}", shown.origin()))
                        .status,
                    200,
                    "{file}"
                );
                asked += 1;
            }
            assert!(asked >= 2);
        }
    }
    // A page has no view of Aere's.
    let shown = s.store.show(PAGE, 1, Origin::Scheme).unwrap().unwrap();
    assert_eq!(
        s.response(&shown, &format!("{}/.aere-view.html", shown.origin()))
            .status,
        404
    );
    assert_eq!(s.store.show(PAGE, 9, Origin::Scheme).unwrap(), None);
    assert_eq!(
        s.store
            .show(Uuid::from_u128(99), 1, Origin::Scheme)
            .unwrap(),
        None
    );
}

#[test]
fn mermaid_bundle_decompresses_byte_for_byte() {
    let s = Scratch::new();
    let shown = s.store.show(PAGE, 2, Origin::Scheme).unwrap().unwrap();
    let response = s.response(&shown, &format!("{}/.aere-mermaid.js", shown.origin()));
    assert_eq!(response.status, 200);
    let expected = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/mermaid.min.js"
    ))
    .unwrap();
    assert_eq!(*response.body, *expected);
}
