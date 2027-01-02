// Changed for Aere Agents.
//! Finding a Chromium-family browser on this machine. Aere Agents doesn't
//! ship one: it runs one that is installed, headless, with a profile of its
//! own, or the one it set up when the person asked for that
//! (`browser_app.rs`).

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The browser the person named in the settings, if they did.
pub fn configured(executable: Option<&str>) -> Option<Result<PathBuf, String>> {
    let path = executable.map(str::trim).filter(|p| !p.is_empty())?;
    let path = loft_config::expand_tilde(path);
    Some(if path.is_file() {
        Ok(path)
    } else {
        Err(format!("No browser at {}.", path.display()))
    })
}

/// The browsers that are installed, the one to prefer first.
pub fn installed() -> Vec<PathBuf> {
    let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
    for path in candidates() {
        if !path.is_file() {
            continue;
        }
        // `google-chrome` and `google-chrome-stable` are one program.
        let real = loft_config::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !found.iter().any(|(_, known)| *known == real) {
            found.push((path, real));
        }
    }
    found.into_iter().map(|(path, _)| path).collect()
}

fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        let apps = [
            "Google Chrome.app/Contents/MacOS/Google Chrome",
            "Chromium.app/Contents/MacOS/Chromium",
            "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "Brave Browser.app/Contents/MacOS/Brave Browser",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ];
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::home_dir() {
            roots.push(home.join("Applications"));
        }
        for root in &roots {
            out.extend(apps.iter().map(|app| root.join(app)));
        }
    } else if cfg!(windows) {
        let apps = [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
            r"Chromium\Application\chrome.exe",
        ];
        let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(|var| std::env::var_os(var).map(PathBuf::from))
            .collect();
        for app in apps {
            out.extend(roots.iter().map(|root| root.join(app)));
        }
    } else {
        let names = [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
            "brave-browser",
        ];
        let path = std::env::var_os("PATH").unwrap_or_default();
        // An app started from a menu may know fewer folders than a shell.
        let usual = ["/usr/bin", "/usr/local/bin", "/snap/bin"].map(PathBuf::from);
        for dir in std::env::split_paths(&path).chain(usual) {
            out.extend(names.iter().map(|name| dir.join(name)));
        }
    }
    out
}

/// Set the profile up for a browser that agents use too, before it starts:
///
/// - No cookies for a site inside another site's page, or a request one
///   page sends another site would act there as the person (`holds.rs` asks
///   about documents only).
/// - No pages loaded ahead of time.
/// - No page may record the screen. It would wait for ever for a choice in a
///   window nobody sees, and macOS might ask for it in the app's name.
///
/// What the browser itself kept there stays.
pub fn prepare(profile: &Path) -> std::io::Result<()> {
    let folder = profile.join("Default");
    let file = folder.join("Preferences");
    let mut kept: Value = match std::fs::read(&file) {
        // One the browser couldn't read either starts over.
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(err) => return Err(err),
    };
    for (group, key, value) in [
        ("profile", "cookie_controls_mode", json!(1)),
        ("profile", "block_third_party_cookies", json!(true)),
        ("net", "network_prediction_options", json!(2)),
        ("hardware", "screen_capture_enabled", json!(false)),
    ] {
        if !kept.is_object() {
            kept = json!({});
        }
        if !kept[group].is_object() {
            kept[group] = json!({});
        }
        kept[group][key] = value;
    }
    std::fs::create_dir_all(&folder)?;
    // Whole or not at all: a browser that finds half a file forgets it.
    let next = folder.join("Preferences.next");
    std::fs::write(&next, kept.to_string())?;
    std::fs::rename(&next, &file)
}

/// What the pages of a browser are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum For {
    /// A project's tabs, and views.
    Tabs,
    /// Artifacts, and nothing else (`artifact.rs`).
    Artifacts,
}

