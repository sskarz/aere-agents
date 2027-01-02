#!/usr/bin/env python3
"""Generate Aere Agents production app icons (Direction A: Peeking Cue).

Produces macOS (.icns + .iconset + dev blue variant), Windows (.ico),
Linux/Web (.png ladder + scalable light/dark .svg) from one SVG source.
Requires Google Chrome (for headless vector rasterization) and macOS
`iconutil` (for .icns packaging). Zero third-party Python dependencies.
"""

from __future__ import annotations

import os
import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent

SQUIRCLE_D = (
    "M 512 0 C 804 0 908 0 966 58 C 1024 116 1024 220 1024 512 "
    "C 1024 804 1024 908 966 966 C 908 1024 804 1024 512 1024 "
    "C 220 1024 116 1024 58 966 C 0 908 0 804 0 512 "
    "C 0 220 0 116 58 58 C 116 0 220 0 512 0 Z"
)
CARD_D = (
    "M 138 396 Q 138 288 246 288 L 776 288 Q 884 288 884 396 "
    "L 884 1120 L 138 1120 Z"
)

PALETTES = {
    "light": {
        "bg_top": "#FBFBF9",
        "bg_bot": "#FBFBF9",
        "card_fill": "#FFFFFF",
        "ink": "#111111",
        "accent": "#C92A2A",
        "dot_op": 0.13,
        "chk_color": "#111111",
        "chk_op": 1.0,
        "rim": "rgba(17,17,17,0.14)",
        "small_rim": "rgba(17,17,17,0.28)",
        "sheen_top": 0.28,
        "sheen_bot": 0.03,
    },
    "dev": {
        "bg_top": "#FBFBF9",
        "bg_bot": "#FBFBF9",
        "card_fill": "#FFFFFF",
        "ink": "#111111",
        "accent": "#0B74C4",
        "dot_op": 0.13,
        "chk_color": "#111111",
        "chk_op": 1.0,
        "rim": "rgba(17,17,17,0.14)",
        "small_rim": "rgba(17,17,17,0.28)",
        "sheen_top": 0.28,
        "sheen_bot": 0.03,
    },
    "dark": {
        "bg_top": "#313131",
        "bg_bot": "#141414",
        "card_fill": "#1C1C1B",
        "ink": "#F2F2EE",
        "accent": "#FF6B6B",
        "dot_op": 0.0,
        "chk_color": "#F2F2EE",
        "chk_op": 0.24,
        "rim": "rgba(255,255,255,0.14)",
        "small_rim": "rgba(255,255,255,0.26)",
        "sheen_top": 0.12,
        "sheen_bot": 0.14,
    },
}

MACOS_ICONSET_SPECS = [
    ("icon_16x16.png", 16, True),
    ("icon_16x16@2x.png", 32, True),
    ("icon_32x32.png", 32, True),
    ("icon_32x32@2x.png", 64, False),
    ("icon_128x128.png", 128, False),
    ("icon_128x128@2x.png", 256, False),
    ("icon_256x256.png", 256, False),
    ("icon_256x256@2x.png", 512, False),
    ("icon_512x512.png", 512, False),
    ("icon_512x512@2x.png", 1024, False),
]

PNG_LADDER_SIZES = [16, 24, 32, 48, 64, 128, 256, 512, 1024]
WINDOWS_ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]


def find_chrome() -> str:
    env = os.environ.get("CHROME")
    if env and pathlib.Path(env).is_file():
        return env
    candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        shutil.which("google-chrome") or "",
        shutil.which("chromium") or "",
    ]
    for path in candidates:
        if path and pathlib.Path(path).is_file():
            return path
    raise RuntimeError("Google Chrome / Chromium not found; set CHROME=/path/to/chrome")


