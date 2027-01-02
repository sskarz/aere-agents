# Linux packaging

Names, bundle identifier, binary names, homepage and icons come from
`packaging/app.conf`; the version comes from `[workspace.package]` in
`Cargo.toml`.

## Packages (`packaging/linux/package.sh`)

Run after `cargo build --profile dist -p loft-app -p loftd` and
`cargo xtask web --release` (pass `--profile release` or `AERE_PROFILE=release`
if packaging a `--release` build instead; for cross-built ELF binaries, pass
`--strip <target-strip>` / `STRIP=<target-strip>` or `--no-strip`):

```sh
# Validate config, inputs and available packagers without writing anything.
packaging/linux/package.sh --dry-run

# Build the portable tarball, plus a .deb (dpkg-deb) and AppImage (appimagetool)
# when those tools are on PATH. --strict fails if either is missing.
packaging/linux/package.sh --strict
```

Outputs in `target/dist/linux/`:

* `<Name>-linux-<x64|arm64>.tar.gz` — `bin/`, `web/`, `install.sh`,
  `app.conf`, `LICENSE`, `LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md`, desktop
  entry and hicolor icons.
* `<Name>-linux-<x64|arm64>.deb` — installs under `/usr/lib/<package>` with
  `/usr/bin` links, the desktop entry, icons and licences in
  `/usr/share/doc/<package>`.
* `<Name>-linux-<x64|arm64>.AppImage` — `AppDir` with `AppRun`, `usr/lib/
  <package>`, desktop entry and icons.
* `SHA256SUMS.txt` — SHA-256 of every artifact built.

The portable tarball installs per user with `./install.sh` and uninstalls with
`./install.sh uninstall`; the uninstall removes the app and the downloaded
`private/chrome` and `agents` caches of the data home, but leaves chats,
settings and projects alone.

## Manual install layout (`packaging/linux/install.sh`)

`packaging/linux/app.desktop.in` is rendered with the values from
`packaging/app.conf`; there is no second copy of the app name in the template.

```sh
PREFIX=/usr/local
install -Dm755 target/release/<exe> "$PREFIX/bin/<exe>"
install -Dm755 target/release/<daemon> "$PREFIX/bin/<daemon>"
```
