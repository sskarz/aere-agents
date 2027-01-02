// Changed for Aere Agents: new here.
//! The way to programs that are downloaded when the person asks: Google's
//! Chrome, for a computer without a browser (`aere-chrome`), agents, from
//! npm and from Google (`aere-programs`), and plugins from the agents'
//! marketplaces (`aere-market`). Nothing but the encrypted
//! connection vouches for what comes: it goes to the address that was asked for and is sent on to no
//! other, and only the daemon's own environment can name a proxy.

use aere_fetch::{Body, Source};
use aere_market::Failure;
use std::time::Duration;
use ureq::http::{Response, StatusCode, header};

/// A download takes as long as it takes, but something has to arrive.
const SILENCE: Duration = Duration::from_secs(30);

pub(crate) struct Downloads {
    /// Whose they are, for the person.
    whose: &'static str,
    /// How long an answer that isn't a file may be.
    short: u64,
    proxy: Option<ureq::Proxy>,
    https_only: bool,
    silence: Duration,
}

impl Downloads {
    pub fn of_google() -> Self {
        // A version is a few characters.
        Self::of("Google", 1024)
    }

    pub fn of_npm() -> Self {
        // Codex has 20 KB of names for its versions.
        Self::of("npm", 256 * 1024)
    }

    fn of(whose: &'static str, short: u64) -> Self {
        Self {
            whose,
            short,
            proxy: ureq::Proxy::try_from_env(),
            https_only: true,
            silence: SILENCE,
        }
    }

    pub fn of_plugins() -> Self {
        Self::of("its server", 0)
    }

    /// `within`: how long all of it may take.
    fn get(
        &self,
        address: &str,
        from: u64,
        within: Option<Duration>,
    ) -> Result<Response<ureq::Body>, String> {
        let answer = self.ask(address, from, within);
        let answer = answer.map_err(|err| plainly(self.whose, &err))?;
        match answer.status() {
            StatusCode::OK | StatusCode::PARTIAL_CONTENT => Ok(answer),
            other => Err(format!("{} answered {}", self.whose, other.as_u16())),
        }
    }

    fn ask(
        &self,
        address: &str,
        from: u64,
        within: Option<Duration>,
    ) -> Result<Response<ureq::Body>, ureq::Error> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(crate::http::tls())
            .proxy(self.proxy.clone())
            .https_only(self.https_only)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(within)
            .timeout_connect(Some(self.silence))
            .timeout_recv_response(Some(self.silence))
            .timeout_per_read(Some(self.silence))
            .user_agent("aere-agents")
            .build()
            .into();
        // As it is kept, or its bytes couldn't be counted.
        let mut request = agent
            .get(address)
            .header(header::ACCEPT_ENCODING, "identity");
        if from > 0 {
            request = request.header(header::RANGE, format!("bytes={from}-"));
        }
        request.call()
    }
}

/// The agents' marketplaces, and the plugins in them. Nothing says who asks.
impl aere_market::Web for Downloads {
    fn get(
        &self,
        address: &str,
        limit: u64,
        into: &mut dyn std::io::Write,
        is_stopped: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let answer = self.ask(address, 0, None).map_err(|err| {
            tracing::debug!(%err, "a marketplace wasn't reached");
            Failure::Unreachable
        })?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND | StatusCode::GONE => return Err(Failure::NotThere),
            StatusCode::TOO_MANY_REQUESTS => return Err(Failure::TooOften),
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT => return Err(Failure::Moved),
            other if other.is_server_error() => return Err(Failure::Busy),
            _ => return Err(Failure::Unreachable),
        }
        let mut body = answer.into_body().into_reader();
        let (mut some, mut all) = (vec![0; 64 * 1024], 0);
        loop {
            if is_stopped() {
                return Err(Failure::Stopped);
            }
            let read = match std::io::Read::read(&mut body, &mut some) {
                Ok(0) => return Ok(()),
                Ok(read) => read,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(Failure::Unreachable),
            };
            all += read as u64;
            if all > limit {
                return Err(Failure::TooBig);
            }
            into.write_all(&some[..read])
                .map_err(|_| Failure::Unreachable)?;
        }
    }
}

/// In our words: whoever answers in their place would else write part of
/// what the person and the agent read (the names in a certificate).
fn plainly(whose: &str, err: &ureq::Error) -> String {
    tracing::debug!(%err, whose, "nobody was reached");
    let not_safe = || format!("the connection to {whose} isn't a safe one");
    match err {
        ureq::Error::Timeout(_) => format!("{whose} didn't answer"),
        ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::ConnectProxyFailed(_) => format!("{whose} can't be reached"),
        // What the libraries for encryption say comes as this.
        ureq::Error::Io(err) if err.kind() != std::io::ErrorKind::InvalidData => {
            format!("{whose} can't be reached")
        }
        ureq::Error::RequireHttpsOnly(_) => "the address isn't an encrypted one".to_owned(),
        ureq::Error::Io(_) | ureq::Error::Tls(_) => not_safe(),
        #[cfg(not(any(target_os = "macos", windows)))]
        ureq::Error::Rustls(_) => not_safe(),
        #[cfg(any(target_os = "macos", windows))]
        ureq::Error::NativeTls(_) => not_safe(),
        _ => format!("{whose}'s answer made no sense"),
    }
}

