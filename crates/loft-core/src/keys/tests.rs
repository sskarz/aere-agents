use super::*;
use crate::asks::Answer;
use std::collections::VecDeque;

/// Only something that never comes takes that long.
const EVER: Duration = Duration::from_secs(120);

/// The services, as the test has them.
#[derive(Default)]
struct Services {
    answers: Mutex<VecDeque<Result<(u16, String), NoAnswer>>>,
    /// Method, address, headers and body.
    asked: Mutex<Vec<(String, String, String)>>,
    /// What answers at an address that ends so, whenever it is asked.
    at: Mutex<Vec<(&'static str, &'static str)>>,
    /// Runs while one is asked.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Services {
    fn say(&self, status: u16, body: &str) {
        lock(&self.answers).push_back(Ok((status, body.into())));
    }

    fn silent(&self) {
        lock(&self.answers).push_back(Err(NoAnswer::Silence));
    }

    fn asked(&self) -> Vec<(String, String, String)> {
        std::mem::take(&mut *lock(&self.asked))
    }
}

impl Web for Services {
    fn ask(&self, ask: &Ask) -> Result<Answer, NoAnswer> {
        let headers = ask.headers.iter();
        let headers = headers.map(|(name, value)| format!("{name}: {}", value.expose()));
        let body = ask.body.as_ref().map(|body| body.expose().to_owned());
        let with: Vec<_> = headers.chain(body).collect();
        let line = format!("{} {}", ask.method, ask.address);
        lock(&self.asked).push((line, with.join("\n"), format!("{ask:?}")));
        if let Some(meanwhile) = lock(&self.meanwhile).take() {
            meanwhile();
        }
        let at = lock(&self.at);
        if let Some((_, says)) = at.iter().find(|(end, _)| ask.address.ends_with(end)) {
            return Ok(Answer {
                status: 200,
                body: (*says).into(),
            });
        }
        drop(at);
        let answer = lock(&self.answers).pop_front();
        let (status, body) = answer.unwrap_or(Err(NoAnswer::Silence))?;
        Ok(Answer {
            status,
            body: body.into(),
        })
    }
}

struct Lab {
    keys: Arc<Keys>,
    services: Arc<Services>,
    dir: tempfile::TempDir,
}

fn lab() -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let services = Arc::new(Services::default());
    let file = dir.path().join("private/keys.json");
    let keys = Arc::new(Keys::new(Some(file), Some(services.clone())));
    Lab {
        keys,
        services,
        dir,
    }
}

const ANTHROPIC: &str = "sk-ant-api03-made-up-for-a-test-0001";
const OPENROUTER: &str = "sk-or-v1-made-up-for-a-test-0002";

fn key(text: &str) -> SecretString {
    SecretString::new(text)
}

fn env(all: &[(&str, &str)]) -> HashMap<String, String> {
    let all = all.iter().map(|(k, v)| ((*k).into(), (*v).into()));
    all.collect()
}

impl Lab {
    async fn add(&self, service: KeyService, text: &str) -> Result<(), (String, bool)> {
        self.keys.add(service, &key(text), false).await
    }

    async fn address(&self, server: LocalServer, at: &str) -> Result<(), (String, bool)> {
        self.keys.add_server(server, at, None, false).await
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("private/keys.json")
    }
}

#[tokio::test]
async fn a_key_is_kept_once_its_service_took_it() {
    let lab = lab();
    lab.services.say(200, "{}");
    let typed = format!("  {ANTHROPIC}\n");
    lab.add(KeyService::Anthropic, &typed).await.unwrap();
    let asked = lab.services.asked();
    assert_eq!(asked[0].0, "GET https://api.anthropic.com/v1/models");
    let headers = format!("x-api-key: {ANTHROPIC}\nanthropic-version: 2023-06-01");
    assert_eq!(asked[0].1, headers);

    let shown = lab.keys.shown();
    assert_eq!(shown[0].shown, "sk-ant-…0001");
    assert_eq!(shown[0].check, KeyCheck::Works);
    // Neither what a window is told nor what a log could say has it.
    let said = format!(
        "{shown:?} {} {}",
        serde_json::to_string(&shown).unwrap(),
        asked[0].2
    );
    assert!(!said.contains("made-up"), "{said}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&lab.file()), 0o600);
        assert_eq!(mode(lab.file().parent().unwrap()), 0o700);
    }
    // It is there after a restart, and gone once it was removed.
    let again = Keys::new(Some(lab.file()), None);
    assert_eq!(again.shown(), shown);
    again
        .change(|all| drop(all.remove(&KeyService::Anthropic.into())))
        .unwrap();
    assert!(
        !std::fs::read_to_string(lab.file())
            .unwrap()
            .contains("made-up")
    );
}