def build_cue_svg(
    *,
    variant: str = "light",
    small: bool = False,
    framing: str = "macos",
) -> str:
    """Build Direction A (Peeking Cue) SVG.

    framing:
      - "macos": 824x824 Apple squircle centered (inset 100) on 1024x1024 canvas
      - "windows": freeform 0.88 scale with outer checkerboard shadow & ink rim
      - "fullbleed": edge-to-edge 1024x1024 squircle (Linux scalable SVG)
    """
    pal = PALETTES[variant]
    stroke = 64 if small else 52
    rule_h = 84 if small else 68
    eye_rx = 96 if small else 86
    eye_ry = 120 if small else 112
    glint_r = 42 if small else 41
    look_x, look_y = 0.22, -0.18
    dx = look_x * eye_rx * 0.24
    dy = look_y * eye_ry * 0.18
    glint_dx = eye_rx * 0.26 + look_x * eye_rx * 0.16
    glint_dy = -eye_ry * 0.34 + look_y * eye_ry * 0.18

    cx, cy, spread = 511.0, 725.0, 152.0
    lx = cx - spread + dx
    rx_pos = cx + spread + dx
    ey = cy + dy

    dot_pattern = ""
    if not small and pal["dot_op"] > 0:
        dot_pattern = (
            '    <pattern id="dots" width="42" height="42" patternUnits="userSpaceOnUse">\n'
            f'      <rect x="17.25" y="17.25" width="7.5" height="7.5" rx="1.5" '
            f'fill="{pal["ink"]}" fill-opacity="{pal["dot_op"]}"/>\n'
            "    </pattern>\n"
        )

    chk_pattern = ""
    if not small:
        chk_pattern = (
            '    <pattern id="chk" width="24" height="24" patternUnits="userSpaceOnUse">\n'
            f'      <rect x="0" y="0" width="12" height="12" fill="{pal["chk_color"]}" fill-opacity="{pal["chk_op"]}"/>\n'
            f'      <rect x="12" y="12" width="12" height="12" fill="{pal["chk_color"]}" fill-opacity="{pal["chk_op"]}"/>\n'
            "    </pattern>\n"
        )

    win_shadow_pattern = ""
    if framing == "windows" and not small:
        win_shadow_pattern = (
            '    <pattern id="wsh" width="20" height="20" patternUnits="userSpaceOnUse">\n'
            f'      <rect width="10" height="10" fill="{pal["ink"]}" fill-opacity="0.45"/>\n'
            f'      <rect x="10" y="10" width="10" height="10" fill="{pal["ink"]}" fill-opacity="0.45"/>\n'
            "    </pattern>\n"
        )

    macos_shadow_filter = ""
    if framing == "macos" and not small:
        macos_shadow_filter = (
            '    <filter id="tile-shadow" x="-15%" y="-15%" width="130%" height="135%">\n'
            '      <feDropShadow dx="0" dy="14" stdDeviation="16" flood-color="#000000" flood-opacity="0.16"/>\n'
            '      <feDropShadow dx="0" dy="2" stdDeviation="4" flood-color="#000000" flood-opacity="0.10"/>\n'
            "    </filter>\n"
        )

    dot_rect = (
        '      <rect width="1024" height="1024" fill="url(#dots)"/>\n'
        if (not small and pal["dot_op"] > 0)
        else ""
    )
    card_shadow = (
        f'        <path d="{CARD_D}" transform="translate(36 26)" fill="url(#chk)"/>\n'
        if not small
        else ""
    )

    tile_inner = (
        '    <g clip-path="url(#sq)">\n'
        '      <rect width="1024" height="1024" fill="url(#bg)"/>\n'
        f"{dot_rect}"
        '      <g transform="rotate(-6 512 720)">\n'
        f"{card_shadow}"
        f'        <path d="{CARD_D}" fill="{pal["card_fill"]}"/>\n'
        f'        <rect x="154" y="446" width="714" height="{rule_h}" fill="{pal["accent"]}"/>\n'
        f'        <path d="{CARD_D}" fill="none" stroke="{pal["ink"]}" stroke-width="{stroke}" stroke-linejoin="round"/>\n'
        f'        <g transform="translate({lx:.2f} {ey:.2f})">\n'
        f'          <ellipse cx="0" cy="0" rx="{eye_rx}" ry="{eye_ry}" fill="{pal["ink"]}"/>\n'
        f'          <circle cx="{glint_dx:.2f}" cy="{glint_dy:.2f}" r="{glint_r}" fill="{pal["card_fill"]}"/>\n'
        "        </g>\n"
        f'        <g transform="translate({rx_pos:.2f} {ey:.2f})">\n'
        f'          <ellipse cx="0" cy="0" rx="{eye_rx}" ry="{eye_ry}" fill="{pal["ink"]}"/>\n'
        f'          <circle cx="{glint_dx:.2f}" cy="{glint_dy:.2f}" r="{glint_r}" fill="{pal["card_fill"]}"/>\n'
        "        </g>\n"
        "      </g>\n"
        '      <rect width="1024" height="1024" fill="url(#sheen)"/>\n'
        "    </g>\n"
    )

    if framing == "macos":
        rim_stroke = pal["small_rim"] if small else pal["rim"]
        rim_w = 18 if small else 8
        scale = 824.0 / 1024.0
        filter_attr = ' filter="url(#tile-shadow)"' if not small else ""
        scene = (
            f'  <g transform="translate(100 100) scale({scale:.7f})"{filter_attr}>\n'
            f"{tile_inner}"
            f'    <path d="{SQUIRCLE_D}" fill="none" stroke="{rim_stroke}" stroke-width="{rim_w}"/>\n'
            "  </g>\n"
        )
    elif framing == "windows":
        rim_w = 38 if small else 16
        outer_shadow = (
            f'  <g transform="translate(72 72) scale(0.88)"><path d="{SQUIRCLE_D}" fill="url(#wsh)"/></g>\n'
            if not small
            else ""
        )
        scene = (
            f"{outer_shadow}"
            '  <g transform="translate(46 46) scale(0.88)">\n'
            f"{tile_inner}"
            f'    <path d="{SQUIRCLE_D}" fill="none" stroke="{pal["ink"]}" stroke-width="{rim_w}"/>\n'
            "  </g>\n"
        )
    else:
        rim_w = 16 if small else 8
        scene = (
            f"{tile_inner}"
            f'  <path d="{SQUIRCLE_D}" fill="none" stroke="{pal["rim"]}" stroke-width="{rim_w}"/>\n'
        )

    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" role="img" aria-label="Aere Agents">\n'
        "  <title>Aere Agents</title>\n"
        "  <defs>\n"
        f'    <clipPath id="sq"><path d="{SQUIRCLE_D}"/></clipPath>\n'
        '    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">\n'
        f'      <stop offset="0%" stop-color="{pal["bg_top"]}"/>\n'
        f'      <stop offset="100%" stop-color="{pal["bg_bot"]}"/>\n'
        "    </linearGradient>\n"
        '    <linearGradient id="sheen" x1="0" y1="0" x2="0" y2="1">\n'
        f'      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="{pal["sheen_top"]}"/>\n'
        '      <stop offset="22%" stop-color="#FFFFFF" stop-opacity="0"/>\n'
        f'      <stop offset="100%" stop-color="#000000" stop-opacity="{pal["sheen_bot"]}"/>\n'
        "    </linearGradient>\n"
        f"{dot_pattern}"
        f"{chk_pattern}"
        f"{win_shadow_pattern}"
        f"{macos_shadow_filter}"
        "  </defs>\n"
        f"{scene}"
        "</svg>\n"
    )


