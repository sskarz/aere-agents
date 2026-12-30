// Changed for Aere Agents: new here.
//! OpenCode's plugins are packages of npm's, which the person names.

use super::*;
use loft_protocol::{AgentPackage, AgentPlugin};
use serde_json::Value;

/// How long npm's answer is new enough.
const KEPT_FOR: Duration = Duration::from_secs(3600);
/// How many it is asked for at a time.
const MOST: usize = 30;
const MOST_BYTES: u64 = 2 << 20;

/// npm's newest version of each, and when it was asked.
#[derive(Default)]
pub(super) struct Packages(Mutex<HashMap<String, (Instant, Option<String>)>>);

impl Packages {
    /// The newer version that npm has, when the settings name an older one.
    /// (One without a version is always the newest.)
    pub(super) fn newer(&self, plugin: &AgentPlugin) -> Option<String> {
        let have = plugin.version.as_ref()?;
        let known = lock(&self.0);
        let newest = known.get(&plugin.slug)?.1.clone()?;
        is_older(have, &newest).then_some(newest)
    }

    fn know(&self, name: &str, newest: Option<String>) {
        let mut known = lock(&self.0);
        // (What was known counts until npm says something else.)
        let before = known.get(name).and_then(|(_, before)| before.clone());
        known.insert(name.to_owned(), (Instant::now(), newest.or(before)));
    }
}

/// "@scope/name@1.2.0" without its version.
pub(super) fn name_of(typed: &str) -> &str {
    match typed
        .char_indices()
        .skip(1)
        .filter(|(_, c)| *c == '@')
        .last()
    {
        Some((at, _)) => &typed[..at],
        None => typed,
    }
}

/// Whether `typed` is a package's name, which a version may follow.
pub(super) fn check(typed: &str) -> Said<()> {
    let name = name_of(typed);
    let version = typed.get(name.len() + 1..);
    let is_low = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let is_word = |word: &str, first: &str| {
        let mut letters = word.chars();
        letters
            .next()
            .is_some_and(|c| is_low(c) || first.contains(c))
            && letters.all(|c| is_low(c) || "._~-".contains(c))
    };
    let is_name = match name.strip_prefix('@') {
        Some(scoped) => (scoped.split_once('/'))
            .is_some_and(|(scope, name)| is_word(scope, "~-") && is_word(name, "~")),
        None => is_word(name, "~"),
    };
    let is_version = version.is_none_or(|version| {
        version.starts_with(|c: char| c.is_ascii_alphanumeric())
            && (version.chars()).all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c))
    });
    if is_name && is_version && typed.len() <= 300 {
        return Ok(());
    }
    no("Type the name it has on npm, like opencode-plugin.")
}

/// npm's answer to `/<name>/<version>`.
fn read(said: &[u8], has_version: bool) -> Option<AgentPackage> {
    let said: Value = serde_json::from_slice(said).ok()?;
    let line = |text: &str| {
        let text = aere_kit::line(text, 300);
        (!text.is_empty()).then_some(text)
    };
    let text = |value: &Value| line(value.as_str()?);
    let (name, version) = (said["name"].as_str()?, said["version"].as_str()?);
    if version.is_empty() || check(&format!("{name}@{version}")).is_err() {
        return None;
    }
    // ("Ann <ann@example.com> (https://…)", or the same in parts.)
    let author = said["author"].as_str();
    let author = author.and_then(|author| line(author.split(['<', '(']).next()?));
    let maker = text(&said["author"]["name"]).or(author);
    Some(AgentPackage {
        id: match has_version {
            true => format!("{name}@{version}"),
            false => name.to_owned(),
        },
        name: name.to_owned(),
        version: version.to_owned(),
        summary: text(&said["description"]).unwrap_or_default(),
        maker: maker.or_else(|| text(&said["_npmUser"]["name"])),
    })
}

