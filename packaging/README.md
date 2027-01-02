# Packaging (Piece 18)

One central file, `packaging/app.conf`, holds the visible app name, bundle
identifier, binary names, data folder, homepage and icon paths. The version is
read from `[workspace.package]` in `Cargo.toml`. Piece 14 only changes those
two central values once.

| Platform | Package files | Outputs |
|---|---|---|
| macOS | `cargo xtask dist-mac` ([README](macos/README.md)) | `<Name>.app`, ULMO (LZMA) `.dmg` with `Applications` link, `SHA256SUMS.txt`, `dSYMs/` |
| Windows | `packaging/windows/package.ps1` ([README](windows/README.md)) | portable `.zip`, per-user Inno Setup 6.7.4 installer, `SHA256SUMS.txt` |
| Linux | `packaging/linux/package.sh` ([README](linux/README.md)) | portable `.tar.gz`, `.deb`, `.AppImage`, `SHA256SUMS.txt` |
| Updates | `packaging/update-feed/make_appcast.py` ([README](update-feed/README.md)) | Sparkle-compatible `appcast.xml` (signed with Ed25519, offline) |

Every package carries `LICENSE`, `LICENSE-APACHE` and `THIRD_PARTY_NOTICES.md`.
All three platform scripts validate their inputs before writing anything and
support a dry run (`cargo xtask dist-mac --help`,
`package.ps1 -DryRun`, `package.sh --dry-run`).

## Signing and notarization (macOS)

`cargo xtask dist-mac` reads `AERE_AGENTS_SIGN_IDENTITY` (or
`--sign-identity`; the old `AGENTLOFT_SIGN_IDENTITY` still works) for Developer ID signing with the hardened runtime,
`--options runtime --timestamp`, and `packaging/macos/entitlements.plist`
(`com.apple.security.device.audio-input`). Without an identity it ad-hoc signs
a test bundle and prints a warning. `AERE_AGENTS_NOTARY_PROFILE` (or
`--notary-profile`; the old `AGENTLOFT_NOTARY_PROFILE` still works) runs `xcrun notarytool submit --keychain-profile <name>
--wait`, then `xcrun stapler staple`/`validate`; no password or key is ever
printed or passed on a command line.

## Updates and network

The update-feed generator is a build-time script only. The app checks the
signed feed when Check for Updates is pressed, or at the engine's start only
when Settings ▸ About & Updates ▸ Automatic Update Checks is on
(`docs/network.md`). Publishing a feed or any package needs Sanskar's yes,
each time.

## Checks

```sh
sh -n packaging/linux/package.sh packaging/linux/install.sh
python3 packaging/update-feed/test_make_appcast.py -v
cargo fmt --all --check
```
