# Aere Agents app icon

Final icon: **Cue**, the index card with two eyes on warm paper with a faint dot grid and a red stripe — Aere Agents' icon, taken from Aere Agents for iPhone (`phone/Aere Agents/Assets.xcassets/AppIcon.appiconset/AppIcon.png` in `aere-browser`). On this computer's icons it sits on the macOS icon grid: an 824×824 rounded tile inset 100 on a 1024 canvas (corner radius 185.4), transparent outside.

| File | Use |
|---|---|
| `icon-1024.png` | Master, 1024×1024 RGBA with a transparent margin. Regenerate everything else from this. |
| `AppIcon.icns` | macOS bundle icon (`CFBundleIconFile` = `AppIcon`), 16–512@2x |
| `AppIcon.iconset/` | Source for the `.icns` (`iconutil -c icns AppIcon.iconset`) |
| `aere-agents.ico` | Windows (16, 24, 32, 48, 64, 128, 256) |
| `png/aere-agents-{16,24,32,48,64,128,256,512,1024}.png` | Linux hicolor theme, docs/README, in-app use (e.g. About window, sidebar header), web favicon |
| `dev/` | The same icon with its red stripe turned blue, for dev bundles and `cargo run`, so they can't be taken for the installed app in the Dock |

## Regenerate (macOS)

Resize `icon-1024.png` (or `dev/icon-1024.png`) with `sips`, then:

```sh
cd assets/icon
for s in 16 32 128 256 512; do
  sips -z $s $s icon-1024.png --out AppIcon.iconset/icon_${s}x${s}.png
  sips -z $((s*2)) $((s*2)) icon-1024.png --out AppIcon.iconset/icon_${s}x${s}@2x.png
done
iconutil -c icns AppIcon.iconset -o AppIcon.icns
```