impl Core {
    /// Blocking.
    fn package(self: &Arc<Self>, typed: &str) -> Said<AgentPackage> {
        use aere_market::Failure;
        check(typed)?;
        let unreached = || Refusal("Aere couldn’t reach npm. Try again in a moment.".into());
        let web = self.opts().market_web.as_ref().ok_or_else(unreached)?;
        let name = name_of(typed);
        let version = typed.get(name.len() + 1..);
        // ("@scope/name" is one part of the address.)
        let address = format!(
            "https://registry.npmjs.org/{}/{}",
            name.replace('/', "%2F"),
            version.unwrap_or("latest").replace('+', "%2B")
        );
        let mut answer = Vec::new();
        let asked = web.get(&address, MOST_BYTES, &mut answer, &|| false);
        match asked {
            Ok(()) => {}
            Err(Failure::NotThere) => return no(format!("npm has nothing called {typed}.")),
            Err(_) => return Err(unreached()),
        }
        let found = read(&answer, version.is_some());
        // (Never another one than was asked for.)
        let found = found.filter(|found| found.name == name);
        let found = found.ok_or_else(|| Refusal("Aere can’t read npm’s answer.".into()))?;
        // (Only the newest says whether there is a newer one.)
        if version.is_none() {
            (self.board.packages).know(name, Some(found.version.clone()));
        }
        Ok(found)
    }

    pub(crate) async fn find_agent_package(self: &Arc<Self>, name: String) -> CoreResult<Response> {
        let agent = HarnessId(HarnessId::OPENCODE.into());
        self.check_used(&agent).map_err(|why| refused(why.0))?;
        let core = self.clone();
        let found = aside(move || core.package(name.trim())).await?;
        let package = found.map_err(|why| refused(why.0))?;
        Ok(Response::AgentPackage { package })
    }

    /// The newest version of each that OpenCode has, asked for once an hour.
    /// Blocking.
    pub(super) fn check_packages(self: &Arc<Self>) {
        let agent = HarnessId(HarnessId::OPENCODE.into());
        // (What it has is being read.)
        let begun = Instant::now();
        while self.see(&agent, |seen| seen.phase == AgentPhase::Loading) {
            if begun.elapsed() > LATELY {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let plugins = self.seen_of(&agent).setup.plugins;
        let mut is_new = false;
        for plugin in plugins.iter().take(MOST) {
            let is_due = {
                let known = lock(&self.board.packages.0);
                let at = known.get(&plugin.slug).map(|(at, _)| at.elapsed());
                at.is_none_or(|age| age > KEPT_FOR)
            };
            // (One without a version needs no question.)
            let is_asked = plugin.marketplace.as_deref() == Some("npm") && plugin.version.is_some();
            if !is_asked || !is_due || !self.is_used(&agent) {
                continue;
            }
            self.board.packages.know(&plugin.slug, None);
            _ = self.package(&plugin.slug);
            is_new |= self.board.packages.newer(plugin).is_some();
        }
        if is_new {
            self.tell_of(&agent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_package_s_name_is_nothing_else() {
        for good in [
            "opencode-plugin",
            "@a/b",
            "@a-b/c.d@1.2.0-beta.1",
            "x@next",
            "~x",
        ] {
            assert!(check(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "-x",
            "A",
            "a/b",
            "../x",
            "@a",
            "@a/b/c",
            "a@",
            "a@-1",
            "a b",
            "https://x",
            "a@1/2",
            "a?b",
            "a@b@c",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        assert_eq!(name_of("@a/b@1.0"), "@a/b");
        assert_eq!(name_of("@a/b"), "@a/b");
        assert_eq!(name_of("a@next"), "a");
    }

    #[test]
    fn npm_s_answer_is_read() {
        let said = json!({
            "name": "@a/b", "version": "1.2.0", "description": "Does\n this",
            "author": "Ann <ann@example.com> (https://example.com)",
        });
        let read = |said: &Value, has| read(said.to_string().as_bytes(), has);
        let found = read(&said, true).unwrap();
        assert_eq!((&*found.id, &*found.summary), ("@a/b@1.2.0", "Does this"));
        assert_eq!(found.maker.as_deref(), Some("Ann"));
        let by_npm = json!({"name": "b", "version": "1.0.0", "_npmUser": {"name": "bob"}});
        let found = read(&by_npm, false).unwrap();
        assert_eq!((&*found.id, found.maker.as_deref()), ("b", Some("bob")));
        assert!(read(&json!({"name": "--x", "version": "1"}), false).is_none());
        assert!(read(&json!({"error": "no"}), false).is_none());
    }
}