/// The way to agents' programs, wherever each is.
pub(crate) struct Programs {
    npm: Downloads,
    google: Downloads,
}

impl Programs {
    pub fn new() -> Self {
        Self {
            npm: Downloads::of_npm(),
            google: Downloads::of_google(),
        }
    }

    fn of(&self, address: &str) -> &Downloads {
        match address.starts_with("https://storage.googleapis.com/") {
            true => &self.google,
            false => &self.npm,
        }
    }
}

impl Source for Programs {
    fn text(&self, address: &str) -> Result<String, String> {
        self.of(address).text(address)
    }

    fn file(&self, address: &str, from: u64) -> Result<Body, String> {
        self.of(address).file(address, from)
    }
}

impl Source for Downloads {
    fn text(&self, address: &str) -> Result<String, String> {
        let answer = self.get(address, 0, Some(self.silence))?;
        let body = answer.into_body().into_reader();
        crate::http::limited(body, self.short).map_err(|err| {
            tracing::debug!(%err, whose = self.whose, "an answer broke off");
            "the connection broke off".to_owned()
        })
    }

    fn file(&self, address: &str, from: u64) -> Result<Body, String> {
        let answer = self.get(address, from, None)?;
        let says = |name| {
            answer
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
        };
        let (from, size) = if answer.status() == StatusCode::PARTIAL_CONTENT {
            says(header::CONTENT_RANGE).and_then(range)
        } else {
            says(header::CONTENT_LENGTH)
                .and_then(|length| length.parse().ok())
                .map(|size| (0, size))
        }
        .ok_or("the server didn't say how long the file is")?;
        Ok(Body {
            from,
            size,
            bytes: Box::new(answer.into_body().into_reader()),
        })
    }
}

