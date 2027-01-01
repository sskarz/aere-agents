// Changed for Aere Agents: new here.
//! Guest browser pages of agents on other machines ([`Core::guest_browser`]): what a step may be,
//! its allowlist, its own profile per chat and deleting it all when the chat ends. Everything here
//! refuses unless the person at this computer allowed that chat and site.

use crate::Core;
use crate::pages;
use crate::sites::{Gate, Site};
use loft_page_script::{BrowserCommand, TabsOp};
use loft_protocol::ThreadId;
use serde_json::{Value, json};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// How many tabs one guest chat of another machine may have open here.
const MAX_GUEST_TABS: usize = 10;

/// The thread id that keeps the guest pages of a chat on another machine apart from every chat here.
/// Encoded with `pages::folder_name` so it is safe as a folder name on every system, and capped so
/// that it stays under a file name's limit.
fn guest_thread(machine: &str, chat: &str) -> ThreadId {
    let encode = |text: &str, most: usize| -> String {
        pages::folder_name(text).chars().take(most).collect()
    };
    ThreadId(format!(
        "guest-{}-{}",
        encode(machine, 80),
        encode(chat, 120)
    ))
}

/// What a `tabs.new` step becomes once its tab is open: navigate it to its url, or leave it blank.
fn guest_new_tab_step(url: Option<String>) -> Option<BrowserCommand> {
    url.map(|url| BrowserCommand::Navigate { url })
}

/// An address an agent of another machine may ask this computer's browser to open: http(s) only,
/// never a local `file:` document or any other scheme.
fn guest_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| format!("{trimmed:?} isn't an address."))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(
            "Another machine's agent can open only http and https pages here, never a file."
                .to_owned(),
        );
    }
    if parsed.host_str().is_none() {
        return Err(format!("{trimmed:?} isn't an address with a site."));
    }
    Ok(trimmed.to_owned())
}

/// Which sites a guest chat of another machine may load: only those the person allowed there. Any
/// other is refused outright: nobody here is asked from inside a page, and nothing widens a yes.
struct GuestGate {
    allowed: Vec<Site>,
}

impl std::fmt::Debug for GuestGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GuestGate")
    }
}

impl Gate for GuestGate {
    fn allows(&self, site: &Site) -> bool {
        self.allowed.iter().any(|allowed| allowed == site)
    }

    fn ask(
        &self,
        site: Site,
        _form: bool,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
        Box::pin(async move {
            Err(format!(
                "The user of this computer didn't allow {site} in the browser for this chat."
            ))
        })
    }

    fn waited(&self) -> Duration {
        Duration::ZERO
    }
}

impl Core {
    /// Where this computer keeps the guest browser profile of a chat on another machine. Each one
    /// is its own: neither the person's sign-ins nor another project's, and another chat's.
    fn guest_profile(&self, machine: &str, chat: &str) -> Result<std::path::PathBuf, String> {
        let home = self
            .browser_home()
            .ok_or_else(|| "The browser isn't available here.".to_owned())?;
        Ok(home
            .join("guests")
            .join(pages::folder_name(machine))
            .join(pages::folder_name(chat)))
    }

