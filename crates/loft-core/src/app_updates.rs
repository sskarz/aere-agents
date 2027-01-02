// Changed for Aere Agents: new here.
//! Checking whether a newer Aere Agents is out, against the signed feed that
//! `packaging/update-feed/make_appcast.py` writes.
//!
//! Nothing is downloaded or installed here: the feed item's signature is
//! checked against the public key built into the app, and the version it
//! names is compared with this build's. Nothing here runs until the person
//! presses Check for Updates, or `[updates] check_automatically` is on.

use crate::Core;
use loft_protocol::UpdateCheck;
use quick_xml::events::Event;
use quick_xml::reader::Reader;

/// The feed at the root of the public repository's `main` branch (like
/// today's app: GitHub's "latest release" leaves out pre-releases).
pub(crate) const FEED_URL: &str =
    "https://raw.githubusercontent.com/sskarz/aere-agents/main/appcast.xml";
/// The owner's Ed25519 public key (the same one today's Aere apps use).
pub(crate) const FEED_PUBLIC_KEY: &str = "TYqi+JyRwLFfFjnX47fQVeNKpnU3wVFDST7m8pF/i/s=";
/// Items beyond this many in one feed are ignored.
const MOST_ITEMS: usize = 64;

#[derive(Default)]
struct Item {
    version: Option<String>,
    build: Option<String>,
    url: Option<String>,
    length: Option<String>,
    signature: Option<String>,
}

#[derive(Default)]
struct Feed {
    name: Option<String>,
    items: Vec<Item>,
}

fn local_name(raw: &str) -> &str {
    raw.rsplit(':').next().unwrap_or(raw)
}

/// The bytes signed by the feed item's `<aere:signature>`, as
/// `make_appcast.py` builds them.
fn signed_payload(app_name: &str, version: &str, build: &str, url: &str, length: &str) -> String {
    format!("aere-agents update v1\n{app_name}\n{version}\n{build}\n{url}\n{length}\n")
}

fn parse_feed(xml: &str) -> Option<Feed> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut stack: Vec<String> = Vec::new();
    let mut feed = Feed::default();
    let mut item: Option<Item> = None;
    let mut text = String::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(event) => {
                let name = local_name(event.name().0).to_owned();
                if name == "item" {
                    if feed.items.len() >= MOST_ITEMS {
                        break;
                    }
                    item = Some(Item::default());
                } else if name == "enclosure"
                    && let Some(it) = item.as_mut()
                {
                    for attr in event.attributes().with_checks(false).flatten() {
                        let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        else {
                            continue;
                        };
                        let value = value.trim().to_owned();
                        match local_name(attr.key.0) {
                            "url" => it.url = Some(value),
                            "length" => it.length = Some(value),
                            _ => {}
                        }
                    }
                }
                text.clear();
                stack.push(name);
            }
            Event::End(_) => {
                let Some(name) = stack.pop() else {
                    break;
                };
                let trimmed = text.trim();
                if name == "title" && item.is_none() && feed.name.is_none() && !trimmed.is_empty() {
                    feed.name = Some(trimmed.to_owned());
                } else if let Some(it) = item.as_mut() {
                    match name.as_str() {
                        "version" => it.build = Some(trimmed.to_owned()),
                        "shortVersionString" => it.version = Some(trimmed.to_owned()),
                        "signature" => it.signature = Some(trimmed.to_owned()),
                        _ => {}
                    }
                }
                if name == "item" {
                    if let Some(it) = item.take() {
                        feed.items.push(it);
                    }
                }
                text.clear();
            }
            Event::Text(event) => text.push_str(&event.xml10_content()),
            Event::CData(data) => {
                text.push_str(&String::from_utf8_lossy(&data));
            }
            Event::GeneralRef(reference) => {
                if let Ok(Some(ch)) = reference.resolve_char_ref() {
                    text.push(ch);
                } else if let Some(part) = quick_xml::escape::resolve_predefined_entity(&reference)
                {
                    text.push_str(part);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Some(feed)
}

fn version_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(|c| c == 'v' || c == 'V')
        .split(|c| c == '.' || c == '-' || c == '+')
        .map_while(|part| part.parse().ok())
        .collect()
}

