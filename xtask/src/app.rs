// Changed for Aere Agents.
//! The app's names, identifiers, icon paths and version, read from one place:
//! `packaging/app.conf` and `[workspace.package]` in `Cargo.toml`.

use anyhow::{Context as _, Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

/// The files every package carries (Piece 18).
pub const LICENSE_FILES: [&str; 3] = ["LICENSE", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md"];

#[derive(Debug, Clone)]
pub struct App {
    pub name: String,
    pub bundle_id: String,
    pub executable: String,
    pub daemon: String,
    pub homepage: String,
    pub version: String,
    pub macos_icon: String,
    pub macos_dev_icon: String,
    pub web_icon: String,
}

impl App {
    pub fn load(root: &Path) -> Result<Self> {
        let conf_path = root.join("packaging/app.conf");
        let text = std::fs::read_to_string(&conf_path)
            .with_context(|| format!("read {}", conf_path.display()))?;
        let conf = parse_conf(&text)?;
        validate_data_dir(&required(&conf, "APP_DATA_DIR")?)?;
        validate_relative_path("APP_WINDOWS_ICON", &required(&conf, "APP_WINDOWS_ICON")?)?;
        validate_relative_path(
            "APP_LINUX_ICON_DIR",
            &required(&conf, "APP_LINUX_ICON_DIR")?,
        )?;
        let app = Self {
            name: required(&conf, "APP_NAME")?,
            bundle_id: required(&conf, "APP_BUNDLE_ID")?,
            executable: required(&conf, "APP_EXECUTABLE")?,
            daemon: required(&conf, "APP_DAEMON")?,
            homepage: required(&conf, "APP_HOMEPAGE")?,
            version: workspace_version(&root.join("Cargo.toml"))?,
            macos_icon: required(&conf, "APP_MACOS_ICON")?,
            macos_dev_icon: required(&conf, "APP_MACOS_DEV_ICON")?,
            web_icon: required(&conf, "APP_WEB_ICON")?,
        };
        app.validate()?;
        Ok(app)
    }

    fn validate(&self) -> Result<()> {
        if !self
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '.' | '_'))
        {
            bail!("packaging/app.conf: APP_NAME has characters a package name can't hold");
        }
        if !self
            .bundle_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            || !self.bundle_id.contains('.')
        {
            bail!("packaging/app.conf: APP_BUNDLE_ID is not a reverse-domain identifier");
        }
        for (field, value) in [
            ("APP_EXECUTABLE", &self.executable),
            ("APP_DAEMON", &self.daemon),
        ] {
            if value.is_empty()
                || !value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                bail!("packaging/app.conf: {field} is not a file name");
            }
        }
        if !self.homepage.starts_with("https://") && !self.homepage.starts_with("http://") {
            bail!("packaging/app.conf: APP_HOMEPAGE must be an http(s) address");
        }
        for (field, value) in [
            ("APP_MACOS_ICON", &self.macos_icon),
            ("APP_MACOS_DEV_ICON", &self.macos_dev_icon),
            ("APP_WEB_ICON", &self.web_icon),
        ] {
            validate_relative_path(field, value)?;
        }
        if self.version.is_empty()
            || !self
                .version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '~'))
        {
            bail!("Cargo.toml: [workspace.package] version is not a package version");
        }
        Ok(())
    }

    /// `Aere Agents` → `Aere-Agents`, used in artifact filenames.
    #[cfg(any(target_os = "macos", test))]
    pub fn artifact_slug(&self) -> String {
        self.name.split_whitespace().collect::<Vec<_>>().join("-")
    }

    pub fn info_plist(&self) -> String {
        let name = xml_escape(&self.name);
        let bundle_id = xml_escape(&self.bundle_id);
        let executable = xml_escape(&self.executable);
        let version = xml_escape(&self.version);
        let homepage = xml_escape(
            self.homepage
                .trim_start_matches("https://")
                .trim_start_matches("http://"),
        );
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>{name}</string>
  <key>CFBundleDisplayName</key><string>{name}</string>
  <key>CFBundleIdentifier</key><string>{bundle_id}</string>
  <key>CFBundleExecutable</key><string>{executable}</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>{name} listens only while you dictate a message, to turn your voice into text.</string>
  <key>NSHumanReadableCopyright</key><string>GPL-3.0 — {homepage}</string>
</dict>
</plist>
"#
        )
    }
}

fn validate_data_dir(value: &str) -> Result<()> {
    if value.is_empty()
        || value.contains('/')
        || value.contains('\\')
        || value == "."
        || value == ".."
    {
        bail!("packaging/app.conf: APP_DATA_DIR is not a folder name");
    }
    Ok(())
}