/// Where a part begins and how long the whole is, from `bytes 5-9/10`.
fn range(says: &str) -> Option<(u64, u64)> {
    let (part, size) = says.strip_prefix("bytes ")?.split_once('/')?;
    let (from, _) = part.split_once('-')?;
    Some((from.parse().ok()?, size.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::sync::mpsc;

    #[test]
    fn each_address_is_asked_of_whoever_has_it() {
        let programs = Programs::new();
        let whose = |address: &str| programs.of(address).whose;
        let npm = Downloads::of_npm().whose;
        let google = Downloads::of_google().whose;
        assert_ne!(npm, google);
        assert_eq!(whose("https://registry.npmjs.org/a"), npm);
        assert_eq!(whose("https://storage.googleapis.com/a"), google);
        assert_eq!(whose("https://storage.googleapis.com.example/a"), npm);
    }

    /// A server that gives one answer and hands over what it was asked.
    fn server(answer: String) -> (String, mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/chrome.zip", listener.local_addr().unwrap());
        let (say, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            while lines.read_line(&mut request).is_ok_and(|n| n > 2) {}
            let _ = say.send(request.to_lowercase());
            let _ = stream.write_all(answer.as_bytes());
        });
        (address, asked)
    }

    fn here() -> Downloads {
        Downloads {
            proxy: None,
            https_only: false,
            ..Downloads::of_google()
        }
    }

    fn all(mut body: Body) -> String {
        let mut text = String::new();
        body.bytes.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn a_file_comes_whole_or_from_where_it_broke_off() {
        let (address, asked) = server("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwhole".into());
        let body = here().file(&address, 0).unwrap();
        assert_eq!((body.from, body.size), (0, 5));
        assert_eq!(all(body), "whole");
        let asked = asked.recv().unwrap();
        assert!(!asked.contains("range:"), "{asked}");
        // Nothing in it is about whose computer it is.
        assert!(asked.contains("user-agent: aere-agents\r\n"), "{asked}");
        // Or its bytes couldn't be counted.
        assert!(asked.contains("accept-encoding: identity\r\n"), "{asked}");

        let (address, asked) = server(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-4/5\r\n\
             Content-Length: 2\r\n\r\nle"
                .into(),
        );
        let body = here().file(&address, 3).unwrap();
        assert_eq!((body.from, body.size), (3, 5));
        assert_eq!(all(body), "le");
        assert!(asked.recv().unwrap().contains("range: bytes=3-\r\n"));
    }

    #[test]
    fn it_is_sent_on_to_no_other_address() {
        for status in [
            "301 Moved Permanently",
            "302 Found",
            "307 Temporary Redirect",
        ] {
            let (other, asked) = server("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx".into());
            let (address, _) = server(format!(
                "HTTP/1.1 {status}\r\nLocation: {other}\r\nContent-Length: 0\r\n\r\n"
            ));
            assert!(here().file(&address, 0).is_err(), "{status}");
            assert!(asked.try_recv().is_err(), "{status}");
        }
    }

    #[test]
    fn an_answer_that_makes_no_sense_is_an_error() {
        for answer in [
            "HTTP/1.1 404 Not Found\r\nContent-Length: 1\r\n\r\nx",
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\n\r\nx",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes */5\r\nContent-Length: 1\r\n\r\nx",
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nx",
        ] {
            let (address, _asked) = server(answer.into());
            assert!(here().file(&address, 0).is_err(), "{answer}");
        }
        let long = "1".repeat(1024 + 1);
        let length = long.len();
        let (address, _asked) = server(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{long}"
        ));
        assert!(here().text(&address).is_err());
    }

    #[test]
    fn an_unencrypted_address_is_refused() {
        let (address, asked) = server("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwhole".into());
        let google = Downloads {
            proxy: None,
            ..Downloads::of_google()
        };
        assert!(google.file(&address, 0).is_err());
        assert!(google.text(&address).is_err());
        assert!(asked.try_recv().is_err());
    }

    #[test]
    fn a_version_is_read() {
        let (address, _asked) =
            server("HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n1.2.3.4\n".into());
        assert_eq!(here().text(&address).unwrap(), "1.2.3.4\n");
    }

    /// Nothing of what the other side sent is in what the person reads.
    #[test]
    fn what_went_wrong_is_said_in_our_words() {
        let (address, _asked) = server("get-chrome.example\r\n\r\n".into());
        let said = here().text(&address).unwrap_err();
        assert!(!said.contains("example"), "{said}");
        for (answer, says) in [("404 Not Found", "404"), ("503 Busy", "503")] {
            let (address, _asked) =
                server(format!("HTTP/1.1 {answer}\r\nContent-Length: 0\r\n\r\n"));
            let said = here().file(&address, 0).err().unwrap();
            assert_eq!(said, format!("Google answered {says}"));
        }
        // Nobody listens on the first port. One that is only taken won't do: a Mac
        // leaves who knocks there without an answer, where Linux refuses.
        assert_eq!(
            here().text("http://127.0.0.1:1/").unwrap_err(),
            "Google can't be reached"
        );
    }

    #[test]
    fn a_marketplace_is_read_or_it_is_said_why_not() {
        let get = |answer: &str, limit| {
            let (address, asked) = server(answer.into());
            let mut into = Vec::new();
            let got = aere_market::Web::get(&here(), &address, limit, &mut into, &|| false);
            let text = String::from_utf8(into).unwrap();
            assert!(!asked.recv().unwrap().contains("range:"));
            got.map(|()| text)
        };
        let whole = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwhole";
        assert_eq!(get(whole, 5).unwrap(), "whole");
        assert_eq!(get(whole, 4), Err(Failure::TooBig));
        // One that doesn't say how long it is (GitHub's archives).
        let open = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nwhole";
        assert_eq!(get(open, 5).unwrap(), "whole");
        let cut = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nwhole";
        assert_eq!(get(cut, 9), Err(Failure::Unreachable));
        for (status, why) in [
            ("404 Not Found", Failure::NotThere),
            ("429 Too Many Requests", Failure::TooOften),
            ("503 Busy", Failure::Busy),
            ("403 Forbidden", Failure::Unreachable),
            ("206 Partial Content", Failure::Unreachable),
        ] {
            let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 1\r\n\r\nx");
            assert_eq!(get(&answer, 5), Err(why), "{status}");
        }
        let (other, asked) = server(whole.into());
        let away = format!("HTTP/1.1 302 Found\r\nLocation: {other}\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(get(&away, 5), Err(Failure::Moved));
        assert!(asked.try_recv().is_err());
        // Nobody waits for it any more.
        let (address, _asked) = server(whole.into());
        let got = aere_market::Web::get(&here(), &address, 5, &mut Vec::new(), &|| true);
        assert_eq!(got, Err(Failure::Stopped));
    }

    /// Whoever takes the browser away waits for what is under way.
    #[test]
    fn a_server_that_falls_silent_is_left() {
        let (say_done, done) = mpsc::channel::<()>();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut open = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n1.");
                open.push(stream);
            }
            // Until the test is over, or has failed.
            let _ = done.recv();
        });
        let google = Downloads {
            silence: Duration::from_secs(2),
            ..here()
        };
        assert!(google.text(&address).is_err());
        let mut body = google.file(&address, 0).unwrap();
        assert!(body.bytes.read_to_end(&mut Vec::new()).is_err());
        drop(say_done);
        server.join().unwrap();
    }
}
