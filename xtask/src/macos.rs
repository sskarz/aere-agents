// Changed for Aere Agents.
//! `cargo xtask dist-mac`: the release `.app` (built with `--profile dist` and
//! stripped after `.dSYM` extraction), `.dSYM` bundles, a ULMO (LZMA) `.dmg`
//! with an `Applications` link and SHA-256 checksum, Developer ID signing
//! (inside-out, hardened runtime, microphone entitlement) and optional
//! `notarytool` + `stapler`.

use anyhow::Result;

#[cfg(target_os = "macos")]
pub fn dist_mac() -> Result<()> {
    imp::run()
}

#[cfg(not(target_os = "macos"))]
pub fn dist_mac() -> Result<()> {
    anyhow::bail!("cargo xtask dist-mac builds the macOS app; run it on macOS")
}

#[cfg(target_os = "macos")]
mod imp {
    use crate::app::{App, LICENSE_FILES};
    use anyhow::{Context as _, Result, bail};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    #[derive(Debug, Default)]
    struct Options {
        universal: bool,
        out: Option<PathBuf>,
        identity: Option<String>,
        notary_profile: Option<String>,
    }

    enum Parsed {
        Help,
        Run(Options),
    }

    const USAGE: &str = "usage: cargo xtask dist-mac [--universal] [--out <dir>] \
[--sign-identity <id>] [--notary-profile <name>]\n\
environment: AERE_AGENTS_SIGN_IDENTITY, AERE_AGENTS_NOTARY_PROFILE";

