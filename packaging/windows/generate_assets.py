#!/usr/bin/env python3
"""Generate Inno Setup 6 Cue wizard bitmaps for Windows installers.

Renders Cue artwork via headless Chrome to PNG, then writes standard 24-bit
uncompressed Windows BMP files (BITMAPINFOHEADER, BI_RGB) at 100%, 150%, and
200% DPI for WizardImageFile and WizardSmallImageFile. Zero third-party deps.
"""

from __future__ import annotations

import os
import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

HERE = pathlib.Path(__file__).resolve().parent
ASSETS = HERE / "assets"

WIZARD_SIDE_SIZES = [
    ("wizard-cue-100", 164, 314),
    ("wizard-cue-150", 246, 471),
    ("wizard-cue-200", 328, 628),
]

WIZARD_SMALL_SIZES = [
    ("wizard-small-100", 55, 55),
    ("wizard-small-150", 83, 83),
    ("wizard-small-200", 110, 110),
]

SIDE_HTML = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
* { box-sizing: border-box; margin: 0; padding: 0; }
html {
  margin: 0;
  padding: 0;
  width: 164px;
  height: 314px;
  overflow: hidden;
  background-color: #F7F5EF;
}
body {
  width: 164px;
  height: 314px;
  overflow: hidden;
  background-color: #F7F5EF;
  background-image: radial-gradient(#D9D5CB 1.4px, transparent 1.5px);
  background-size: 16px 16px;
  background-position: 8px 8px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: space-between;
  padding: 24px 10px 0;
  border-right: 1px solid #E3DFD6;
  font-family: -apple-system, 'Segoe UI', system-ui, sans-serif;
}
.brand {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
}
.wordmark {
  font-size: 11px;
  font-weight: 800;
  letter-spacing: 0.10em;
  text-transform: uppercase;
  color: #C92A2A;
}
.rule {
  width: 28px;
  height: 2.5px;
  border-radius: 2px;
  background: #151515;
  opacity: 0.18;
}
.cue {
  width: 132px;
  height: 158px;
  margin-bottom: -18px;
  transform: rotate(-6deg);
}
</style>
</head>
<body>
  <div class="brand">
    <div class="wordmark">Aere Agents</div>
    <div class="rule"></div>
  </div>
  <div class="cue">
    <svg viewBox="-14 -14 112 128" width="132" height="158" xmlns="http://www.w3.org/2000/svg">
      <defs>
        <pattern id="chk" width="4" height="4" patternUnits="userSpaceOnUse">
          <rect width="2" height="2" fill="#151515"/>
          <rect x="2" y="2" width="2" height="2" fill="#151515"/>
        </pattern>
        <clipPath id="clip"><rect x="0" y="0" width="79" height="106" rx="12"/></clipPath>
      </defs>
      <rect x="5.5" y="5.5" width="79" height="106" rx="12" fill="url(#chk)" stroke="url(#chk)" stroke-width="5.6"/>
      <rect x="0" y="0" width="79" height="106" rx="12" fill="#FBF9F4"/>
      <line x1="2" y1="19" x2="77" y2="19" stroke="#C92A2A" stroke-width="7" clip-path="url(#clip)"/>
      <rect x="0" y="0" width="79" height="106" rx="12" fill="none" stroke="#151515" stroke-width="5.8" stroke-linejoin="round"/>
      <g transform="translate(27, 45)">
        <ellipse cx="0" cy="0" rx="9.8" ry="12.6" fill="#151515"/>
        <circle cx="3.6" cy="-3.8" r="4.8" fill="#FBF9F4"/>
      </g>
      <g transform="translate(57, 45)">
        <ellipse cx="0" cy="0" rx="9.8" ry="12.6" fill="#151515"/>
        <circle cx="3.6" cy="-3.8" r="4.8" fill="#FBF9F4"/>
      </g>
    </svg>
  </div>
</body>
</html>
"""

SMALL_HTML = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
* { box-sizing: border-box; margin: 0; padding: 0; }
html, body {
  width: 55px;
  height: 55px;
  overflow: hidden;
  background-color: #FFFFFF;
  display: flex;
  align-items: center;
  justify-content: center;
}
</style>
</head>
<body>
  <svg viewBox="0 0 1024 1024" width="51" height="51" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <clipPath id="sq">
        <path d="M 512 0 C 804 0 908 0 966 58 C 1024 116 1024 220 1024 512 C 1024 804 1024 908 966 966 C 908 1024 804 1024 512 1024 C 220 1024 116 1024 58 966 C 0 908 0 804 0 512 C 0 220 0 116 58 58 C 116 0 220 0 512 0 Z"/>
      </clipPath>
    </defs>
    <g transform="translate(46 46) scale(0.88)">
      <g clip-path="url(#sq)">
        <rect width="1024" height="1024" fill="#FBFBF9"/>
        <g transform="rotate(-6 512 720)">
          <path d="M 138 396 Q 138 288 246 288 L 776 288 Q 884 288 884 396 L 884 1120 L 138 1120 Z" fill="#FFFFFF"/>
          <rect x="154" y="446" width="714" height="80" fill="#C92A2A"/>
          <path d="M 138 396 Q 138 288 246 288 L 776 288 Q 884 288 884 396 L 884 1120 L 138 1120 Z" fill="none" stroke="#111111" stroke-width="60" stroke-linejoin="round"/>
          <g transform="translate(364 721)">
            <ellipse cx="0" cy="0" rx="92" ry="116" fill="#111111"/>
            <circle cx="27" cy="-43" r="42" fill="#FFFFFF"/>
          </g>
          <g transform="translate(668 721)">
            <ellipse cx="0" cy="0" rx="92" ry="116" fill="#111111"/>
            <circle cx="27" cy="-43" r="42" fill="#FFFFFF"/>
          </g>
        </g>
      </g>
      <path d="M 512 0 C 804 0 908 0 966 58 C 1024 116 1024 220 1024 512 C 1024 804 1024 908 966 966 C 908 1024 804 1024 512 1024 C 220 1024 116 1024 58 966 C 0 908 0 804 0 512 C 0 220 0 116 58 58 C 116 0 220 0 512 0 Z" fill="none" stroke="#111111" stroke-width="24"/>
    </g>
  </svg>
</body>
</html>
"""


def find_chrome() -> str:
    env = os.environ.get("CHROME")
    if env and pathlib.Path(env).is_file():
        return env
    for path in (
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        shutil.which("google-chrome") or "",
        shutil.which("chromium") or "",
    ):
        if path and pathlib.Path(path).is_file():
            return path
    raise RuntimeError("Google Chrome / Chromium not found; set CHROME=/path/to/chrome")


def decode_png_rgb(png_bytes: bytes) -> tuple[int, int, bytes]:
    """Decode an 8-bit non-interlaced RGB/RGBA PNG into packed top-down RGB."""
    if png_bytes[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG")
    pos = 8
    width = height = bit_depth = color_type = 0
    idat = bytearray()
    while pos < len(png_bytes):
        length, ctype = struct.unpack(">I4s", png_bytes[pos : pos + 8])
        chunk = png_bytes[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", chunk)
            if bit_depth != 8 or comp != 0 or filt != 0 or interlace != 0:
                raise ValueError(f"unsupported PNG format: bd={bit_depth} interlace={interlace}")
        elif ctype == b"IDAT":
            idat += chunk
        elif ctype == b"IEND":
            break

    bpp = 4 if color_type == 6 else 3 if color_type == 2 else 0
    if bpp == 0:
        raise ValueError(f"unsupported PNG color_type={color_type}")

    raw = zlib.decompress(bytes(idat))
    stride = width * bpp
    prev = bytearray(stride)
    rgb = bytearray(width * height * 3)
    in_off = 0
    out_off = 0

    for _ in range(height):
        filt = raw[in_off]
        in_off += 1
        row = bytearray(raw[in_off : in_off + stride])
        in_off += stride
        if filt == 1:  # Sub
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif filt == 2:  # Up
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif filt == 3:  # Average
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                row[i] = (row[i] + ((a + b) >> 1)) & 0xFF
        elif filt == 4:  # Paeth
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                row[i] = (row[i] + pr) & 0xFF
        elif filt != 0:
            raise ValueError(f"unknown PNG filter {filt}")

        if bpp == 3:
            rgb[out_off : out_off + width * 3] = row
            out_off += width * 3
        else:
            for x in range(0, stride, 4):
                r, g, b, a = row[x], row[x + 1], row[x + 2], row[x + 3]
                if a < 255:
                    r = (r * a + 247 * (255 - a)) // 255
                    g = (g * a + 245 * (255 - a)) // 255
                    b = (b * a + 239 * (255 - a)) // 255
                rgb[out_off] = r
                rgb[out_off + 1] = g
                rgb[out_off + 2] = b
                out_off += 3
        prev = row
    return width, height, bytes(rgb)


def write_bmp24(width: int, height: int, rgb: bytes, dest: pathlib.Path) -> None:
    """Write a standard 24-bit uncompressed BI_RGB Windows BMP."""
    row_pad = (4 - (width * 3) % 4) % 4
    pixel_size = (width * 3 + row_pad) * height
    file_size = 54 + pixel_size
    file_header = struct.pack("<2sIHHI", b"BM", file_size, 0, 0, 54)
    info_header = struct.pack(
        "<IIIHHIIIIII",
        40,
        width,
        height,
        1,
        24,
        0,
        pixel_size,
        2835,
        2835,
        0,
        0,
    )
    rows = bytearray()
    pad = b"\x00" * row_pad
    for y in range(height - 1, -1, -1):
        start = y * width * 3
        for x in range(start, start + width * 3, 3):
            rows.append(rgb[x + 2])  # B
            rows.append(rgb[x + 1])  # G
            rows.append(rgb[x])      # R
        rows += pad
    dest.write_bytes(file_header + info_header + bytes(rows))


def render_bmp(
    chrome: str,
    html_text: str,
    base_w: int,
    base_h: int,
    out_w: int,
    out_h: int,
    dest: pathlib.Path,
    work: pathlib.Path,
) -> None:
    scale = out_w / base_w
    html_path = work / f"{dest.stem}.html"
    png_path = work / f"{dest.stem}.png"
    html_path.write_text(html_text, encoding="utf-8")
    subprocess.run(
        [
            chrome,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            f"--force-device-scale-factor={scale:.6f}",
            f"--window-size={base_w},{base_h}",
            f"--screenshot={png_path}",
            html_path.as_uri(),
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    w, h, rgb = decode_png_rgb(png_path.read_bytes())
    if (w, h) != (out_w, out_h):
        # Clamp or verify exact match when DPI scaling rounds by 1px (e.g. 55*1.5=82.5 -> 83).
        sips_png = work / f"{dest.stem}_exact.png"
        subprocess.run(
            ["sips", "-z", str(out_h), str(out_w), str(png_path), "--out", str(sips_png)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        w, h, rgb = decode_png_rgb(sips_png.read_bytes())
    if (w, h) != (out_w, out_h):
        raise RuntimeError(f"{dest.name}: expected {out_w}x{out_h}, got {w}x{h}")
    write_bmp24(w, h, rgb, dest)
    print(f"wrote {dest.relative_to(HERE.parent.parent)} ({w}x{h}, 24-bit BMP)")


def main() -> int:
    chrome = find_chrome()
    ASSETS.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="aere-win-bmp-") as td:
        work = pathlib.Path(td)
        for name, w, h in WIZARD_SIDE_SIZES:
            render_bmp(chrome, SIDE_HTML, 164, 314, w, h, ASSETS / f"{name}.bmp", work)
        for name, w, h in WIZARD_SMALL_SIZES:
            render_bmp(chrome, SMALL_HTML, 55, 55, w, h, ASSETS / f"{name}.bmp", work)
    return 0


if __name__ == "__main__":
    sys.exit(main())
