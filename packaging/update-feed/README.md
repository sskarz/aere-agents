# Signed update feed

`make_appcast.py` writes a Sparkle 2-compatible `appcast.xml` for one release.
It is a build-time tool: it never runs inside the app and makes no network
requests. Aere Agents does not ask a server for updates at launch (see
`docs/network.md`); publishing a feed needs Sanskar's yes.

```sh
# One-time: derive the public key to put in the app's Info.plist as SUPublicEDKey.
python3 packaging/update-feed/make_appcast.py \
  --private-key /path/to/seed.b64 --print-public-key

# Write a signed feed after a DMG is built.
python3 packaging/update-feed/make_appcast.py \
  --dmg target/dist/macos/Agentloft-0.0.13-macos-arm64.dmg \
  --version 0.0.13 --build 0.0.13 \
  --url-base https://github.com/sskarz/aere-agents/releases/download/v0.0.13 \
  --link-url https://github.com/sskarz/aere-agents \
  --private-key /path/to/seed.b64 \
  --output target/dist/macos/appcast.xml
```

* The private key is a 32-byte Ed25519 seed written as base64 (Sparkle's
  format) or 64 hex characters; the file path is the only thing passed on the
  command line and its contents are never printed.
* Enclosure signatures are standard Ed25519 (`sparkle:edSignature`, base64 of
  the 64-byte signature) over the exact DMG bytes. `--public-key` checks the
  seed against the expected `SUPublicEDKey` before writing.
* `--unsigned` writes a feed without a signature, only for schema tests.
* Feed, enclosure, link and release-notes URLs must be `https://`; plain
  `http://` is accepted only for `localhost`, `127.0.0.1` or `::1` local tests.
* The app name comes from `packaging/app.conf`; the version defaults to
  `[workspace.package]` in `Cargo.toml`, and `--build` defaults to the version.

Run the offline schema and RFC 8032 Ed25519 tests with:

```sh
python3 packaging/update-feed/test_make_appcast.py -v
```