fn validate_relative_path(field: &str, value: &str) -> Result<()> {
    let path = Path::new(value);
    if value.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("packaging/app.conf: {field} must be a relative path inside the repository");
    }
    Ok(())
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn parse_conf(text: &str) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            bail!("packaging/app.conf:{}: expected KEY=\"value\"", n + 1);
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            bail!("packaging/app.conf:{}: bad key `{key}`", n + 1);
        }
        let value = value.trim();
        let value = match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            Some(v) => v,
            None => value,
        };
        if value.is_empty() || value.chars().any(|c| c.is_control()) {
            bail!(
                "packaging/app.conf:{}: empty or multi-line value for {key}",
                n + 1
            );
        }
        out.insert(key.to_owned(), value.to_owned());
    }
    Ok(out)
}

fn required(conf: &BTreeMap<String, String>, key: &str) -> Result<String> {
    conf.get(key)
        .cloned()
        .with_context(|| format!("packaging/app.conf: missing {key}"))
}

fn workspace_version(cargo_toml: &Path) -> Result<String> {
    let text = std::fs::read_to_string(cargo_toml)
        .with_context(|| format!("read {}", cargo_toml.display()))?;
    let mut in_workspace_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_workspace_package = line == "[workspace.package]";
            continue;
        }
        if !in_workspace_package {
            continue;
        }
        let Some((key, rest)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "version" {
            continue;
        }
        let value = rest.trim();
        let Some(value) = value.strip_prefix('"') else {
            bail!("Cargo.toml: [workspace.package] version must be a string");
        };
        let Some((version, _)) = value.split_once('"') else {
            bail!("Cargo.toml: [workspace.package] version is unterminated");
        };
        return Ok(version.to_owned());
    }
    bail!("Cargo.toml: no version in [workspace.package]")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
    }

    #[test]
    fn app_config_is_complete_and_matches_the_workspace_version() {
        let app = App::load(root()).unwrap();
        assert_eq!(app.version, env!("CARGO_PKG_VERSION"));
        assert!(!app.artifact_slug().contains(' '));
        for path in [&app.macos_icon, &app.macos_dev_icon, &app.web_icon] {
            assert!(root().join(path).is_file(), "missing icon {path}");
        }
        let conf = parse_conf(&std::fs::read_to_string(root().join("packaging/app.conf")).unwrap())
            .unwrap();
        let windows_icon = required(&conf, "APP_WINDOWS_ICON").unwrap();
        assert!(root().join(windows_icon).is_file());
        let linux_icon_dir = required(&conf, "APP_LINUX_ICON_DIR").unwrap();
        assert!(root().join(linux_icon_dir).is_dir());
        validate_data_dir(&required(&conf, "APP_DATA_DIR").unwrap()).unwrap();
        for file in LICENSE_FILES {
            assert!(root().join(file).is_file(), "missing {file}");
        }
    }

    #[test]
    fn info_plist_uses_the_central_config() {
        let app = App {
            name: "A & B Agents".into(),
            bundle_id: "dev.example.aere".into(),
            executable: "aere".into(),
            daemon: "aered".into(),
            homepage: "https://example.invalid".into(),
            version: "1.2.3".into(),
            macos_icon: "a".into(),
            macos_dev_icon: "b".into(),
            web_icon: "d".into(),
        };
        let plist = app.info_plist();
        assert!(plist.contains("<string>A &amp; B Agents</string>"));
        assert!(plist.contains("<string>dev.example.aere</string>"));
        assert!(plist.contains("<string>aere</string>"));
        assert!(plist.contains("<string>1.2.3</string>"));
        assert!(plist.contains("<string>GPL-3.0 — example.invalid</string>"));
        assert!(!plist.contains("Aere Agents"));
    }

    #[test]
    fn release_profile_keeps_line_tables_for_dsyms() {
        let cargo = std::fs::read_to_string(root().join("Cargo.toml")).unwrap();
        let release = cargo
            .split("[profile.release]")
            .nth(1)
            .and_then(|rest| rest.split("\n[").next())
            .unwrap();
        assert!(release.contains("debug = \"line-tables-only\""));
        let dist = cargo
            .split("[profile.dist]")
            .nth(1)
            .and_then(|rest| rest.split("\n[").next())
            .unwrap();
        assert!(dist.contains("debug = \"line-tables-only\""));
        assert!(dist.contains("lto = \"fat\""));
        assert!(dist.contains("codegen-units = 1"));
        // `loft-docs` and `aere-market` rely on `catch_unwind`.
        assert!(!dist.contains("panic = \"abort\""));
        let web = cargo.split("[profile.web-release]").nth(1).unwrap();
        assert!(web.contains("debug = false"));
        assert!(web.contains("strip = \"debuginfo\""));
    }
}
