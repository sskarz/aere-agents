# macOS DMG window artwork & layout (`A · Cue Guiding`)

Custom Finder window for `Aere Agents` disk images, using the same `dmgbuild`
layout geometry as Aere Browser (`660×400` canvas, `128 px` icons at `(165, 200)`
and `(495, 200)`, hidden `.background/` Retina TIFF, custom volume icon).

## Build a DMG from a signed `.app`

```sh
packaging/macos/make-dmg.sh "target/dist/macos/Aere Agents.app" "target/dist/macos/Aere-Agents-0.0.1-macos-arm64.dmg"
```

## Regenerate background PNGs

```sh
python3 packaging/macos/dmg/render_background.py
```

## Build-time wheels

`wheels/` holds hash-pinned MIT-licensed wheels (`dmgbuild 1.6.5`, `ds_store 1.3.1`,
`mac_alias 2.2.2`) so DMG builds run offline without Finder AppleScript or
Automation prompts. They are used only at packaging time and never ship in the app.