/// The command line for a headless browser that speaks the DevTools
/// protocol on file descriptors 3 and 4 and nowhere else: no debugging
/// port that another program on the machine could connect to.
///
/// `sound`: tabs may play sound, each muted or not by Aere Agents' sound
/// extension (`sound.rs`), which the pipe may then load. Without it the
/// whole browser is muted: sound would come out of a computer nobody may
/// be sitting at.
///
/// `kept_from`: hosts (`*:4780`, `desk.example`) nothing in it reaches, by
/// whatever name or number, redirects and web sockets included.
///
/// `is_for`: what its pages are.
pub fn args(profile: &Path, sound: bool, kept_from: &[String], is_for: For) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--headless=new".into(),
        "--remote-debugging-pipe".into(),
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // Its own cookie store key, so macOS never asks for the keychain.
        "--use-mock-keychain".into(),
        "--password-store=basic".into(),
        "--disable-background-networking".into(),
        "--disable-sync".into(),
        "--disable-component-update".into(),
        "--disable-default-apps".into(),
        "--disable-search-engine-choice-screen".into(),
        // Nothing of the browser's own chrome over or beside the page: no
        // "restore pages?" after it was stopped, no notice bars.
        "--hide-crash-restore-bubble".into(),
        "--disable-infobars".into(),
        // Chrome only ever sees a stand-in microphone and camera. It opens
        // the microphone as soon as a page asks for it, also where it then
        // refuses the page, and macOS asks the person in the app's name.
        "--use-fake-device-for-media-stream".into(),
        "--disable-prompt-on-repost".into(),
        // Going back loads the page again: one kept in memory would show
        // without a request that can be held (`holds.rs`).
        "--disable-back-forward-cache".into(),
        // Nobody sees its window, but its pages are being looked at: they
        // keep their timers and animations.
        "--disable-renderer-backgrounding".into(),
        "--disable-backgrounding-occluded-windows".into(),
        "--disable-background-timer-throttling".into(),
        // Artifacts set their own viewport via `Emulation.setDeviceMetricsOverride`,
        // so the unused startup `about:blank` window needs only a tiny surface.
        if is_for == For::Artifacts {
            "--window-size=128,128".into()
        } else {
            "--window-size=1280,800".into()
        },
        // Drawn at a dense screen's density. A page's own scale
        // (`Emulation.setDeviceMetricsOverride`) sets what it lays out and
        // screenshots at, but a headless screencast is drawn at the
        // browser's: without this, one pixel per CSS pixel, which on a
        // Retina display is a blurred page while it moves.
        "--force-device-scale-factor=2".into(),
        // A person uses these pages: they don't say a program drives them
        // (`navigator.webdriver`), as a pipe-driven browser otherwise does.
        // YouTube stops a video after about 40 seconds for one that says so.
        "--disable-blink-features=AutomationControlled".into(),
    ];
    let mut off = String::from("--disable-features=Translate,MediaRouter,OptimizationHints");
    if is_for == For::Artifacts {
        // A sandboxed frame in a process of its own runs before DevTools can
        // put anything in it (ADR-0018, "What's left"). These pages come
        // from nowhere but here, so they need no process each; and with no
        // proxy that is there, WebRTC has no way out.
        off += ",IsolateSandboxedIframes,\
                SpareRendererForSitePerProcess,AutofillServerCommunication,\
                CertificateTransparencyComponentUpdater,DialMediaRouteProvider,\
                GlobalMediaControls,InterestFeedContentSuggestions,\
                OptimizationGuideModelDownloading,OptimizationHintsFetching,\
                OptimizationTargetPrediction,PaintHolding";
        args.push("--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into());
        // Artifacts are served from SQLite and rendered into screenshots/screencasts:
        // disable component/background subsystems and hardware GPU surfaces while
        // keeping the OS process sandbox intact. Ordinary `For::Tabs` browsers are
        // untouched.
        args.push("--disable-component-extensions-with-background-pages".into());
        args.push("--disable-domain-reliability".into());
        args.push("--disable-client-side-phishing-detection".into());
        args.push("--metrics-recording-only".into());
        args.push("--no-pings".into());
        args.push("--disable-gpu".into());
        args.push("--disk-cache-size=1".into());
        args.push("--media-cache-size=1".into());
        args.push("--js-flags=--max-old-space-size=256".into());
        if !sound {
            args.push("--disable-extensions".into());
        }
    }
    args.push(off);
    args.push(if sound {
        "--enable-unsafe-extension-debugging".into()
    } else {
        "--mute-audio".into()
    });
    let rules = kept_from.iter().map(|host| format!("MAP {host} ~NOTFOUND"));
    // Tests need sites that aren't this computer's own to the browser. The
    // first rule that fits counts, and so does only one such argument.
    #[cfg(test)]
    let rules = rules.chain(["MAP *.test 127.0.0.1".to_owned()]);
    let rules: Vec<String> = rules.collect();
    if !rules.is_empty() {
        args.push(format!("--host-resolver-rules={}", rules.join(",")));
    }
    args.push("about:blank".into());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_browser_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("chrome");
        let named = || configured(Some(&exe.to_string_lossy()));
        assert!(named().unwrap().is_err());
        std::fs::write(&exe, "").unwrap();
        assert_eq!(named().unwrap().unwrap(), exe);
        // Blank means "find one".
        assert_eq!(configured(Some("  ")), None);
        assert_eq!(configured(None), None);
    }

    #[test]
    fn a_profile_is_set_up_and_keeps_what_it_had() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("new");
        let file = profile.join("Default").join("Preferences");
        let read = || -> Value { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
        let set_up = |kept: &Value| {
            assert_eq!(kept["profile"]["cookie_controls_mode"], 1);
            assert_eq!(kept["profile"]["block_third_party_cookies"], true);
            assert_eq!(kept["net"]["network_prediction_options"], 2);
            assert_eq!(kept["hardware"]["screen_capture_enabled"], false);
        };
        prepare(&profile).unwrap();
        set_up(&read());
        // Turned off since, among other things the browser wrote.
        std::fs::write(
            &file,
            r#"{"profile":{"cookie_controls_mode":0,"name":"Mine"},"net":7,"intl":{"x":"de"}}"#,
        )
        .unwrap();
        prepare(&profile).unwrap();
        set_up(&read());
        assert_eq!(read()["profile"]["name"], "Mine");
        assert_eq!(read()["intl"]["x"], "de");
        // Not JSON at all.
        std::fs::write(&file, "{").unwrap();
        prepare(&profile).unwrap();
        set_up(&read());
        // Where it can't be written there is no browser.
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, "").unwrap();
        assert!(prepare(&blocked).is_err());
    }

    #[test]
    fn the_browser_listens_on_a_pipe_only() {
        for sound in [true, false] {
            let args = args(Path::new("/tmp/profile"), sound, &[], For::Tabs);
            assert!(args.iter().any(|a| a == "--remote-debugging-pipe"));
            assert!(!args.iter().any(|a| a.contains("remote-debugging-port")));
            assert!(args.iter().any(|a| a == "--user-data-dir=/tmp/profile"));
            // Never this computer's own microphone.
            assert!(args.contains(&"--use-fake-device-for-media-stream".into()));
            // Muted whole, unless tabs are muted one by one.
            assert_eq!(args.iter().any(|a| a == "--mute-audio"), !sound);
            // Pages don't say a program drives them.
            assert!(
                args.iter()
                    .any(|a| a == "--disable-blink-features=AutomationControlled")
            );
        }
    }

    /// Only the browser of artifacts gives sandboxed frames no process of
    /// their own.
    #[test]
    fn features_are_turned_off_in_one_argument() {
        for (is_for, isolates) in [(For::Tabs, true), (For::Artifacts, false)] {
            let args = args(Path::new("/tmp/profile"), true, &[], is_for);
            let mut off = args.iter().filter(|a| a.starts_with("--disable-features="));
            let first = off.next().unwrap();
            assert!(off.next().is_none(), "only the last one would count");
            assert!(first.contains("MediaRouter"));
            assert_eq!(
                first.contains("SpareRendererForSitePerProcess"),
                is_for == For::Artifacts
            );
            assert_eq!(first.contains("PaintHolding"), is_for == For::Artifacts);
            assert_eq!(!first.contains("IsolateSandboxedIframes"), isolates);
        }
    }

    #[test]
    fn artifacts_browser_is_slim_and_tabs_stay_unchanged() {
        let artifacts = args(Path::new("/tmp/profile"), false, &[], For::Artifacts);
        for flag in [
            "--disable-gpu",
            "--disable-extensions",
            "--disable-component-extensions-with-background-pages",
            "--disable-domain-reliability",
            "--disable-client-side-phishing-detection",
            "--metrics-recording-only",
            "--no-pings",
            "--disk-cache-size=1",
            "--media-cache-size=1",
            "--js-flags=--max-old-space-size=256",
            "--window-size=128,128",
            "--mute-audio",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        ] {
            assert!(artifacts.iter().any(|a| a == flag), "missing {flag}");
        }
        for forbidden in [
            "--no-sandbox",
            "--disable-gpu-sandbox",
            "--enable-unsafe-extension-debugging",
        ] {
            assert!(
                !artifacts.iter().any(|a| a == forbidden),
                "unexpected {forbidden}"
            );
        }

        for sound in [true, false] {
            let tabs = args(Path::new("/tmp/profile"), sound, &[], For::Tabs);
            assert!(tabs.iter().any(|a| a == "--window-size=1280,800"));
            for artifact_only in [
                "--disable-gpu",
                "--disable-extensions",
                "--disable-component-extensions-with-background-pages",
                "--disable-domain-reliability",
                "--disable-client-side-phishing-detection",
                "--metrics-recording-only",
                "--no-pings",
                "--disk-cache-size=1",
                "--media-cache-size=1",
                "--js-flags=--max-old-space-size=256",
            ] {
                assert!(
                    !tabs.iter().any(|a| a == artifact_only),
                    "ordinary tabs should not receive {artifact_only}"
                );
            }
        }
    }
}