    /// One browser step for an agent on another machine, in the guest profile of its chat here.
    pub async fn guest_browser(
        self: &Arc<Self>,
        machine: &str,
        chat: &str,
        _agent: &str,
        step: &str,
        allowed: &[String],
    ) -> Result<Value, String> {
        let mut command: BrowserCommand =
            serde_json::from_str(step).map_err(|e| format!("invalid browser command: {e}"))?;
        match &mut command {
            BrowserCommand::RecordingStart(_) => {
                return Err("Another machine's agent can't record this browser here.".to_owned());
            }
            BrowserCommand::Screenshot(options) => options.save = false,
            BrowserCommand::ScreenshotDiff(options) => options.save = false,
            BrowserCommand::NetworkStop(options) => options.save = false,
            _ => {}
        }
        match &command {
            BrowserCommand::Upload { .. } => {
                return Err(
                    "Another machine's agent can't upload files to this computer's browser."
                        .to_owned(),
                );
            }
            BrowserCommand::Execute { .. } => {
                return Err("A browser script runs on its own machine.".to_owned());
            }
            BrowserCommand::Handoff { .. } | BrowserCommand::Demonstrate { .. } => {
                return Err("Leave out \"on\" to show the user a page on your own machine.".into());
            }
            BrowserCommand::Navigate { url } => {
                guest_url(url)?;
            }
            BrowserCommand::Tabs {
                op: TabsOp::New,
                url: Some(url),
                ..
            } => {
                guest_url(url)?;
            }
            _ => {}
        }
        if let BrowserCommand::Status = &command {
            return Ok(json!({ "running": self.pages.browser_running() }));
        }
        let thread = guest_thread(machine, chat);
        let profile = self.guest_profile(machine, chat)?;
        let executable = self.config().browser.executable.clone();
        let (width, height, scale) = pages::AGENT_PAGE_SIZE;
        let mut allowed_sites: Vec<Site> = Vec::new();
        for origin in allowed {
            if let Some(site) = Site::of(&format!("{}/", origin.trim_end_matches('/'))) {
                allowed_sites.push(site);
            }
        }
        let open = |which: pages::Which| {
            let thread = thread.clone();
            let profile = profile.clone();
            let executable = executable.clone();
            async move {
                self.pages
                    .open(
                        thread,
                        which,
                        None,
                        width,
                        height,
                        scale,
                        executable.as_deref(),
                        &profile,
                        self.bus.clone(),
                    )
                    .await
                    .map_err(|err| err.message)
            }
        };
        let page_count = self.pages.tabs(&thread).len();
        let mut opened_new: Option<Option<BrowserCommand>> = None;
        let current = match &command {
            BrowserCommand::Tabs {
                op: TabsOp::List, ..
            } => {
                let tabs: Vec<Value> = self
                    .pages
                    .tabs(&thread)
                    .into_iter()
                    .map(|page| {
                        json!({
                            "tab": page.id.0,
                            "title": page.title,
                            "url": page.url,
                        })
                    })
                    .collect();
                return Ok(json!({ "tabs": tabs }));
            }
            BrowserCommand::Tabs {
                op: TabsOp::Close,
                all,
                ..
            } => {
                let closing = if *all {
                    self.pages.tabs(&thread)
                } else {
                    self.pages
                        .tabs(&thread)
                        .into_iter()
                        .take(1)
                        .collect::<Vec<_>>()
                };
                let mut closed = 0;
                for page in closing {
                    if self.pages.close(&page.id).await.is_ok() {
                        closed += 1;
                    }
                }
                return Ok(json!({ "closed": closed }));
            }
            BrowserCommand::Tabs {
                op: TabsOp::New,
                name,
                url,
                read_only,
                ..
            } => {
                if page_count >= MAX_GUEST_TABS {
                    return Err(format!(
                        "This chat has {MAX_GUEST_TABS} tabs open here, the most it can have."
                    ));
                }
                let page = open(pages::Which::New).await?;
                let (name, read_only) = (
                    name.clone().filter(|name| pages::valid_name(name)),
                    *read_only,
                );
                self.pages.set_agent(&page.id, |agent| {
                    agent.opened = true;
                    agent.name = name;
                    agent.read_only = read_only;
                });
                opened_new = Some(guest_new_tab_step(url.clone()));
                page
            }
            _ => match self.pages.thread_page(&thread) {
                Some(id) => self
                    .pages
                    .info(&id)
                    .ok_or_else(|| "The guest browser tab is closed.".to_owned())?,
                None if matches!(&command, BrowserCommand::Navigate { .. }) => {
                    if page_count >= MAX_GUEST_TABS {
                        return Err(format!(
                            "This chat has {MAX_GUEST_TABS} tabs open here, the most it can have."
                        ));
                    }
                    open(pages::Which::Current).await?
                }
                None => {
                    return Err(
                        "This chat has no browser tab here yet. Navigate to a page first."
                            .to_owned(),
                    );
                }
            },
        };
        let options = pages::DriveOptions {
            search_template: self.config().browser.search_template(),
            human_input: self.config().browser.human_input(),
            file_roots: Vec::new(),
            any_local_file: false,
            gate: Some(Arc::new(GuestGate {
                allowed: allowed_sites,
            })),
            private_dir: self.opts().paths.as_ref().map(|paths| paths.private_dir()),
        };
        if let Some(step) = opened_new {
            return match step {
                Some(step) => self
                    .pages
                    .drive_with(&current.id, step, &options)
                    .await
                    .map_err(|err| err.to_string()),
                None => Ok(json!({ "opened": true })),
            };
        }
        let result = self
            .pages
            .drive_with(&current.id, command, &options)
            .await
            .map_err(|err| err.to_string())?;
        Ok(result)
    }

