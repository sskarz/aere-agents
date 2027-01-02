#!/usr/bin/env python3
"""Render packaging/macos/dmg/background.html to @1x and @2x PNGs.

Outputs background.png (660x400) and background@2x.png (1320x800) next to
this script. Committed to the repo so release DMG builds stay offline.
"""

from __future__ import annotations

import os
import pathlib
import shutil
import struct
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
WIDTH = 660
HEIGHT = 400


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


def render(chrome: str, scale: int, out_path: pathlib.Path) -> None:
    html = HERE / "background.html"
    subprocess.run(
        [
            chrome,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--hide-scrollbars",
            f"--force-device-scale-factor={scale}",
            f"--window-size={WIDTH},{HEIGHT}",
            "--virtual-time-budget=3000",
            f"--screenshot={out_path}",
            html.as_uri(),
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    header = out_path.read_bytes()[:24]
    w, h = struct.unpack(">II", header[16:24])
    expected = (WIDTH * scale, HEIGHT * scale)
    if (w, h) != expected:
        raise RuntimeError(f"{out_path.name}: expected {expected}, got {(w, h)}")
    print(f"wrote {out_path.relative_to(HERE.parent.parent.parent)} ({w}x{h})")


def main() -> int:
    chrome = find_chrome()
    render(chrome, 1, HERE / "background.png")
    render(chrome, 2, HERE / "background@2x.png")
    return 0


if __name__ == "__main__":
    sys.exit(main())
