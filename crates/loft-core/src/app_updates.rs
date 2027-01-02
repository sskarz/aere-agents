// Changed for Aere Agents: new here.
//! Checking whether a newer Aere Agents is out, against the signed feed that
//! `packaging/update-feed/make_appcast.py` writes.
//!
//! Nothing is downloaded or installed here: the whole feed inventory is
//! checked against the public key built into the app, its date cannot go
//! backwards from one seen before, and the newest version is compared with
//! this build's. Nothing here runs until the person presses Check for Updates,
//! or `[updates] check_automatically` is on.

use crate::Core;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use loft_protocol::UpdateCheck;
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use std::cmp::Ordering;
use std::path::Path;

/// The feed at the root of the public repository's `main` branch (like
/// today's app: GitHub's "latest release" leaves out pre-releases).
pub(crate) const FEED_URL: &str =
    "https://raw.githubusercontent.com/sskarz/aere-agents/main/appcast.xml";
/// The owner's Ed25519 public key (the same one today's Aere apps use).
pub(crate) const FEED_PUBLIC_KEY: &str = "TYqi+JyRwLFfFjnX47fQVeNKpnU3wVFDST7m8pF/i/s=";
/// Items beyond this many make the whole feed invalid.
const MOST_ITEMS: usize = 64;
/// Deepest XML nesting accepted.
const MAX_DEPTH: usize = 16;
/// Longest text of one signed field.
const MAX_FIELD_CHARS: usize = 2048;
/// The header line of the canonical signed inventory.
const FEED_HEADER: &str = "aere-agents feed v2";

#[derive(Clone, Debug, Eq, PartialEq)]
enum Pre {
    Numeric(u64),
    Text(String),
}

impl Ord for Pre {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Text(a), Self::Text(b)) => a.as_bytes().cmp(b.as_bytes()),
        }
    }
}

