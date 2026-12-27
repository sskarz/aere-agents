// Changed for Aere Agents.
//! Small HTTPS reads (the agents' latest releases, model prices).

use std::io::Read;
use std::time::Duration;

/// The body of `url`, up to `limit` bytes, given five seconds (an agent's
/// status waits on it the first time).
pub(crate) fn get_text(url: &str, limit: u64) -> anyhow::Result<String> {
    get(url, limit, Duration::from_secs(5))
}

/// The body of `url`, up to `limit` bytes once unpacked.
pub(crate) fn get(url: &str, limit: u64, within: Duration) -> anyhow::Result<String> {
    get_through(ureq::Proxy::try_from_env(), url, limit, within)
}

fn get_through(
    proxy: Option<ureq::Proxy>,
    url: &str,
    limit: u64,
    within: Duration,
) -> anyhow::Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls())
        .proxy(proxy)
        // An encrypted address isn't sent on to one that is not.
        .https_only(!url.starts_with("http://"))
        .max_redirects(3)
        .timeout_global(Some(within))
        .user_agent("agentloft")
        .build()
        .into();
    let mut answer = agent.get(url).call()?;
    // ureq's own limit counts the bytes as they were sent, packed.
    limited(
        answer.body_mut().with_config().limit(limit + 1).reader(),
        limit,
    )
}

/// How an encrypted connection is made, and whom it trusts.
pub(crate) fn tls() -> ureq::tls::TlsConfig {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    // Cargo.toml picks the TLS stack per platform; ureq has to be told which.
    // With the OS stack, trust the OS's certificates: ureq's default (its
    // own bundled roots) turns the system's off, and Windows then rejects
    // every chain ("unable to find any user-specified roots").
    let (provider, roots) = if cfg!(any(target_os = "macos", windows)) {
        (TlsProvider::NativeTls, RootCerts::PlatformVerifier)
    } else {
        (TlsProvider::Rustls, RootCerts::WebPki)
    };
    TlsConfig::builder()
        .provider(provider)
        .root_certs(roots)
        .build()
}

/// All of `from`, unless it is longer than `limit` bytes.
pub(crate) fn limited(from: impl Read, limit: u64) -> anyhow::Result<String> {
    let mut text = String::new();
    from.take(limit + 1).read_to_string(&mut text)?;
    anyhow::ensure!(text.len() as u64 <= limit, "more than {limit} bytes");
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};

    /// Asks a server for an answer of up to `limit` bytes: its first request
    /// gets the first of `answers`, and so on.
    fn ask(limit: u64, answers: Vec<Vec<u8>>) -> anyhow::Result<String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while lines.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                // The other end may have read enough.
                let _ = stream.write_all(&answer);
            }
        });
        get_through(None, &url, limit, Duration::from_secs(60))
    }

    fn answer(headers: &str, body: &[u8]) -> Vec<u8> {
        let length = body.len();
        let head = format!(
            "HTTP/1.1 200 OK\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n"
        );
        [head.as_bytes(), body].concat()
    }

    #[test]
    fn a_body_is_read_up_to_its_limit() {
        let body = || vec![answer("", b"0123456789")];
        assert_eq!(ask(10, body()).unwrap(), "0123456789");
        ask(9, body()).unwrap_err();
    }

    /// 100,000 letters, packed into far fewer bytes than the limit.
    #[test]
    fn the_limit_counts_what_comes_out_of_a_packed_body() {
        const PACKED: &[u8] = &[
            31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 237, 193, 49, 1, 0, 0, 0, 194, 160, 172, 235, 95,
            194, 26, 30, 64, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 175, 6, 135, 250, 226, 27, 160, 134, 1,
            0,
        ];
        let body = || vec![answer("Content-Encoding: gzip\r\n", PACKED)];
        assert_eq!(ask(100_000, body()).unwrap(), "a".repeat(100_000));
        ask(99_999, body()).unwrap_err();
    }

    #[test]
    fn three_redirects_are_followed_and_no_more() {
        let after = |redirects| {
            let on = "HTTP/1.1 302 Found\r\nLocation: /\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let mut answers = vec![on.as_bytes().to_vec(); redirects];
            answers.push(answer("", b"there"));
            ask(10, answers)
        };
        assert_eq!(after(3).unwrap(), "there");
        after(4).unwrap_err();
    }
}