#[tokio::test]
async fn each_is_asked_as_it_wants_to_be() {
    let bearer = "authorization: Bearer ";
    for (service, text, line, header) in [
        (
            KeyService::OpenRouter,
            OPENROUTER,
            "GET https://openrouter.ai/api/v1/key",
            bearer,
        ),
        (
            KeyService::OpenAi,
            "sk-proj-made-up-0003",
            "GET https://api.openai.com/v1/models",
            bearer,
        ),
        (
            KeyService::Gemini,
            "AIza-made-up-for-tests",
            "GET https://generativelanguage.googleapis.com/v1beta/models",
            "x-goog-api-key: ",
        ),
    ] {
        let lab = lab();
        lab.services.say(200, "{}");
        lab.add(service, text).await.unwrap();
        let asked = lab.services.asked();
        assert_eq!(
            (&*asked[0].0, &*asked[0].1),
            (line, &*format!("{header}{text}"))
        );
    }
}

#[tokio::test]
async fn what_a_service_refuses_is_not_kept_and_what_it_cannot_tell_only_if_asked() {
    let lab = lab();
    lab.services.say(401, "");
    let no = lab.add(KeyService::Anthropic, ANTHROPIC).await.unwrap_err();
    assert!(no.0.starts_with("Anthropic refused this key"), "{no:?}");
    assert!(!no.1);
    // Not even if the person says so: a refused one is of no use.
    lab.services.say(401, "");
    let anthropic = key(ANTHROPIC);
    let anyway = lab.keys.add(KeyService::Anthropic, &anthropic, true);
    anyway.await.unwrap_err();
    assert!(lab.keys.shown().is_empty());

    for status in [403, 429, 500, 302] {
        lab.services.say(status, "");
        let no = lab.add(KeyService::Anthropic, ANTHROPIC).await.unwrap_err();
        assert!(no.1, "{status}: {no:?}");
        assert!(!no.0.contains(ANTHROPIC), "{no:?}");
    }
    lab.services.silent();
    let no = lab.add(KeyService::Anthropic, ANTHROPIC).await.unwrap_err();
    assert!(no.0.contains("couldn't reach Anthropic") && no.1);
    assert!(lab.keys.shown().is_empty() && !lab.file().exists());
    lab.services.say(429, "");
    let anyway = lab.keys.add(KeyService::Anthropic, &anthropic, true);
    anyway.await.unwrap();
    assert_eq!(lab.keys.shown()[0].check, KeyCheck::Problem);

    // Google says it in a way of its own.
    lab.services
        .say(400, r#"{"error":{"message":"API key not valid."}}"#);
    let no = lab.add(KeyService::Gemini, "AIza-made-up-for-tests").await;
    assert!(!no.unwrap_err().1);
    lab.services.say(400, "{}");
    let no = lab.add(KeyService::Gemini, "AIza-made-up-for-tests").await;
    assert!(no.unwrap_err().1);
}

#[tokio::test]
async fn what_cannot_be_a_key_is_sent_to_nobody() {
    let lab = lab();
    let long = format!("sk-{}", "a".repeat(LONGEST_KEY));
    for (service, text, why) in [
        (KeyService::Anthropic, " ", "Paste a key first."),
        (KeyService::OpenAi, &long, "That is too long to be a key."),
        (
            KeyService::OpenAi,
            "sk-abc def ghi jkl",
            "A key has no spaces",
        ),
        (KeyService::OpenAi, "sk-abcdéfghijklmnop", "A key uses only"),
        (KeyService::OpenAi, "sk-short", "That is too short"),
        (
            KeyService::Anthropic,
            OPENROUTER,
            "An Anthropic key starts with sk-ant-.",
        ),
        (
            KeyService::OpenRouter,
            ANTHROPIC,
            "An OpenRouter key starts with sk-or-.",
        ),
        (KeyService::Local, ANTHROPIC, "A server has an address."),
    ] {
        let (said, may) = lab.add(service, text).await.unwrap_err();
        assert!(said.starts_with(why) && !may, "{said}");
        assert!(text.trim().is_empty() || !said.contains(text.trim()));
    }
    assert!(lab.services.asked().is_empty());
}

#[tokio::test]
async fn a_server_is_kept_once_it_lists_its_models() {
    let lab = lab();
    lab.services.say(200, r#"{"models":[{},{}]}"#);
    let at = " http://127.0.0.1:11434/ ";
    lab.address(LocalServer::Ollama, at).await.unwrap();
    assert_eq!(
        lab.services.asked()[0].0,
        "GET http://127.0.0.1:11434/api/tags"
    );
    let one = &lab.keys.shown()[0];
    assert_eq!(
        (&*one.shown, one.check),
        ("http://127.0.0.1:11434", KeyCheck::Models(2))
    );

    // Another one speaks as OpenAI does.
    lab.services.say(404, "");
    lab.services.say(200, r#"{"data":[{}]}"#);
    lab.address(LocalServer::Other, "http://box.example:8000")
        .await
        .unwrap();
    let asked = lab.services.asked();
    assert_eq!(asked[1].0, "GET http://box.example:8000/v1/models");
    lab.services.say(200, r#"{"data":[]}"#);
    lab.address(LocalServer::Other, "https://box.example/v1")
        .await
        .unwrap();
    assert_eq!(
        lab.services.asked()[0].0,
        "GET https://box.example/v1/models"
    );
    assert_eq!(lab.keys.shown().len(), 1, "there is one address in all");

    lab.services.silent();
    let no = lab.address(LocalServer::Other, "http://box.example").await;
    assert_eq!(
        no.unwrap_err(),
        (
            "Nothing answers at that address yet. Start the server, then try again.".into(),
            false
        )
    );
    lab.services.say(401, "");
    let no = lab
        .address(LocalServer::LmStudio, "http://box.example")
        .await;
    assert!(no.unwrap_err().0.starts_with("That server wants a key."));
    lab.services.say(200, "<html>");
    lab.services.say(200, "{}");
    let no = lab.address(LocalServer::Other, "http://box.example").await;
    assert!(no.unwrap_err().0.starts_with("Something answered"));
}

#[tokio::test]
async fn an_address_is_only_an_address() {
    let lab = lab();
    let long = format!("http://{}", "a".repeat(LONGEST_ADDRESS));
    for at in [
        "",
        "127.0.0.1:11434",
        "ftp://box.example",
        "file:///etc/passwd",
        "http://",
        "http://me:pass@box.example",
        "http://box.example?x=1",
        "http://box.example/#x",
        "http://box.example:0",
        &long,
    ] {
        let (said, _) = lab.address(LocalServer::Other, at).await.unwrap_err();
        assert!(said.starts_with("Use an address"), "{at}: {said}");
    }
    assert!(lab.services.asked().is_empty());
}

/// Anybody on the way could read it.
#[tokio::test]
async fn a_servers_key_never_crosses_a_network_in_the_open() {
    let lab = lab();
    let secret = key("made-up-0004");
    let add = |at: &'static str, key: Option<SecretString>| {
        let keys = lab.keys.clone();
        async move {
            let server = LocalServer::Other;
            keys.add_server(server, at, key.as_ref(), true).await
        }
    };
    for at in [
        "http://box.example",
        "http://192.168.1.4:8000",
        "http://127.0.0.1.example",
    ] {
        let no = add(at, Some(secret.clone())).await.unwrap_err();
        assert!(no.0.contains("only over https"), "{no:?}");
    }
    assert!(lab.services.asked().is_empty());
    for at in [
        "https://box.example",
        "http://localhost:8000",
        "http://[::1]:8000",
    ] {
        lab.services.say(200, r#"{"models":[]}"#);
        add(at, Some(secret.clone())).await.unwrap();
        let asked = lab.services.asked();
        assert_eq!(asked[0].1, "authorization: Bearer made-up-0004");
    }
    lab.services.say(200, r#"{"models":[]}"#);
    add("https://box.example", Some(secret.clone()))
        .await
        .unwrap();
    lab.services.asked();
    // The key is left as it is: it goes where it went before, and nowhere else.
    for at in [
        "http://box.example",
        "https://other.example",
        "https://box.example:8443",
    ] {
        let no = add(at, None).await.unwrap_err();
        assert!(no.0.starts_with("The saved key is for box.example.") && !no.1);
    }
    assert!(lab.services.asked().is_empty());
    assert_eq!(lab.keys.shown()[0].shown, "https://box.example");
    lab.services.say(200, r#"{"data":[]}"#);
    add("https://box.example/v1", None).await.unwrap();
    let asked = lab.services.asked();
    assert_eq!(asked[0].1, "authorization: Bearer made-up-0004");
    assert!(lab.keys.shown()[0].has_key);
    // Another kind of server is another server.
    lab.services.say(200, r#"{"models":[]}"#);
    lab.address(LocalServer::Ollama, "http://box.example")
        .await
        .unwrap();
    assert!(!lab.keys.shown()[0].has_key);
}

/// The person closed the card while the service was asked.
#[tokio::test]
async fn what_was_stopped_meanwhile_is_not_kept() {
    let lab = lab();
    let keys = lab.keys.clone();
    *lock(&lab.services.meanwhile) = Some(Box::new(move || {
        keys.begin(None);
    }));
    lab.services.say(200, "{}");
    lab.add(KeyService::Anthropic, ANTHROPIC).await.unwrap_err();
    assert!(lab.keys.shown().is_empty() && !lab.file().exists());
}

/// The person took it away while another one was tried in its place.
#[tokio::test]
async fn what_was_removed_meanwhile_stays_away() {
    let lab = lab();
    for (removed, is_kept) in [(KeyService::Anthropic, false), (KeyService::Gemini, true)] {
        let keys = lab.keys.clone();
        *lock(&lab.services.meanwhile) = Some(Box::new(move || {
            keys.remove(removed).unwrap();
        }));
        lab.services.say(200, "{}");
        let added = lab.add(KeyService::Anthropic, ANTHROPIC).await;
        assert_eq!(added.is_ok(), is_kept);
        assert_eq!(lab.keys.shown().len(), usize::from(is_kept));
    }
}

#[tokio::test]
async fn looking_again_changes_only_what_came_of_it() {
    let lab = lab();
    lab.services.say(200, "{}");
    lab.add(KeyService::Anthropic, ANTHROPIC).await.unwrap();
    lab.services.say(401, "");
    lab.keys.check(KeyService::Anthropic).await;
    assert_eq!(lab.keys.shown()[0].check, KeyCheck::Refused);
    // One that took its place meanwhile isn't said to be refused.
    let keys = lab.keys.clone();
    *lock(&lab.services.meanwhile) = Some(Box::new(move || {
        let other = Kept {
            key: Some(key("sk-ant-another-made-up-0005")),
            check: Some(KeyCheck::Works),
            ..Kept::default()
        };
        keys.change(|all| drop(all.insert(KeyService::Anthropic.into(), other)))
            .unwrap();
    }));
    lab.services.say(429, "");
    lab.keys.check(KeyService::Anthropic).await;
    assert_eq!(lab.keys.shown()[0].check, KeyCheck::Works);
    lab.keys.check(KeyService::OpenAi).await;
    assert_eq!(lab.services.asked().len(), 3);
}

#[tokio::test]
async fn opencode_gets_them_unless_the_person_has_set_their_own() {
    let lab = lab();
    for (service, text) in [
        (KeyService::Anthropic, ANTHROPIC),
        (KeyService::OpenRouter, OPENROUTER),
        (KeyService::Gemini, "AIza-made-up-for-tests"),
    ] {
        lab.services.say(200, "{}");
        lab.add(service, text).await.unwrap();
    }
    let gets = |has: &[(&str, &str)]| {
        let gets = lab.keys.for_opencode(&env(has));
        let names: Vec<_> = gets.iter().map(|(name, _)| name.clone()).collect();
        names.join(" ")
    };
    assert_eq!(
        gets(&[]),
        "OPENROUTER_API_KEY ANTHROPIC_API_KEY GEMINI_API_KEY"
    );
    let own = [
        ("ANTHROPIC_API_KEY", "theirs"),
        ("GOOGLE_API_KEY", "theirs"),
    ];
    assert_eq!(gets(&own), "OPENROUTER_API_KEY");
    assert!(gets(&[("ANTHROPIC_API_KEY", " ")]).contains("ANTHROPIC"));
}

#[tokio::test]
async fn opencode_is_told_only_of_a_server_it_would_not_find() {
    let config = |at: &str, has_key| {
        let config = super::config(&address(at).unwrap(), has_key);
        config.map(|text| serde_json::from_str::<serde_json::Value>(&text).unwrap())
    };
    for at in [
        "http://127.0.0.1:11434",
        "http://localhost:1234/v1",
        "http://localhost:11434/",
    ] {
        assert_eq!(config(at, false), None, "{at}");
    }
    let is = |id: &str, base: &str| {
        Some(serde_json::json!({ "providers": { id: { "settings": { "baseURL": base } } } }))
    };
    let mini = "http://mini.example:11434";
    assert_eq!(
        config(mini, false),
        is("ollama", "http://mini.example:11434/v1")
    );
    let https = "https://mini.example:1234/v1";
    assert_eq!(config(https, false), is("lmstudio", https));
    let with_key = config("http://127.0.0.1:11434", true).unwrap();
    let names = &with_key["providers"]["ollama"]["env"];
    assert_eq!(names, &serde_json::json!(["AERE_LOCAL_MODEL_KEY"]));

    let lab = lab();
    lab.services.say(200, r#"{"models":[]}"#);
    let secret = key("made-up-0004");
    let server = LocalServer::Other;
    let add = lab
        .keys
        .add_server(server, "https://box.example", Some(&secret), false);
    add.await.unwrap();
    let gets = lab.keys.for_opencode(&HashMap::new());
    assert_eq!(gets[0].0, CONFIG);
    assert!(
        !gets[0].1.contains("made-up"),
        "the key has a place of its own"
    );
    assert_eq!(gets[1], (SERVER_KEY.into(), "made-up-0004".into()));
    for own in [CONFIG, CONFIG_FILE] {
        assert!(lab.keys.for_opencode(&env(&[(own, "{}")])).is_empty());
    }
}

#[tokio::test]
async fn servers_of_this_computer_are_found_by_asking_them() {
    let lab = lab();
    assert!(lab.keys.found().await.is_empty());
    let mut asked: Vec<_> = lab.services.asked().into_iter().map(|one| one.0).collect();
    asked.sort();
    let addresses = [
        "GET http://127.0.0.1:11434/api/tags",
        "GET http://127.0.0.1:1234/api/tags",
    ];
    assert_eq!(asked, addresses);
    // (They are asked at once.)
    lock(&lab.services.at).push((":11434/api/tags", r#"{"models":[{}]}"#));
    assert_eq!(lab.keys.found().await, [LocalServer::Ollama]);
}

/// Whoever looks at the page sees whether it runs. A key isn't sent for that.
#[tokio::test]
async fn a_server_that_was_added_is_looked_at_again_unless_it_has_a_key() {
    let lab = lab();
    for (key, is_asked) in [(None, true), (Some(key("made-up-0004")), false)] {
        let server = LocalServer::Other;
        lab.services.say(200, r#"{"models":[{}]}"#);
        let added = lab
            .keys
            .add_server(server, "https://box.example", key.as_ref(), false);
        added.await.unwrap();
        lab.services.asked();
        lab.keys.looks_at_server().await;
        assert_eq!(!lab.services.asked().is_empty(), is_asked);
        let check = match is_asked {
            true => KeyCheck::NotRunning,
            false => KeyCheck::Models(1),
        };
        assert_eq!(lab.keys.shown()[0].check, check);
    }
}

#[test]
fn a_file_that_makes_no_sense_is_no_keys() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("keys.json");
    std::fs::write(&file, "{").unwrap();
    assert!(Keys::new(Some(file), None).shown().is_empty());
}

#[tokio::test]
async fn what_a_newer_one_kept_is_still_there_after_a_change() {
    let lab = lab();
    std::fs::create_dir_all(lab.file().parent().unwrap()).unwrap();
    std::fs::write(lab.file(), r#"{"of_tomorrow":{"key":"made-up-0005"}}"#).unwrap();
    let keys = Keys::new(Some(lab.file()), Some(lab.services.clone()));
    assert!(keys.shown().is_empty());
    lab.services.say(200, "{}");
    let anthropic = key(ANTHROPIC);
    keys.add(KeyService::Anthropic, &anthropic, false)
        .await
        .unwrap();
    let text = std::fs::read_to_string(lab.file()).unwrap();
    assert!(text.contains("of_tomorrow") && text.contains("made-up-0005"));
    let again = Keys::new(Some(lab.file()), None);
    assert_eq!(again.shown().len(), 1);
}

/// Nothing is written over a file that can't be read, and what can't be saved isn't used either.
#[tokio::test]
async fn a_key_that_cannot_be_saved_is_said_and_not_kept() {
    let anthropic = key(ANTHROPIC);
    // A folder in the file's place, and a file in the folder's.
    for is_folder in [true, false] {
        let lab = lab();
        let folder = lab.file().parent().unwrap().to_owned();
        match is_folder {
            true => std::fs::create_dir_all(lab.file()).unwrap(),
            false => std::fs::write(folder, "").unwrap(),
        }
        let keys = Keys::new(Some(lab.file()), Some(lab.services.clone()));
        lab.services.say(200, "{}");
        let no = keys.add(KeyService::Anthropic, &anthropic, false).await;
        let no = no.unwrap_err();
        assert_eq!(no.0, "The key couldn't be saved on this computer.");
        assert!(keys.shown().is_empty());
        assert!(keys.for_opencode(&HashMap::new()).is_empty());
    }
}

#[cfg(unix)]
mod given;
#[cfg(unix)]
mod own;

/// The browser, sent back by OpenRouter.
async fn visit(page: &str, with: &str) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let page = Url::parse(page).unwrap();
    let back = page.query_pairs().find(|(name, _)| name == "callback_url");
    let back = Url::parse(&back.unwrap().1).unwrap();
    assert_eq!(back.host_str(), Some("127.0.0.1"));
    let mut line = tokio::net::TcpStream::connect(("127.0.0.1", back.port().unwrap()))
        .await
        .unwrap();
    let ask = format!("GET {}{with} HTTP/1.1\r\nHost: x\r\n\r\n", back.path());
    line.write_all(ask.as_bytes()).await.unwrap();
    let mut said = String::new();
    line.read_to_string(&mut said).await.unwrap();
    said
}

async fn connected(keys: &Keys) -> Result<(), String> {
    tokio::time::timeout(EVER, keys.connected()).await.unwrap()
}

#[tokio::test]
async fn openrouter_is_connected_in_the_browser() {
    let lab = lab();
    let page = lab.keys.connect().await.unwrap();
    assert!(page.starts_with("https://openrouter.ai/auth?callback_url="));
    assert!(page.contains("&limit=10&") && page.contains("&code_challenge_method=S256&"));
    let of_page = |name: &str| {
        let page = Url::parse(&page).unwrap();
        let mut pairs = page.query_pairs().into_owned();
        pairs.find(|(one, _)| one == name).unwrap().1
    };
    let ends = chrono::DateTime::parse_from_rfc3339(&of_page("expires_at")).unwrap();
    let days = (ends.to_utc() - chrono::Utc::now()).num_hours();
    assert!((29 * 24..=30 * 24).contains(&days), "{days}");
    // Somebody else, who doesn't know the way.
    assert!(
        visit(&page, "x?code=stolen")
            .await
            .starts_with("HTTP/1.1 404")
    );
    lab.services
        .say(200, &format!(r#"{{"key":"{OPENROUTER}"}}"#));
    lab.services.say(200, "{}");
    assert!(visit(&page, "?code=c0de").await.starts_with("HTTP/1.1 200"));
    connected(&lab.keys).await.unwrap();
    let one = &lab.keys.shown()[0];
    assert!(one.is_connected && one.check == KeyCheck::Works);

    let asked = lab.services.asked();
    assert_eq!(asked[0].0, "POST https://openrouter.ai/api/v1/auth/keys");
    let body: serde_json::Value = serde_json::from_str(&asked[0].1).unwrap();
    assert_eq!(body["code"], "c0de");
    // The word is the one the page was asked with, and wasn't in it.
    let word = body["code_verifier"].as_str().unwrap();
    assert!(!page.contains(word) && !asked[0].2.contains(word));
    use base64::Engine as _;
    let hash = <sha2::Sha256 as sha2::Digest>::digest(word);
    let hash = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash);
    assert_eq!(of_page("code_challenge"), hash);
    assert_eq!(asked[1].0, "GET https://openrouter.ai/api/v1/key");
}

#[tokio::test]
async fn a_key_openrouter_made_is_lost_only_if_it_refuses_it() {
    for (status, kept) in [(429, true), (401, false)] {
        let lab = lab();
        let page = lab.keys.connect().await.unwrap();
        lab.services
            .say(200, &format!(r#"{{"key":"{OPENROUTER}"}}"#));
        lab.services.say(status, "");
        visit(&page, "?code=c0de").await;
        assert_eq!(connected(&lab.keys).await.is_ok(), kept);
        assert_eq!(lab.keys.shown().len(), usize::from(kept));
    }
}

#[tokio::test]
async fn it_is_said_when_nothing_was_connected() {
    let lab = lab();
    let page = lab.keys.connect().await.unwrap();
    visit(&page, "?error=access_denied").await;
    let no = connected(&lab.keys).await.unwrap_err();
    assert_eq!(no, "The sign-in was declined in the browser.");
    for (status, body) in [(403, ""), (200, "{}"), (200, r#"{"key":"nonsense"}"#)] {
        let page = lab.keys.connect().await.unwrap();
        lab.services.say(status, body);
        visit(&page, "?code=c0de").await;
        connected(&lab.keys).await.unwrap_err();
    }
    assert!(lab.keys.shown().is_empty());
}

#[tokio::test]
async fn cancelled_nobody_is_waited_for_any_more() {
    let lab = lab();
    connected(&lab.keys).await.unwrap_err();
    let page = lab.keys.connect().await.unwrap();
    let (keys, waits) = (lab.keys.clone(), lab.keys.connected());
    let (said, ()) = tokio::join!(waits, async {
        keys.begin(None);
    });
    assert_eq!(said.unwrap_err(), STOPPED);
    // The port is given back: that is a moment later.
    let back = Url::parse(&page).unwrap();
    let back = back.query_pairs().next().unwrap().1.into_owned();
    let port = Url::parse(&back).unwrap().port().unwrap();
    let closed = async {
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(EVER, closed).await.unwrap();
}

/// Programs of this computer that knock and say nothing don't keep the
/// browser out.
#[tokio::test]
async fn a_crowd_at_the_door_does_not_keep_the_browser_out() {
    let lab = lab();
    let page = lab.keys.connect().await.unwrap();
    let back = Url::parse(&page).unwrap();
    let back = back.query_pairs().next().unwrap().1.into_owned();
    let port = Url::parse(&back).unwrap().port().unwrap();
    let mut crowd = Vec::new();
    for _ in 0..openrouter::MOST_CALLERS + 8 {
        let one = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
        crowd.push(one.unwrap());
    }
    lab.services
        .say(200, &format!(r#"{{"key":"{OPENROUTER}"}}"#));
    lab.services.say(200, "{}");
    assert!(visit(&page, "?code=c0de").await.starts_with("HTTP/1.1 200"));
    connected(&lab.keys).await.unwrap();
}