    /// Its chat ended there, or the person took this computer's browser away from that machine:
    /// its tabs close and its profile goes.
    pub async fn guest_chat_ended(self: &Arc<Self>, machine: &str, chat: &str) {
        let thread = guest_thread(machine, chat);
        for page in self.pages.tabs(&thread) {
            self.pages.close(&page.id).await.ok();
        }
        pages::capture::delete_all(&thread);
        if let Ok(profile) = self.guest_profile(machine, chat) {
            self.pages.remove_profile(&profile).await;
        }
    }
}

#[cfg(test)]
mod guest_tests {
    use super::*;

    #[test]
    fn a_guest_may_open_only_web_pages() {
        assert!(guest_url("http://example.com/a").is_ok());
        assert!(guest_url("https://example.com:8443/").is_ok());
        for other in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "mailto:a@b.c",
            "",
            "http://",
        ] {
            assert!(guest_url(other).is_err(), "{other}");
        }
    }

    #[test]
    fn a_guest_gate_allows_only_the_sites_the_person_allowed() {
        let allowed = Site::of("http://127.0.0.1:43000/").unwrap();
        let other = Site::of("http://example.com/").unwrap();
        let gate = GuestGate {
            allowed: vec![allowed.clone()],
        };
        assert!(gate.allows(&allowed));
        assert!(!gate.allows(&other));
        assert_eq!(gate.waited(), Duration::ZERO);
        let refused = futures::executor::block_on(gate.ask(other, false));
        assert!(refused.is_err());
    }

    #[test]
    fn a_new_guest_tab_navigates_its_url_or_stays_blank() {
        let parsed: BrowserCommand =
            serde_json::from_str(r#"{"action":"tabs","op":"new","url":"http://example.com/"}"#)
                .unwrap();
        let BrowserCommand::Tabs {
            op: TabsOp::New,
            url,
            ..
        } = parsed
        else {
            panic!("a new tab step");
        };
        let step = guest_new_tab_step(url);
        assert!(
            matches!(step, Some(BrowserCommand::Navigate { url }) if url == "http://example.com/")
        );
        assert!(guest_new_tab_step(None).is_none());
    }

    #[test]
    fn a_guest_thread_is_safe_as_a_folder_name() {
        let one = guest_thread("machine:one", "chat/../../two");
        let two = guest_thread("machine:two", "chat/../../two");
        assert_ne!(one, two);
        assert_eq!(one, guest_thread("machine:one", "chat/../../two"));
        let text = one.as_str();
        assert!(text.len() <= 255, "{}", text.len());
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'),
            "{text}"
        );
        assert!(
            !text.contains('/')
                && !text.contains('\\')
                && !text.contains(':')
                && !text.contains("..")
        );
    }
}
