# macOS package

`cargo xtask dist-mac` builds the shipping `.app` with `--profile dist`,
extracts `.dSYM` bundles before stripping the shipped binaries, signs it, and
runs `packaging/macos/make-dmg.sh` to create a custom-layout ULMO (LZMA)
`.dmg` (`packaging/macos/dmg/`, with an `Applications` link and Retina
background) plus a `SHA256SUMS.txt` file. It reads its name, bundle
identifier, version, binary names and icon paths from `packaging/app.conf` and
`Cargo.toml`.

```sh
# arm64 on an Apple-silicon Mac (or x64 on an Intel Mac)
cargo xtask dist-mac

# universal (needs rustup target add x86_64-apple-darwin aarch64-apple-darwin)
cargo xtask dist-mac --universal

# put the files somewhere else (default: target/dist/macos)
cargo xtask dist-mac --out /path/to/stage

# sign with Developer ID and notarize with a notarytool keychain profile
AERE_AGENTS_SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" \
AERE_AGENTS_NOTARY_PROFILE="profile-name" \
cargo xtask dist-mac
```

* Without `AERE_AGENTS_SIGN_IDENTITY` (or `--sign-identity`; the old
  `AGENTLOFT_SIGN_IDENTITY` still works), the bundle is
  ad-hoc signed so an arm64 test build can still run. This is the CI fallback:
  never use an ad-hoc build for distribution.
* With a signing identity, both binaries are signed inside-out with the
  hardened runtime and a secure timestamp, then the app bundle is signed with
  `packaging/macos/entitlements.plist` (`com.apple.security.device.audio-input`).
  The DMG is signed too.
* With `AERE_AGENTS_NOTARY_PROFILE` (or `--notary-profile`; the old
  `AGENTLOFT_NOTARY_PROFILE` still works), the DMG is submitted
  with `xcrun notarytool --keychain-profile <profile> --wait`, then both the
  DMG and the app are stapled and validated with `xcrun stapler`. The profile
  lives in the login keychain; no password is passed on a command line or
  printed.
* `dSYMs/` next to the app contains `<executable>.dSYM` and `<daemon>.dSYM`,
  generated with `xcrun dsymutil` from the built binaries before `xcrun strip`
  and `codesign`, and checked against their UUIDs with `xcrun dwarfdump --uuid`
  after stripping. Keep these with the release for crash symbolication.

Outputs under `target/dist/macos/`:

* `<AppName>.app`
* `<Slug>-<version>-macos-<arm64|x64|universal>.dmg`
* `SHA256SUMS.txt`
* `dSYMs/`

All three licence files (`LICENSE`, `LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md`)
are copied into `Contents/Resources/` and therefore travel inside the app and
the DMG. Nothing is published to the network unless notarization is configured.
