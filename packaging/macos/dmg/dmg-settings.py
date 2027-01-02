# dmgbuild settings for the Aere Agents macOS disk image.
# packaging/macos/make-dmg.sh runs dmgbuild with:
#   -D stage=<staging dir> -D art=<this dir> [-D app="Aere Agents.app"]
# Lays out the Finder window to match Aere Browser's exact 660x400 canvas:
#   Aere Agents.app at (165, 200), Applications symlink at (495, 200),
#   128 px icons, 13 pt bottom labels, and background.png + background@2x.png
#   combined by tiffutil into a Retina .background.tiff at the image root.
# Licence files sit below the visible fold (scroll to inspect) so the window
# shows only Cue guiding the drag.
import os.path

stage = defines["stage"]  # noqa: F821 (dmgbuild injects `defines`)
art = defines["art"]  # noqa: F821
app = defines.get("app", "Aere Agents.app")  # noqa: F821

license_files = [
    name
    for name in ("LICENSE.txt", "LICENSE-APACHE.txt", "Third-Party Notices.txt")
    if os.path.exists(os.path.join(stage, name))
]

# ULMO (LZMA) is natively supported since macOS 10.15 (minimum 13.0) and
# shrinks the disk image ~30% further than UDZO zlib-9.
format = "ULMO"
filesystem = "APFS"
files = [os.path.join(stage, name) for name in [app, *license_files]]
symlinks = {"Applications": "/Applications"}
# Never set hide_extensions: it writes Finder metadata onto the signed .app
# bundle, causing `codesign --verify --strict` to fail. Finder hides ".app".

background = os.path.join(art, "background.png")
_volume_icon = os.path.join(stage, app, "Contents", "Resources", "AppIcon.icns")
if os.path.isfile(_volume_icon):
    icon = _volume_icon

# Window bounds include the ~28 pt Finder title bar (no toolbar/sidebar/path/status).
window_rect = ((200, 140), (660, 428))
default_view = "icon-view"
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
icon_size = 128
text_size = 13
label_pos = "bottom"
icon_locations = {
    app: (165, 200),
    "Applications": (495, 200),
}
for _idx, _name in enumerate(license_files):
    icon_locations[_name] = (165 + _idx * 165, 560)
