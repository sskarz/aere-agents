# Windows packaging

Names, bundle identifier, homepage, data folder and icon come from
`packaging/app.conf`; the version comes from `[workspace.package]` in
`Cargo.toml`. The Inno Setup script (`app.iss`) has no hardcoded app name.

## Build packages (`packaging/windows/package.ps1`)

Run after `cargo build --profile dist -p loft-app -p loftd` and
`cargo xtask web --release` (pass `-Profile release` or set `AERE_PROFILE=release`
if packaging a `--release` build instead):

```powershell
# Validate config, inputs and Inno Setup version, print the plan, write nothing.
.\packaging\windows\package.ps1 -DryRun

# Build the portable zip and the Inno Setup installer.
.\packaging\windows\package.ps1 -SkipZip:$false -SkipInstaller:$false

# Only one of them, or point at a specific ISCC.exe / output folder.
.\packaging\windows\package.ps1 -SkipInstaller
.\packaging\windows\package.ps1 -Iscc "C:\Tools\Inno Setup 6\ISCC.exe" -OutDir "C:\aere-dist"
```

Outputs in `target\dist\windows\`:

* `<Name>-windows-x64.zip` — binaries, `web\`, `LICENSE`,
  `LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md`.
* `<Name>-windows-x64-setup.exe` — per-user Inno Setup 6 installer (no
  administrator rights), with a desktop-icon task, clean uninstall, and
  removal of the downloaded `private\chrome` and `agents` caches under the
  user's data home while leaving chats, settings and projects.
* `SHA256SUMS.txt` — SHA-256 of both artifacts.

The installer is pinned to **Inno Setup 6.7.4**. `package.ps1` refuses a
different ISCC version; install the official release:

<https://github.com/jrsoftware/issrc/releases/download/is-6_7_4/innosetup-6.7.4.exe>

SHA-256 of that installer (same digest as before, checked 2026-11-18 and
verified in CI): `a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c`