def render_svg_png(chrome: str, svg_text: str, size: int, dest: pathlib.Path, work: pathlib.Path) -> None:
    html_path = work / f"render_{dest.stem}_{size}.html"
    html_path.write_text(
        "<!doctype html><html><head><meta charset='utf-8'>"
        "<style>*{margin:0;padding:0}html,body{background:transparent;overflow:hidden;}"
        f"svg{{display:block;width:{size}px;height:{size}px;}}</style>"
        f"</head><body>{svg_text}</body></html>",
        encoding="utf-8",
    )
    dest.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [
            chrome,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            "--default-background-color=00000000",
            "--force-device-scale-factor=1",
            f"--window-size={size},{size}",
            f"--screenshot={dest}",
            html_path.as_uri(),
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    # Verify exact PNG dimensions.
    header = dest.read_bytes()[:24]
    if header[:8] != b"\x89PNG\r\n\x1a\n":
        raise RuntimeError(f"invalid PNG generated: {dest}")
    w, h = struct.unpack(">II", header[16:24])
    if (w, h) != (size, size):
        raise RuntimeError(f"{dest}: expected {size}x{size}, got {w}x{h}")


def pack_ico(entries: list[tuple[int, bytes]], dest: pathlib.Path) -> None:
    """Pack PNG-compressed 32-bit RGBA icons into a Windows .ico file."""
    count = len(entries)
    header = struct.pack("<HHH", 0, 1, count)
    offset = 6 + count * 16
    directory = bytearray()
    payload = bytearray()
    for size, png_bytes in entries:
        dim = 0 if size >= 256 else size
        directory += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png_bytes), offset)
        payload += png_bytes
        offset += len(png_bytes)
    dest.write_bytes(header + directory + payload)


def build_icns(iconset_dir: pathlib.Path, out_icns: pathlib.Path) -> None:
    subprocess.run(
        ["iconutil", "-c", "icns", str(iconset_dir), "-o", str(out_icns)],
        check=True,
    )


