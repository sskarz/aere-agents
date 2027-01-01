// Added for Aere Agents.
//! The way to the web for one picture in an answer (`loft_core::PictureWeb` has the rules): no cookies, no sign-in, no word of where
//! the picture stands, and never on to another address by itself.

use crate::http::tls;
use loft_core::{NoPicture, PictureWeb, WebAnswer};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::mpsc;
use std::time::Duration;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// What it can show, the best first.
const ACCEPT: &str = "image/webp,image/png,image/svg+xml,image/*;q=0.9,video/*;q=0.5,audio/*;q=0.5";
const LOOKING_UP: Duration = Duration::from_secs(10);

pub(crate) struct Pictures {
    proxy: Option<ureq::Proxy>,
    is_safe_only: bool,
}

impl Pictures {
    pub(crate) fn new() -> Self {
        Self {
            proxy: ureq::Proxy::try_from_env(),
            is_safe_only: true,
        }
    }
}

impl PictureWeb for Pictures {
    fn look_up(&self, host: &str, port: u16) -> Vec<IpAddr> {
        let (tell, told) = mpsc::sync_channel(1);
        let name = (host.to_owned(), port);
        // The system's own look-up can't be told when to stop.
        std::thread::spawn(move || {
            let found = name.to_socket_addrs().map(Vec::from_iter);
            let _ = tell.send(found.unwrap_or_default());
        });
        let found = told.recv_timeout(LOOKING_UP).unwrap_or_default();
        found.into_iter().map(|at| at.ip()).collect()
    }

    fn ask(
        &self,
        url: &url::Url,
        addresses: &[SocketAddr],
        within: Duration,
    ) -> Result<WebAnswer, NoPicture> {
        let uri: Uri = url.as_str().parse().map_err(|_| NoPicture::Bad)?;
        let config = ureq::Agent::config_builder()
            .tls_config(tls())
            .proxy(self.proxy.clone())
            .https_only(self.is_safe_only)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(within))
            .user_agent("Mozilla/5.0 (compatible; aere-agents)")
            .accept(ACCEPT)
            .build();
        let only_there = OnlyThere {
            host: uri.host().unwrap_or_default().to_owned(),
            addresses: addresses.to_vec(),
        };
        let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), only_there);
        let answer = agent.get(uri).header("DNT", "1").call();
        let answer = answer.map_err(|error| match error {
            ureq::Error::Io(_)
            | ureq::Error::Timeout(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::ConnectProxyFailed(_) => NoPicture::Offline,
            _ => NoPicture::Bad,
        })?;
        let says = |name: &str| {
            let value = answer.headers().get(name)?;
            value.to_str().ok().map(str::to_owned)
        };
        Ok(WebAnswer {
            status: answer.status().as_u16(),
            location: says("location"),
            mime: says("content-type").unwrap_or_default(),
            body: Box::new(answer.into_body().into_reader()),
        })
    }
}

/// Connects to the addresses that were looked at, whatever a second look-up would say. (Behind a proxy it is the proxy that looks up.)
#[derive(Debug)]
struct OnlyThere {
    host: String,
    addresses: Vec<SocketAddr>,
}

impl Resolver for OnlyThere {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if uri.host() != Some(self.host.as_str()) {
            return DefaultResolver::default().resolve(uri, config, timeout);
        }
        let mut found = self.empty();
        // (It has room for sixteen.)
        for address in self.addresses.iter().take(16) {
            found.push(*address);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;

    /// What a server here is asked when it answers with `answer`, and what comes of it.
    fn ask(answer: &str) -> (String, WebAnswer) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = server.local_addr().unwrap();
        let answer = answer.replace('\n', "\r\n");
        let asked = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            while lines.read_line(&mut request).is_ok_and(|n| n > 2) {}
            stream.write_all(answer.as_bytes()).unwrap();
            request.to_lowercase()
        });
        let pictures = Pictures {
            proxy: None,
            is_safe_only: false,
        };
        // Nobody could look this name up: it goes to the address it is given.
        let url = format!("http://pictures.invalid:{}/a.png", at.port());
        let url = url::Url::parse(&url).unwrap();
        let within = Duration::from_secs(30);
        let Ok(got) = pictures.ask(&url, &[at], within) else {
            panic!("no answer")
        };
        (asked.join().unwrap(), got)
    }

    #[test]
    fn it_says_no_more_than_it_has_to() {
        let (asked, mut got) = ask(
            "HTTP/1.1 200 OK\nContent-Type: image/png\nSet-Cookie: a=b\nContent-Length: 3\nConnection: close\n\nabc",
        );
        let mut names: Vec<_> = asked
            .lines()
            .skip(1)
            .filter_map(|line| Some(line.split_once(':')?.0))
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["accept", "accept-encoding", "dnt", "host", "user-agent"]
        );
        assert!(asked.contains("host: pictures.invalid"), "{asked}");
        let mut body = String::new();
        got.body.read_to_string(&mut body).unwrap();
        assert_eq!((got.status, &*got.mime, &*body), (200, "image/png", "abc"));
    }

    #[test]
    fn it_doesnt_go_on_by_itself() {
        let (_, got) = ask(
            "HTTP/1.1 302 Found\nLocation: http://127.0.0.1:1/\nContent-Length: 0\nConnection: close\n\n",
        );
        assert_eq!(got.status, 302);
        assert_eq!(got.location.as_deref(), Some("http://127.0.0.1:1/"));
    }

    #[test]
    fn only_a_safe_line_will_do() {
        let url = url::Url::parse("http://pictures.invalid/a.png").unwrap();
        let mut pictures = Pictures::new();
        pictures.proxy = None;
        let at = "127.0.0.1:1".parse().unwrap();
        let got = pictures.ask(&url, &[at], Duration::from_secs(5));
        assert!(matches!(got, Err(NoPicture::Bad)));
    }
}