    pub fn run() -> Result<()> {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let opts = match parse_args(&args)? {
            Parsed::Help => {
                println!("{USAGE}");
                return Ok(());
            }
            Parsed::Run(opts) => opts,
        };
        let root = crate::root();
        let app = App::load(&root)?;
        let out = opts.out.unwrap_or_else(|| root.join("target/dist/macos"));
        let identity = opts.identity.or_else(|| crate::env_compat("SIGN_IDENTITY"));
        let developer_id = identity.filter(|id| id != "-");
        let notary_profile = opts
            .notary_profile
            .or_else(|| crate::env_compat("NOTARY_PROFILE"));
        if notary_profile.is_some() && developer_id.is_none() {
            bail!(
                "notarization needs a Developer ID signing identity \
                 (--sign-identity or AERE_AGENTS_SIGN_IDENTITY)"
            );
        }

        let targets: Vec<&str> = if opts.universal {
            vec!["aarch64-apple-darwin", "x86_64-apple-darwin"]
        } else if cfg!(target_arch = "aarch64") {
            vec!["aarch64-apple-darwin"]
        } else {
            vec!["x86_64-apple-darwin"]
        };
        let arch = if opts.universal {
            "universal"
        } else if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        eprintln!(
            "dist-mac: {} {} ({arch}), output {}",
            app.name,
            app.version,
            out.display()
        );

        // The release web client is the same on every architecture.
        crate::build_web(true)?;
        let web = root.join("target/web");
        require_file(&web.join("index.html"), "release web client (index.html)")?;
        if !web.join("loft_web_bg.wasm.br").is_file() && !web.join("loft_web_bg.wasm").is_file() {
            bail!(
                "missing release web client (loft_web_bg.wasm.br): {}",
                web.display()
            );
        }

        for triple in &targets {
            let mut build = crate::cargo();
            build.args([
                "build",
                "--locked",
                "--profile",
                "dist",
                "--target",
                triple,
                "-p",
                "loft-app",
                "-p",
                "loftd",
            ]);
            crate::run(&mut build).with_context(|| format!("build dist binaries for {triple}"))?;
        }

        std::fs::create_dir_all(&out).with_context(|| format!("create {}", out.display()))?;
        let app_path = out.join(format!("{}.app", app.name));
        let dsym_dir = out.join("dSYMs");
        remove_dir_all_if_exists(&app_path)?;
        remove_dir_all_if_exists(&dsym_dir)?;
        std::fs::create_dir_all(&dsym_dir)?;

        let contents = app_path.join("Contents");
        std::fs::create_dir_all(contents.join("MacOS"))?;
        std::fs::create_dir_all(contents.join("Resources"))?;

        for bin_name in [&app.executable, &app.daemon] {
            let dest = contents.join("MacOS").join(bin_name);
            if opts.universal {
                let mut lipo = Command::new("xcrun");
                lipo.args(["lipo", "-create"]);
                for triple in &targets {
                    let input = root.join(format!("target/{triple}/dist/{bin_name}"));
                    require_file(&input, &format!("dist binary {bin_name} for {triple}"))?;
                    lipo.arg(&input);
                }
                lipo.arg("-output").arg(&dest);
                crate::run(&mut lipo).context("lipo the universal binary")?;
            } else {
                let input = root.join(format!("target/{}/dist/{bin_name}", targets[0]));
                require_file(&input, &format!("dist binary {bin_name}"))?;
                std::fs::copy(&input, &dest)
                    .with_context(|| format!("copy {bin_name} into the bundle"))?;
            }
            set_executable(&dest)?;
        }

        let icon = root.join(&app.macos_icon);
        require_file(&icon, "macOS app icon")?;
        std::fs::copy(&icon, contents.join("Resources/AppIcon.icns"))
            .context("copy AppIcon.icns")?;
        for file in LICENSE_FILES {
            let src = root.join(file);
            require_file(&src, file)?;
            std::fs::copy(&src, contents.join("Resources").join(file))
                .with_context(|| format!("copy {file}"))?;
        }
        crate::copy_dir(&web, &contents.join("Resources/web"))
            .context("copy the release web client")?;
        std::fs::write(contents.join("Info.plist"), app.info_plist())
            .context("write Info.plist")?;
        std::fs::write(contents.join("PkgInfo"), "APPL????").context("write PkgInfo")?;

        // Extract symbol bundles BEFORE stripping the shipped binaries: `strip`
        // drops tens of megabytes of unstripped __LINKEDIT symbol tables while
        // preserving LC_UUID so crash reports symbolicate against the `.dSYM`.
        for bin_name in [&app.executable, &app.daemon] {
            let bin = contents.join("MacOS").join(bin_name);
            let dsym = dsym_dir.join(format!("{bin_name}.dSYM"));
            let mut dsymutil = Command::new("xcrun");
            dsymutil.arg("dsymutil").arg(&bin).arg("-o").arg(&dsym);
            crate::run(&mut dsymutil).with_context(|| format!("dsymutil {bin_name}"))?;
            let dwarf = dsym.join("Contents/Resources/DWARF").join(bin_name);
            require_file(&dwarf, &format!("DWARF file for {bin_name}"))?;
            let mut strip = Command::new("xcrun");
            strip.arg("strip").arg(&bin);
            crate::run(&mut strip).with_context(|| format!("strip {bin_name}"))?;
            verify_uuids(&bin, &dwarf)?;
        }

        let entitlements = root.join("packaging/macos/entitlements.plist");
        require_file(&entitlements, "macOS entitlements")?;
        let nested = contents.join("MacOS").join(&app.daemon);
        match &developer_id {
            Some(id) => {
                if app.daemon != app.executable {
                    sign_nested(&nested, id)?;
                }
                sign_bundle(&app_path, id, &entitlements)?;
            }
            None => {
                eprintln!(
                    "warning: no Developer ID signing identity configured; \
                     ad-hoc signing a test build (not for distribution)"
                );
                if app.daemon != app.executable {
                    sign_nested_adhoc(&nested)?;
                }
                sign_bundle_adhoc(&app_path, &entitlements)?;
            }
        }
        verify_bundle(&app_path)?;

        let dmg_name = format!("{}-{}-macos-{arch}.dmg", app.artifact_slug(), app.version);
        let dmg = out.join(&dmg_name);
        let staging = out.join(".dmg-staging");
        remove_dir_all_if_exists(&staging)?;
        std::fs::create_dir_all(&staging)?;
        let staged_app = staging.join(format!("{}.app", app.name));
        let mut ditto = Command::new("ditto");
        ditto.arg(&app_path).arg(&staged_app);
        crate::run(&mut ditto).context("copy the signed app into the DMG staging folder")?;
        std::os::unix::fs::symlink("/Applications", staging.join("Applications"))
            .context("link /Applications in the DMG staging folder")?;
        // ULMO (LZMA) is natively supported since macOS 10.15 (our minimum is
        // 13.0) and shrinks the disk image ~30% further than UDZO zlib-9.
        let mut hdiutil = Command::new("hdiutil");
        hdiutil
            .args(["create", "-volname", &app.name, "-srcfolder"])
            .arg(&staging)
            .args(["-ov", "-format", "ULMO", "-fs", "HFS+"])
            .arg(&dmg);
        crate::run(&mut hdiutil).context("create the ULMO disk image")?;
        remove_dir_all_if_exists(&staging)?;

        if let Some(id) = &developer_id {
            let mut sign_dmg = Command::new("codesign");
            sign_dmg
                .args(["--force", "--sign", id, "--timestamp"])
                .arg(&dmg);
            crate::run(&mut sign_dmg).context("sign the DMG")?;
        }
        if let Some(profile) = &notary_profile {
            notarize(&dmg, profile)?;
            staple(&dmg)?;
            staple(&app_path)?;
        }

        let checksum = sha256(&dmg)?;
        let sums = out.join("SHA256SUMS.txt");
        std::fs::write(&sums, format!("{checksum}  {dmg_name}\n"))
            .context("write SHA256SUMS.txt")?;

        println!("app: {}", app_path.display());
        println!("dmg: {}", dmg.display());
        println!("dSYMs: {}", dsym_dir.display());
        println!("checksum: {}", sums.display());
        Ok(())
    }