impl PartialOrd for Pre {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A parsed SemVer release version. Build metadata is validated and ignored
/// for precedence, as SemVer requires.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<Pre>,
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn numeric_id(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if text.len() > 1 && text.starts_with('0') {
        return None;
    }
    text.parse().ok()
}

fn valid_identifiers(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

/// Parses a strict SemVer 2.0.0 version: `major.minor.patch[-pre][+build]`.
pub(crate) fn parse_version(raw: &str) -> Option<Version> {
    let text = raw.trim();
    if raw != text || text.is_empty() || text.len() > 128 || !text.is_ascii() {
        return None;
    }
    let core_pre = match text.split_once('+') {
        Some((left, right)) => {
            if !valid_identifiers(right) {
                return None;
            }
            left
        }
        None => text,
    };
    let (core, pre) = match core_pre.split_once('-') {
        Some((left, right)) => (left, Some(right)),
        None => (core_pre, None),
    };
    let mut numbers = core.split('.');
    let major = numeric_id(numbers.next()?)?;
    let minor = numeric_id(numbers.next()?)?;
    let patch = numeric_id(numbers.next()?)?;
    if numbers.next().is_some() {
        return None;
    }
    let pre = match pre {
        None => Vec::new(),
        Some(text) if text.is_empty() => return None,
        Some(text) if !valid_identifiers(text) => return None,
        Some(text) => {
            let mut parts = Vec::new();
            for part in text.split('.') {
                if part.bytes().all(|byte| byte.is_ascii_digit()) {
                    parts.push(Pre::Numeric(numeric_id(part)?));
                } else {
                    parts.push(Pre::Text(part.to_owned()));
                }
            }
            parts
        }
    };
    Some(Version {
        major,
        minor,
        patch,
        pre,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    generated: DateTime<Utc>,
    version: Version,
    version_text: String,
}

pub(crate) fn read_seen(path: &Path) -> Option<Seen> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let generated = DateTime::parse_from_rfc3339(lines.next()?.trim())
        .ok()?
        .with_timezone(&Utc);
    let version_text = lines.next()?.trim().to_owned();
    let version = parse_version(&version_text)?;
    Some(Seen {
        generated,
        version,
        version_text,
    })
}

pub(crate) fn write_seen(path: &Path, seen: &Seen) -> std::io::Result<()> {
    let text = format!("{}\n{}\n", seen.generated.to_rfc3339(), seen.version_text);
    if let Some(dir) = path.parent() {
        loft_config::private_dir(dir)?;
    }
    loft_config::replace_private(path, text.as_bytes())
}

#[derive(Default)]
struct RawItem {
    version: Option<String>,
    build: Option<String>,
    url: Option<String>,
    length: Option<String>,
}

#[derive(Default)]
struct RawFeed {
    title: Option<String>,
    generated: Option<String>,
    signature: Option<String>,
    items: Vec<RawItem>,
}

fn set_once(slot: &mut Option<String>, value: &str) -> Option<()> {
    if value.is_empty() || value.len() > MAX_FIELD_CHARS || value.chars().any(char::is_control) {
        return None;
    }
    if slot.replace(value.to_owned()).is_some() {
        return None;
    }
    Some(())
}

fn append_text(text: &mut String, part: &str) -> Option<()> {
    if text.len().saturating_add(part.len()) > MAX_FIELD_CHARS {
        return None;
    }
    text.push_str(part);
    Some(())
}

/// Parses a complete feed document. Any truncation, mismatched end tag,
/// trailing element, duplicate field, or more than [`MOST_ITEMS`] items makes
/// the whole feed invalid.
fn parse_feed(xml: &str) -> Option<RawFeed> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut stack: Vec<String> = Vec::new();
    let mut feed = RawFeed::default();
    let mut item: Option<RawItem> = None;
    let mut text = String::new();
    let mut saw_rss = false;
    let mut saw_channel = false;
    let mut closed_root = false;
    loop {
        match reader.read_event().ok()? {
            Event::Start(event) => {
                if closed_root || stack.len() >= MAX_DEPTH {
                    return None;
                }
                let name = event.name().0;
                let parent = stack.last().map(String::as_str);
                match (parent, name) {
                    (None, "rss") => {
                        if saw_rss {
                            return None;
                        }
                        saw_rss = true;
                    }
                    (Some("rss"), "channel") => {
                        if saw_channel {
                            return None;
                        }
                        saw_channel = true;
                    }
                    (Some("channel"), "item") => {
                        if item.is_some() || feed.items.len() >= MOST_ITEMS {
                            return None;
                        }
                        item = Some(RawItem::default());
                    }
                    (Some("item"), "enclosure") => {
                        let current = item.as_mut()?;
                        for attr in event.attributes().with_checks(false) {
                            let attr = attr.ok()?;
                            let value = attr
                                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                                .ok()?;
                            let value = value.trim().to_owned();
                            match attr.key.0 {
                                "url" => {
                                    if current.url.replace(value).is_some() {
                                        return None;
                                    }
                                }
                                "length" => {
                                    if current.length.replace(value).is_some() {
                                        return None;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    (None, _) => return None,
                    (Some("rss" | "channel" | "item"), _) => {}
                    _ => return None,
                }
                stack.push(name.to_owned());
                text.clear();
            }
            Event::End(event) => {
                let name = event.name().0;
                let expected = stack.pop()?;
                if expected != name {
                    return None;
                }
                let trimmed = text.trim();
                let parent = stack.last().map(String::as_str);
                match (parent, name) {
                    (None, "rss") => closed_root = true,
                    (Some("rss"), "channel") => {}
                    (Some("channel"), "title") => set_once(&mut feed.title, trimmed)?,
                    (Some("channel"), "aere:generated") => {
                        set_once(&mut feed.generated, trimmed)?;
                    }
                    (Some("channel"), "aere:signature") => {
                        set_once(&mut feed.signature, trimmed)?;
                    }
                    (Some("channel"), "item") => {
                        feed.items.push(item.take()?);
                    }
                    (Some("item"), "sparkle:version") => {
                        set_once(&mut item.as_mut()?.build, trimmed)?;
                    }
                    (Some("item"), "sparkle:shortVersionString") => {
                        set_once(&mut item.as_mut()?.version, trimmed)?;
                    }
                    _ => {}
                }
                text.clear();
            }
            Event::Text(event) => append_text(&mut text, &event.xml10_content())?,
            Event::CData(data) => append_text(&mut text, &String::from_utf8_lossy(&data))?,
            Event::GeneralRef(reference) => {
                if let Ok(Some(ch)) = reference.resolve_char_ref() {
                    if text.len() + ch.len_utf8() > MAX_FIELD_CHARS {
                        return None;
                    }
                    text.push(ch);
                } else if let Some(part) = quick_xml::escape::resolve_predefined_entity(&reference)
                {
                    append_text(&mut text, part)?;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !saw_rss || !saw_channel || !closed_root || !stack.is_empty() || item.is_some() {
        return None;
    }
    Some(feed)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Item {
    version_text: String,
    version: Version,
    build: String,
    url: String,
    length: String,
}

fn signed_payload(app_name: &str, generated: &str, items: &[Item]) -> String {
    let mut out = format!("{FEED_HEADER}\n{app_name}\n{generated}\n{}\n", items.len());
    for item in items {
        out.push_str(&item.version_text);
        out.push('\n');
        out.push_str(&item.build);
        out.push('\n');
        out.push_str(&item.url);
        out.push('\n');
        out.push_str(&item.length);
        out.push('\n');
    }
    out
}

fn clean_field(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_FIELD_CHARS && !value.chars().any(char::is_control)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CheckOutcome {
    pub check: UpdateCheck,
    pub seen: Option<Seen>,
}

fn unavailable(message: &str) -> CheckOutcome {
    CheckOutcome {
        check: UpdateCheck::Unavailable {
            message: message.into(),
        },
        seen: None,
    }
}

/// Reads `xml`, checks its complete signed inventory, checks that it isn't
/// older than `seen`, and says whether it offers a newer build than `current`.
pub(crate) fn check_with(
    xml: &str,
    current: &str,
    public_key: &str,
    seen: Option<&Seen>,
    now: DateTime<Utc>,
) -> CheckOutcome {
    let Some(feed) = parse_feed(xml) else {
        return unavailable("The update feed couldn't be read.");
    };
    let Some(title) = feed.title.as_deref() else {
        return unavailable("The update feed has no app name.");
    };
    let Some(generated_text) = feed.generated.as_deref() else {
        return unavailable("The update feed has no date.");
    };
    let Some(signature) = feed.signature.as_deref() else {
        return unavailable("The update feed isn't signed by Aere.");
    };
    if !clean_field(title) || !clean_field(generated_text) || !clean_field(signature) {
        return unavailable("The update feed has malformed metadata.");
    }
    if feed.items.is_empty() {
        return unavailable("The update feed has no version.");
    }
    let mut items = Vec::with_capacity(feed.items.len());
    for raw in feed.items {
        let Some(version_text) = raw.version else {
            return unavailable("The update feed item has no version.");
        };
        let Some(build) = raw.build else {
            return unavailable("The update feed item has no build.");
        };
        let Some(url) = raw.url else {
            return unavailable("The update feed item has no download address.");
        };
        let Some(length) = raw.length else {
            return unavailable("The update feed item has no size.");
        };
        if !clean_field(&version_text)
            || !clean_field(&build)
            || !clean_field(&url)
            || !clean_field(&length)
        {
            return unavailable("The update feed has malformed metadata.");
        }
        let Some(version) = parse_version(&version_text) else {
            return unavailable("The update feed has an invalid version.");
        };
        if !url.starts_with("https://") || url.len() > MAX_FIELD_CHARS {
            return unavailable("The update feed has an invalid download address.");
        }
        if !length.bytes().all(|byte| byte.is_ascii_digit())
            || length.is_empty()
            || length.len() > 20
            || matches!(length.parse::<u64>(), Ok(0) | Err(_))
        {
            return unavailable("The update feed has an invalid size.");
        }
        items.push(Item {
            version_text,
            version,
            build,
            url,
            length,
        });
    }
    let payload = signed_payload(title, generated_text, &items);
    if !aere_secure::verifies(payload.as_bytes(), public_key, signature) {
        return unavailable("The update feed isn't signed by Aere.");
    }
    let generated = match DateTime::parse_from_rfc2822(generated_text) {
        Ok(date) => date.with_timezone(&Utc),
        Err(_) => return unavailable("The update feed has an invalid date."),
    };
    if generated > now + ChronoDuration::days(1) {
        return unavailable("The update feed's date is in the future.");
    }
    if generated < now - ChronoDuration::days(30) {
        return unavailable("The update feed is too old to confirm the latest version.");
    }
    let Some((newest_text, newest)) = items
        .iter()
        .map(|item| (&item.version_text, &item.version))
        .max_by(|left, right| left.1.cmp(right.1))
    else {
        return unavailable("The update feed has no version.");
    };
    let Some(current_version) = parse_version(current) else {
        return unavailable("This build's version isn't supported.");
    };
    if let Some(seen) = seen
        && (generated < seen.generated || newest < &seen.version)
    {
        return unavailable("The update feed is older than one seen before.");
    }
    let seen = Some(Seen {
        generated,
        version: (*newest).clone(),
        version_text: (*newest_text).clone(),
    });
    let as_of = generated.format("%Y-%m-%d").to_string();
    let check = match newest.cmp(&current_version) {
        Ordering::Greater => UpdateCheck::Available {
            version: (*newest_text).clone(),
            as_of,
        },
        Ordering::Equal | Ordering::Less => UpdateCheck::UpToDate {
            version: current.to_owned(),
            as_of,
        },
    };
    CheckOutcome { check, seen }
}

impl Core {
    /// What the last check found, without asking anyone.
    pub(crate) fn update_status(&self) -> UpdateCheck {
        self.remembered_update().unwrap_or_default()
    }

    fn remembered_update(&self) -> Option<UpdateCheck> {
        let remembered = self.update_check.lock().unwrap_or_else(|e| e.into_inner());
        remembered.clone()
    }

    fn remembers_update(&self, check: &UpdateCheck) {
        *self.update_check.lock().unwrap_or_else(|e| e.into_inner()) = Some(check.clone());
    }

    /// Checks the signed feed (unless `automatic` and the setting is off),
    /// remembers the answer, and returns it. One check runs at a time, and an
    /// automatic one reuses the result already held.
    pub async fn check_for_updates(&self, automatic: bool) -> UpdateCheck {
        if automatic && !self.update_auto_at_start {
            return self.update_status();
        }
        let _one_at_a_time = self.update_gate.lock().await;
        if automatic {
            // The setting is read again after waiting for another check.
            if !self.update_auto_at_start || !self.config().updates.check_automatically {
                return self.update_status();
            }
            if let Some(done) = self.remembered_update() {
                return done;
            }
        }
        let Some(fetch) = self.opts().fetch.clone() else {
            let check = UpdateCheck::Unavailable {
                message: "Updates aren't available in this build.".into(),
            };
            self.remembers_update(&check);
            return check;
        };
        let seen = self
            .update_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let current = env!("CARGO_PKG_VERSION").to_owned();
        let outcome = tokio::task::spawn_blocking(move || match fetch(FEED_URL) {
            Ok(xml) => check_with(&xml, &current, FEED_PUBLIC_KEY, seen.as_ref(), Utc::now()),
            Err(_) => unavailable("Couldn't reach the update feed."),
        })
        .await
        .unwrap_or_else(|_| unavailable("The update check couldn't finish."));
        if let Some(fresh) = &outcome.seen {
            *self.update_seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fresh.clone());
            if let Some(paths) = self.opts().paths.as_ref()
                && let Err(err) = write_seen(&paths.private_dir().join("update-seen"), fresh)
            {
                tracing::warn!(%err, "update freshness wasn't saved");
            }
        }
        self.remembers_update(&outcome.check);
        outcome.check
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    const TEST_KEY: &str = "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=";
    const TEST_SIGNATURE: &str =
        "QdAzo3oLDJ6bJR1+9dsrOMuv+nASpUqmSp8MX5gV6+1I+mNQdeYlR/31Lj9KZLV8wd+LbwfL7MEutmKGCBOCBw==";
    const TEST_FEED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" xmlns:aere="https://github.com/sskarz/aere-agents/update-feed">
  <channel>
    <title>Aere Agents</title>
    <aere:generated>Fri, 01 Jan 2027 00:00:00 GMT</aere:generated>
    <aere:signature>QdAzo3oLDJ6bJR1+9dsrOMuv+nASpUqmSp8MX5gV6+1I+mNQdeYlR/31Lj9KZLV8wd+LbwfL7MEutmKGCBOCBw==</aere:signature>
    <item>
      <title>Version 0.0.2</title>
      <pubDate>Fri, 01 Jan 2027 00:00:00 GMT</pubDate>
      <sparkle:version>0.0.2</sparkle:version>
      <sparkle:shortVersionString>0.0.2</sparkle:shortVersionString>
      <enclosure url="https://example.test/Aere-Agents-0.0.2-macos-arm64.dmg" length="42" type="application/octet-stream"/>
    </item>
  </channel>
</rss>"#;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2027-01-02T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn check(xml: &str, current: &str) -> UpdateCheck {
        check_with(xml, current, TEST_KEY, None, now()).check
    }

    #[test]
    fn verifies_the_rfc_8032_vector() {
        let key = STANDARD.encode([
            0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64,
            0x07, 0x3a, 0x0e, 0xe1, 0x72, 0xf5, 0x2a, 0x98, 0xcd, 0x48, 0x8f, 0x19, 0x22, 0x6c,
            0xc0, 0x97, 0x0e, 0x1d,
        ]);
        let signature = "5VZDAMNgrHKQhuLMgG6CioSHfx645dl02HPgZSJJAVVfuIIVkKM7rMYeOXAc+bRr0lv18FlbviRlUUFDjnoQCw==";
        assert!(aere_secure::verifies(b"", &key, signature));
        assert!(!aere_secure::verifies(b"x", &key, signature));
    }

    #[test]
    fn a_signed_newer_item_is_available_and_an_older_one_is_up_to_date() {
        let newer = check_with(TEST_FEED, "0.0.1", TEST_KEY, None, now());
        assert_eq!(
            newer.check,
            UpdateCheck::Available {
                version: "0.0.2".into(),
                as_of: "2027-01-01".into(),
            }
        );
        assert!(newer.seen.is_some());
        assert_eq!(
            check(TEST_FEED, "0.0.2"),
            UpdateCheck::UpToDate {
                version: "0.0.2".into(),
                as_of: "2027-01-01".into(),
            }
        );
        assert_eq!(
            check(TEST_FEED, "0.0.3"),
            UpdateCheck::UpToDate {
                version: "0.0.3".into(),
                as_of: "2027-01-01".into(),
            }
        );
    }

    #[test]
    fn an_older_feed_is_refused_once_a_newer_one_was_seen() {
        let first = check_with(TEST_FEED, "0.0.1", TEST_KEY, None, now());
        let fresh = first.seen.expect("valid feed is fresh");
        let same = check_with(TEST_FEED, "0.0.1", TEST_KEY, Some(&fresh), now());
        assert_eq!(same.check, first.check);
        let newer_date = Seen {
            generated: fresh.generated + ChronoDuration::days(1),
            version: fresh.version.clone(),
            version_text: fresh.version_text.clone(),
        };
        assert!(matches!(
            check_with(TEST_FEED, "0.0.1", TEST_KEY, Some(&newer_date), now()).check,
            UpdateCheck::Unavailable { .. }
        ));
        let newer_version = Seen {
            generated: fresh.generated,
            version: parse_version("0.0.3").unwrap(),
            version_text: "0.0.3".into(),
        };
        let stale = check_with(TEST_FEED, "0.0.1", TEST_KEY, Some(&newer_version), now());
        assert!(matches!(stale.check, UpdateCheck::Unavailable { .. }));
        assert!(stale.seen.is_none());
    }

    #[test]
    fn incomplete_or_unsigned_feeds_are_refused() {
        let unsigned = TEST_FEED.replace(TEST_SIGNATURE, "");
        assert!(matches!(
            check(&unsigned, "0.0.1"),
            UpdateCheck::Unavailable { .. }
        ));
        let changed = TEST_FEED.replace("0.0.2", "0.0.1");
        assert!(matches!(
            check(&changed, "0.0.1"),
            UpdateCheck::Unavailable { .. }
        ));
        let other_key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert!(matches!(
            check_with(TEST_FEED, "0.0.1", other_key, None, now()).check,
            UpdateCheck::Unavailable { .. }
        ));
        let unclosed = TEST_FEED.replace("</rss>", "");
        assert!(matches!(
            check(&unclosed, "0.0.1"),
            UpdateCheck::Unavailable { .. }
        ));
        let broken_tag = TEST_FEED.replace("</sparkle:version>", "");
        assert!(matches!(
            check(&broken_tag, "0.0.1"),
            UpdateCheck::Unavailable { .. }
        ));
        let extra = TEST_FEED.replace(
            "</channel>",
            "<item><sparkle:version>9.9.9</sparkle:version><sparkle:shortVersionString>9.9.9</sparkle:shortVersionString><enclosure url=\"https://example.test/x.dmg\" length=\"1\"/></item></channel>",
        );
        assert!(matches!(
            check(&extra, "0.0.1"),
            UpdateCheck::Unavailable { .. }
        ));
        let future = check_with(
            TEST_FEED,
            "0.0.1",
            TEST_KEY,
            None,
            now() - ChronoDuration::days(3),
        );
        assert!(matches!(future.check, UpdateCheck::Unavailable { .. }));
        let too_old = check_with(
            TEST_FEED,
            "0.0.1",
            TEST_KEY,
            None,
            now() + ChronoDuration::days(31),
        );
        assert!(matches!(too_old.check, UpdateCheck::Unavailable { .. }));
    }

    #[test]
    fn more_than_sixty_four_items_invalidates_the_whole_feed() {
        let mut xml = String::from("<rss><channel><title>Aere Agents</title>");
        for _ in 0..65 {
            xml.push_str("<item></item>");
        }
        xml.push_str("</channel></rss>");
        assert!(parse_feed(&xml).is_none());
    }

    #[test]
    fn versions_follow_semver_precedence_and_ignore_build_metadata() {
        let cmp = |a: &str, b: &str| parse_version(a).unwrap().cmp(&parse_version(b).unwrap());
        assert_eq!(cmp("1.0.0", "1.0.0-beta.1"), Ordering::Greater);
        assert_eq!(cmp("1.0.0-beta.2", "1.0.0-beta.1"), Ordering::Greater);
        assert_eq!(cmp("1.0.0-beta.10", "1.0.0-beta.2"), Ordering::Greater);
        assert_eq!(cmp("1.0.0-rc.1", "1.0.0-beta.9"), Ordering::Greater);
        assert_eq!(cmp("1.0.0-beta", "1.0.0-beta.1"), Ordering::Less);
        assert_eq!(cmp("1.0.0-beta.1", "1.0.0-beta"), Ordering::Greater);
        assert_eq!(cmp("1.0.0+2", "1.0.0+1"), Ordering::Equal);
        assert_eq!(cmp("1.0.0-beta+2", "1.0.0-beta+1"), Ordering::Equal);
        assert_eq!(cmp("1.0.10", "1.0.9"), Ordering::Greater);
        for bad in [
            "1.0",
            "1.0.0.0",
            "01.0.0",
            "1.0.0-",
            "1.0.0-beta..1",
            "1.0.0+",
            "1.0.0+bad!",
            "v1.0.0",
            "1.0.0 ",
            "",
            "1.0.0-01",
        ] {
            assert!(parse_version(bad).is_none(), "{bad}");
        }
    }

    #[tokio::test]
    async fn automatic_checks_only_follow_a_startup_check() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let fetch: crate::Fetcher = Arc::new(move |_url| {
            counted.fetch_add(1, AtomicOrdering::SeqCst);
            Err(anyhow::anyhow!("offline"))
        });
        let core = crate::Core::new(
            loft_store::Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(loft_harness::fake::FakeHarness)],
            crate::CoreOptions {
                fetch: Some(fetch.clone()),
                ..Default::default()
            },
        );
        assert_eq!(core.check_for_updates(true).await, UpdateCheck::NotChecked);
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 0);
        let _ = core.check_for_updates(false).await;
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 1);

        let mut config = loft_config::Config::default();
        config.updates.check_automatically = true;
        let core = crate::Core::new(
            loft_store::Store::open(&dir.path().join("db2.sqlite")).unwrap(),
            vec![Arc::new(loft_harness::fake::FakeHarness)],
            crate::CoreOptions {
                config,
                fetch: Some(fetch),
                ..Default::default()
            },
        );
        let first = core.check_for_updates(true).await;
        assert!(matches!(first, UpdateCheck::Unavailable { .. }));
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 2);
        assert_eq!(core.check_for_updates(true).await, first);
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 2);
    }

    #[test]
    fn freshness_round_trips_in_the_private_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-seen");
        let seen = Seen {
            generated: now(),
            version: parse_version("0.0.2").unwrap(),
            version_text: "0.0.2".into(),
        };
        write_seen(&path, &seen).unwrap();
        assert_eq!(read_seen(&path), Some(seen));
    }
}
