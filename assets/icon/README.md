# Aere Agents app icon

Locked-in direction (**A · Peeking Cue**): Cue peeking up at `-6°` on warm dot-grid paper (`#FBFBF9`) with a checkered halftone shadow, heavy ink stroke (`#111111`), and Aere red rule (`#C92A2A`). Icons at `<= 32 px` use a dedicated optical small cut (no dot grid or checkerboard shadow, heavier ink stroke, wider accent rule, and larger eyes for 16–32 px legibility).

| File | Use |
|---|---|
| `generate.py` | Source generator for every icon asset below (Chrome headless + macOS `iconutil`, zero Python deps) |
| `icon-1024.png` | macOS 1024×1024 master (824×824 Apple squircle inset 100, transparent margin) |
| `AppIcon.icns` | macOS bundle icon (`CFBundleIconFile` = `AppIcon`), 16–512@2x |
| `AppIcon.iconset/` | Source PNGs for `AppIcon.icns` (optical small cut at 16, 16@2x, 32) |
| `aere-agents.ico` | Windows multi-size icon (16, 24, 32, 48, 64, 128, 256) with freeform checker shadow & ink rim |
| `aere-agents.svg` | Scalable light icon (Linux hicolor `scalable/apps/`, docs) |
| `aere-agents-dark.svg` | Scalable dark-mode icon |
| `png/aere-agents-{16..1024}.png` | Linux hicolor PNGs, web favicon (`128`), in-app brand (`256`), runtime Dock icon (`512`) |
| `dev/` | Dev build variant with blue accent stripe (`#0B74C4`) so dev builds never look like the installed app |

## Regenerate (macOS)

```sh
python3 assets/icon/generate.py
```
