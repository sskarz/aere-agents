// Changed for Aere Agents: new here.
//! One question over HTTP at a time (`loft_core::Web`): about a key of the
//! person's to the service it is for, and to servers on this computer. It
//! goes to the address that was asked for and is sent on to no other.

use loft_core::{Answer, Ask, LONGEST_ANSWER, NoAnswer};
use std::io::Read as _;
use ureq::http::{Request, Uri, header};

pub(crate) struct Asker {
    proxy: Option<ureq::Proxy>,
}

impl Asker {
    pub fn new() -> Self {
        Self {
            proxy: ureq::Proxy::try_from_env(),
        }
    }
}

impl loft_core::Web for Asker {
    fn ask(&self, ask: &Ask) -> Result<Answer, NoAnswer> {
        // Nothing of the question is logged: a key may be in it.
        let uri: Uri = ask.address.parse().map_err(|_| NoAnswer::Silence)?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(crate::http::tls())
            // What is on this computer no proxy reaches, nor may it look.
            .proxy(self.proxy.clone().filter(|_| !ask.is_here()))
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(ask.within))
            .user_agent("aere-agents")
            .build()
            .into();
        let mut question = Request::builder()
            .method(ask.method)
            .uri(uri)
            .header(header::ACCEPT, "application/json");
        for (name, value) in &ask.headers {
            let mut value =
                header::HeaderValue::from_str(value.expose()).map_err(|_| NoAnswer::Silence)?;
            value.set_sensitive(true);
            question = question.header(*name, value);
        }
        let answer = match &ask.body {
            Some(body) => {
                let question = question.header(header::CONTENT_TYPE, "application/json");
                agent.run(
                    question
                        .body(body.expose())
                        .map_err(|_| NoAnswer::Silence)?,
                )
            }
            None => agent.run(question.body(()).map_err(|_| NoAnswer::Silence)?),
        };
        let answer = answer.map_err(|_| NoAnswer::Silence)?;
        let status = answer.status().as_u16();
        let mut body = Vec::new();
        let read = answer
            .into_body()
            .into_reader()
            .take(LONGEST_ANSWER + 1)
            .read_to_end(&mut body);
        read.map_err(|_| NoAnswer::Silence)?;
        if body.len() as u64 > LONGEST_ANSWER {
            return Err(NoAnswer::TooLong);
        }
        Ok(Answer { status, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_core::Web as _;
    use loft_protocol::SecretString;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::sync::mpsc;
    use std::time::Duration;

    /// A server that gives one answer and hands over what it was asked.
    fn server(answer: Vec<u8>) -> (String, mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1/models", listener.local_addr().unwrap());
        let (say, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            while lines.read_line(&mut head).is_ok_and(|n| n > 2) {}
            let head = head.to_lowercase();
            let length = head.split_once("content-length: ");
            let length = length.and_then(|(_, rest)| rest.split_once("\r\n")?.0.parse().ok());
            let mut body = vec![0; length.unwrap_or(0)];
            lines.read_exact(&mut body).unwrap();
            let _ = say.send(head + &String::from_utf8(body).unwrap());
            // (The other end may have read enough.)
            let _ = stream.write_all(&answer);
        });
        (address, asked)
    }

    fn answer(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let length = body.len();
        let head = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\n\r\n");
        [head.as_bytes(), body].concat()
    }

    fn ask(address: &str, body: Option<&str>) -> Ask {
        Ask {
            method: if body.is_some() { "POST" } else { "GET" },
            address: address.into(),
            headers: vec![("x-api-key", SecretString::new("made-up"))],
            body: body.map(SecretString::new),
            within: Duration::from_secs(60),
        }
    }

    /// With a proxy that isn't there: nothing on this computer may need it.
    fn asker() -> Asker {
        Asker {
            proxy: Some(ureq::Proxy::new("http://127.0.0.1:1").unwrap()),
        }
    }

    #[test]
    fn a_question_goes_as_it_was_asked() {
        let (address, asked) = server(answer("401 Unauthorized", "", b"no"));
        let said = asker().ask(&ask(&address, None)).unwrap();
        assert_eq!((said.status, &*said.body), (401, &b"no"[..]));
        let asked = asked.recv().unwrap();
        assert!(asked.starts_with("get /v1/models http/1.1\r\n"), "{asked}");
        assert!(asked.contains("x-api-key: made-up\r\n"), "{asked}");
        assert!(asked.contains("user-agent: aere-agents\r\n"), "{asked}");

        let (address, asked) = server(answer("200 OK", "", b"{}"));
        asker().ask(&ask(&address, Some("{\"code\":1}"))).unwrap();
        let asked = asked.recv().unwrap();
        assert!(asked.starts_with("post ") && asked.ends_with("{\"code\":1}"));
        assert!(asked.contains("content-type: application/json\r\n"));
    }

    /// Or a key would go wherever the answer says.
    #[test]
    fn it_is_sent_on_to_no_other_address() {
        let (other, asked) = server(answer("200 OK", "", b"{}"));
        for status in ["302 Found", "307 Temporary Redirect"] {
            let location = format!("Location: {other}\r\n");
            let (address, _asked) = server(answer(status, &location, b""));
            let said = asker().ask(&ask(&address, None)).unwrap();
            assert!((300..400).contains(&said.status));
        }
        assert!(asked.try_recv().is_err());
    }

    #[test]
    fn an_answer_without_end_is_cut() {
        let long = vec![b' '; LONGEST_ANSWER as usize + 1];
        let (address, _asked) = server(answer("200 OK", "", &long));
        let said = asker().ask(&ask(&address, None));
        assert_eq!(said.unwrap_err(), NoAnswer::TooLong);
    }

    #[test]
    fn whoever_cannot_be_reached_is_silent() {
        let elsewhere = ask("https://nowhere.example/", None);
        for ask in [
            ask("http://127.0.0.1:1/", None),
            ask("nonsense", None),
            elsewhere,
        ] {
            assert_eq!(asker().ask(&ask).unwrap_err(), NoAnswer::Silence);
        }
    }
}