/// Whether `candidate` is a newer version than `current`.
fn is_newer(candidate: &str, current: &str) -> bool {
    let newer = version_parts(candidate);
    let older = version_parts(current);
    if newer.is_empty() || older.is_empty() {
        return !candidate.is_empty() && candidate != current;
    }
    for at in 0..newer.len().max(older.len()) {
        let a = newer.get(at).copied().unwrap_or(0);
        let b = older.get(at).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

/// Reads `xml` and says what it offers a build at `current`, checking every
/// item's signature with `public_key`.
pub(crate) fn check(xml: &str, current: &str, public_key: &str) -> UpdateCheck {
    let Some(feed) = parse_feed(xml) else {
        return UpdateCheck::Unavailable {
            message: "The update feed couldn't be read.".into(),
        };
    };
    let Some(name) = feed.name.as_deref() else {
        return UpdateCheck::Unavailable {
            message: "The update feed has no app name.".into(),
        };
    };
    let mut newest: Option<String> = None;
    for it in feed.items {
        let (Some(version), Some(build), Some(url), Some(length), Some(signature)) =
            (it.version, it.build, it.url, it.length, it.signature)
        else {
            continue;
        };
        let payload = signed_payload(name, &version, &build, &url, &length);
        if !aere_secure::verifies(payload.as_bytes(), public_key, &signature) {
            continue;
        }
        if newest
            .as_deref()
            .is_none_or(|best| is_newer(&version, best))
        {
            newest = Some(version);
        }
    }
    match newest {
        Some(version) if is_newer(&version, current) => UpdateCheck::Available { version },
        Some(_) => UpdateCheck::UpToDate {
            version: current.to_owned(),
        },
        None => UpdateCheck::Unavailable {
            message: "The update feed isn't signed by Aere.".into(),
        },
    }
}

impl Core {
    /// What the last check found, without asking anyone.
    pub(crate) fn update_status(&self) -> UpdateCheck {
        let remembered = self.update_check.lock().unwrap_or_else(|e| e.into_inner());
        remembered.clone().unwrap_or_default()
    }

    fn remembers_update(&self, check: &UpdateCheck) {
        *self.update_check.lock().unwrap_or_else(|e| e.into_inner()) = Some(check.clone());
    }

    /// Checks the signed feed (unless `automatic` and the setting is off),
    /// remembers the answer, and returns it.
    pub async fn check_for_updates(&self, automatic: bool) -> UpdateCheck {
        if automatic && !self.config().updates.check_automatically {
            return self.update_status();
        }
        let Some(fetch) = self.opts().fetch.clone() else {
            let check = UpdateCheck::Unavailable {
                message: "Updates aren't available in this build.".into(),
            };
            self.remembers_update(&check);
            return check;
        };
        let current = env!("CARGO_PKG_VERSION").to_owned();
        let checked = tokio::task::spawn_blocking(move || match fetch(FEED_URL) {
            Ok(xml) => check(&xml, &current, FEED_PUBLIC_KEY),
            Err(_) => UpdateCheck::Unavailable {
                message: "Couldn't reach the update feed.".into(),
            },
        })
        .await
        .unwrap_or_else(|_| UpdateCheck::Unavailable {
            message: "The update check couldn't finish.".into(),
        });
        self.remembers_update(&checked);
        checked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    const TEST_KEY: &str = "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=";
    const TEST_SIGNATURE: &str =
        "xGOG5w0ByTRZWpwkp15qf+LL9JCvJ15heBSGfMCtwDBLvMX4U610eTMQqldyztIMOS1lfhisMB1eWAouCAFaAQ==";
    const TEST_FEED: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" xmlns:aere="https://github.com/sskarz/aere-agents/update-feed">
  <channel>
    <title>Aere Agents</title>
    <item>
      <sparkle:version>0.0.2</sparkle:version>
      <sparkle:shortVersionString>0.0.2</sparkle:shortVersionString>
      <aere:signature>xGOG5w0ByTRZWpwkp15qf+LL9JCvJ15heBSGfMCtwDBLvMX4U610eTMQqldyztIMOS1lfhisMB1eWAouCAFaAQ==</aere:signature>
      <enclosure url="https://example.test/Aere-Agents-0.0.2-macos-arm64.dmg" length="42" type="application/octet-stream"/>
    </item>
  </channel>
</rss>"#;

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
        assert_eq!(
            check(TEST_FEED, "0.0.1", TEST_KEY),
            UpdateCheck::Available {
                version: "0.0.2".into()
            }
        );
        assert_eq!(
            check(TEST_FEED, "0.0.2", TEST_KEY),
            UpdateCheck::UpToDate {
                version: "0.0.2".into()
            }
        );
    }

    #[test]
    fn a_changed_item_or_uploaded_unsigned_feed_is_refused() {
        let unsigned = TEST_FEED.replace(TEST_SIGNATURE, "");
        assert!(matches!(
            check(&unsigned, "0.0.1", TEST_KEY),
            UpdateCheck::Unavailable { .. }
        ));
        let changed = TEST_FEED.replace("0.0.2", "9.9.9");
        assert!(matches!(
            check(&changed, "0.0.1", TEST_KEY),
            UpdateCheck::Unavailable { .. }
        ));
        let other_key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert!(matches!(
            check(TEST_FEED, "0.0.1", other_key),
            UpdateCheck::Unavailable { .. }
        ));
    }

    #[test]
    fn versions_compare_by_their_parts() {
        assert!(is_newer("0.0.10", "0.0.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.0.2", "0.0.2"));
        assert!(!is_newer("0.0.1", "0.0.2"));
        assert!(is_newer("0.0.2", "0.0.1-beta"));
    }
}