    fn parse_args(args: &[String]) -> Result<Parsed> {
        let mut opts = Options::default();
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--universal" => opts.universal = true,
                "--out" => {
                    i += 1;
                    opts.out = Some(PathBuf::from(
                        args.get(i).context("--out needs a directory")?,
                    ));
                }
                "--sign-identity" => {
                    i += 1;
                    opts.identity = Some(
                        args.get(i)
                            .context("--sign-identity needs a value")?
                            .clone(),
                    );
                }
                "--notary-profile" => {
                    i += 1;
                    opts.notary_profile = Some(
                        args.get(i)
                            .context("--notary-profile needs a keychain profile name")?
                            .clone(),
                    );
                }
                "-h" | "--help" => return Ok(Parsed::Help),
                other => bail!("unknown dist-mac option `{other}`\n{USAGE}"),
            }
            i += 1;
        }
        Ok(Parsed::Run(opts))
    }

    fn require_file(path: &Path, what: &str) -> Result<()> {
        if path.is_file() {
            Ok(())
        } else {
            bail!("missing {what}: {}", path.display())
        }
    }

    fn remove_dir_all_if_exists(path: &Path) -> Result<()> {
        match std::fs::remove_dir_all(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err).with_context(|| format!("remove {}", path.display())),
        }
    }

    fn set_executable(path: &Path) -> Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("chmod {path:?}"))
    }

    fn output(cmd: &mut Command) -> Result<String> {
        let out = cmd.output().with_context(|| format!("run {cmd:?}"))?;
        if !out.status.success() {
            bail!(
                "{cmd:?} failed with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn uuids(text: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix("UUID:") else {
                continue;
            };
            let mut parts = rest.split_whitespace();
            let Some(uuid) = parts.next() else {
                continue;
            };
            let arch = parts
                .find(|p| p.starts_with('(') && p.ends_with(')'))
                .map(|p| p[1..p.len() - 1].to_owned())
                .unwrap_or_default();
            found.push((arch, uuid.to_ascii_lowercase()));
        }
        found.sort();
        found
    }

    fn verify_uuids(bin: &Path, dwarf: &Path) -> Result<()> {
        let bin_uuids = uuids(&output(
            Command::new("xcrun").args(["dwarfdump", "--uuid"]).arg(bin),
        )?);
        let dwarf_uuids = uuids(&output(
            Command::new("xcrun")
                .args(["dwarfdump", "--uuid"])
                .arg(dwarf),
        )?);
        if bin_uuids.is_empty() || bin_uuids != dwarf_uuids {
            bail!(
                "dSYM UUIDs for {} don't match its binary: {bin_uuids:?} vs {dwarf_uuids:?}",
                bin.display()
            );
        }
        Ok(())
    }

    fn sign_nested(bin: &Path, identity: &str) -> Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.args([
            "--force",
            "--sign",
            identity,
            "--options",
            "runtime",
            "--timestamp",
        ])
        .arg(bin);
        crate::run(&mut cmd).with_context(|| format!("sign nested binary {}", bin.display()))
    }

    fn sign_bundle(app: &Path, identity: &str, entitlements: &Path) -> Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.args([
            "--force",
            "--sign",
            identity,
            "--options",
            "runtime",
            "--timestamp",
            "--entitlements",
        ])
        .arg(entitlements)
        .arg(app);
        crate::run(&mut cmd).with_context(|| format!("sign bundle {}", app.display()))
    }

    fn sign_nested_adhoc(bin: &Path) -> Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.args(["--force", "--sign", "-"]).arg(bin);
        crate::run(&mut cmd).with_context(|| format!("ad-hoc sign {}", bin.display()))
    }

    fn sign_bundle_adhoc(app: &Path, entitlements: &Path) -> Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.args(["--force", "--sign", "-", "--entitlements"])
            .arg(entitlements)
            .arg(app);
        crate::run(&mut cmd).with_context(|| format!("ad-hoc sign {}", app.display()))
    }

    fn verify_bundle(app: &Path) -> Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.args(["--verify", "--deep", "--strict", "--verbose=2"])
            .arg(app);
        crate::run(&mut cmd).context("verify the app's code signature")
    }

    fn notarize(dmg: &Path, profile: &str) -> Result<()> {
        let mut cmd = Command::new("xcrun");
        cmd.args(["notarytool", "submit"])
            .arg(dmg)
            .args(["--keychain-profile", profile, "--wait"]);
        let out = cmd.output().context("run xcrun notarytool")?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        print!("{stdout}");
        eprint!("{stderr}");
        if !out.status.success() {
            bail!("notarytool failed with {}", out.status);
        }
        let combined = format!("{stdout}\n{stderr}");
        let accepted = combined.contains("status: Accepted")
            || combined.contains("\"status\":\"Accepted\"")
            || combined.contains("\"status\": \"Accepted\"");
        if !accepted {
            bail!("notarytool did not report status Accepted");
        }
        Ok(())
    }

    fn staple(path: &Path) -> Result<()> {
        let mut staple = Command::new("xcrun");
        staple.args(["stapler", "staple"]).arg(path);
        crate::run(&mut staple).with_context(|| format!("staple {}", path.display()))?;
        let mut validate = Command::new("xcrun");
        validate.args(["stapler", "validate"]).arg(path);
        crate::run(&mut validate).with_context(|| format!("validate staple on {}", path.display()))
    }

    fn sha256(path: &Path) -> Result<String> {
        let out = output(Command::new("shasum").args(["-a", "256"]).arg(path))?;
        let hex = out
            .split_whitespace()
            .next()
            .context("empty shasum output")?
            .to_owned();
        if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("unexpected shasum output: {out}");
        }
        Ok(hex)
    }
}