def main() -> int:
    chrome = find_chrome()
    print(f"Using Chrome: {chrome}")

    # 1. Scalable SVGs (Linux & brand)
    (HERE / "aere-agents.svg").write_text(
        build_cue_svg(variant="light", small=False, framing="fullbleed"),
        encoding="utf-8",
    )
    (HERE / "aere-agents-dark.svg").write_text(
        build_cue_svg(variant="dark", small=False, framing="fullbleed"),
        encoding="utf-8",
    )
    print("Wrote aere-agents.svg and aere-agents-dark.svg")

    with tempfile.TemporaryDirectory(prefix="aere-icons-") as td:
        work = pathlib.Path(td)

        # 2. macOS Release AppIcon.iconset + AppIcon.icns + icon-1024.png
        iconset = HERE / "AppIcon.iconset"
        iconset.mkdir(exist_ok=True)
        macos_full_svg = build_cue_svg(variant="light", small=False, framing="macos")
        macos_small_svg = build_cue_svg(variant="light", small=True, framing="macos")

        cache: dict[tuple[str, int, bool], pathlib.Path] = {}
        for filename, size, is_small in MACOS_ICONSET_SPECS:
            dest = iconset / filename
            key = ("macos-light", size, is_small)
            if key in cache:
                shutil.copyfile(cache[key], dest)
            else:
                svg = macos_small_svg if is_small else macos_full_svg
                render_svg_png(chrome, svg, size, dest, work)
                cache[key] = dest
        shutil.copyfile(iconset / "icon_512x512@2x.png", HERE / "icon-1024.png")
        build_icns(iconset, HERE / "AppIcon.icns")
        print("Wrote AppIcon.iconset/, icon-1024.png, AppIcon.icns")

        # 3. PNG ladder (Linux hicolor, Web icon, in-app brand & Dock)
        png_dir = HERE / "png"
        png_dir.mkdir(exist_ok=True)
        for size in PNG_LADDER_SIZES:
            is_small = size <= 32
            dest = png_dir / f"aere-agents-{size}.png"
            key = ("macos-light", size, is_small)
            if key in cache:
                shutil.copyfile(cache[key], dest)
            else:
                svg = macos_small_svg if is_small else macos_full_svg
                render_svg_png(chrome, svg, size, dest, work)
                cache[key] = dest
        print("Wrote png/aere-agents-{16..1024}.png")

        # 4. Dev variant (blue stripe for cargo run & dev bundles)
        dev_dir = HERE / "dev"
        dev_dir.mkdir(exist_ok=True)
        dev_iconset = work / "DevIcon.iconset"
        dev_iconset.mkdir()
        dev_full_svg = build_cue_svg(variant="dev", small=False, framing="macos")
        dev_small_svg = build_cue_svg(variant="dev", small=True, framing="macos")
        for filename, size, is_small in MACOS_ICONSET_SPECS:
            dest = dev_iconset / filename
            key = ("macos-dev", size, is_small)
            if key in cache:
                shutil.copyfile(cache[key], dest)
            else:
                svg = dev_small_svg if is_small else dev_full_svg
                render_svg_png(chrome, svg, size, dest, work)
                cache[key] = dest
        shutil.copyfile(dev_iconset / "icon_512x512@2x.png", dev_dir / "icon-1024.png")
        shutil.copyfile(dev_iconset / "icon_512x512.png", dev_dir / "aere-agents-512.png")
        build_icns(dev_iconset, dev_dir / "AppIcon.icns")
        print("Wrote dev/{icon-1024.png,aere-agents-512.png,AppIcon.icns}")

        # 5. Windows multi-resolution .ico (freeform with outer checker shadow & ink rim)
        win_full_svg = build_cue_svg(variant="light", small=False, framing="windows")
        win_small_svg = build_cue_svg(variant="light", small=True, framing="windows")
        ico_entries: list[tuple[int, bytes]] = []
        for size in WINDOWS_ICO_SIZES:
            is_small = size <= 32
            tmp_png = work / f"win-{size}.png"
            render_svg_png(chrome, win_small_svg if is_small else win_full_svg, size, tmp_png, work)
            ico_entries.append((size, tmp_png.read_bytes()))
        pack_ico(ico_entries, HERE / "aere-agents.ico")
        print("Wrote aere-agents.ico (16, 24, 32, 48, 64, 128, 256)")

    return 0


if __name__ == "__main__":
    sys.exit(main())
