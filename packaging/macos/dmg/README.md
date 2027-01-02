# macOS DMG window artwork & layout (`A · Cue Guiding`)

Custom Finder window for `Aere Agents` disk images, using the same `dmgbuild`
layout geometry as Aere Browser (`660×400` canvas, `128 px` icons at `(165, 200)`
and `(495, 200)`, Retina `.background.tiff` at the image root combined from
`background.png` + `background@2x.png` via `tiffutil`, and `.VolumeIcon.icns`).

`cargo xtask dist-mac` invokes `packaging/macos/make-dmg.sh` automatically
before Developer ID signing and notarization.

## Build a DMG directly from a signed `.app`

```sh
packaging/macos/make-dmg.sh "target/dist/macos/Aere Agents.app" "target/dist/macos/Aere-Agents-0.0.1-macos-arm64.dmg"
```

## Regenerate background PNGs

```sh
python3 packaging/macos/dmg/render_background.py
```

## Vendored build-time wheels (`wheels/`)

`wheels/` holds three pure-Python, hash-pinned wheels installed offline into a
throwaway venv by `packaging/macos/make-dmg.sh` so DMG builds run without
network access, Finder AppleScript, or macOS Automation prompts. They are used
only at packaging time and are never copied into the app bundle or disk image
(`cargo-deny` does not scan Python wheels, so they are recorded here):

| Wheel | Version | Upstream | License | SHA-256 |
|---|---|---|---|---|
| `dmgbuild-1.6.5-py3-none-any.whl` | 1.6.5 | https://github.com/dmgbuild/dmgbuild | MIT (note: wheel `METADATA` header says `New BSD`, while its classifier and bundled `LICENSE` file contain the MIT License text; both MIT and BSD-3-Clause are allowed by `deny.toml`) | `e19ab8c5e8238e6455d9ccb9175817be7fd62b9cdd1eef20f63dd88e0ec469ab` |
| `ds_store-1.3.1-py3-none-any.whl` | 1.3.1 | https://github.com/al45stair/ds_store | MIT | `fbacbb0bd5193ab3e66e5a47fff63619f15e374ffbec8ae29744251a6c8f05b5` |
| `mac_alias-2.2.2-py3-none-any.whl` | 2.2.2 | https://github.com/al45stair/mac_alias | MIT | `504ab8ac546f35bbd75ad014d6ad977c426660aa721f2cd3acf3dc2f664141bd` |
