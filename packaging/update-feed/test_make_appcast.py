#!/usr/bin/env python3
"""Offline tests for make_appcast.py (no network, no Sparkle install needed)."""

from __future__ import annotations

import ast
import base64
import importlib.util
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "make_appcast.py"
NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
AERE_NS = "https://github.com/sskarz/aere-agents/update-feed"

SPEC = importlib.util.spec_from_file_location("make_appcast", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
make_appcast = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(make_appcast)

RFC_SEED = bytes.fromhex(
    "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
)
RFC_PUBLIC = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
RFC_SIGNATURE = (
    "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
    "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
)


class Ed25519Tests(unittest.TestCase):
    def test_rfc_8032_vector_one(self) -> None:
        self.assertEqual(make_appcast.ed25519_public_key(RFC_SEED).hex(), RFC_PUBLIC)
        self.assertEqual(make_appcast.ed25519_sign(RFC_SEED, b"").hex(), RFC_SIGNATURE)


class AppcastTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.dir = Path(self.temp.name)
        self.conf = self.dir / "app.conf"
        self.conf.write_text(
            'APP_NAME="A & B <Agents>"\nAPP_BUNDLE_ID="dev.example.aere"\n',
            encoding="utf-8",
        )
        self.dmg = self.dir / "Aere-Agents-0.0.1-macos-arm64.dmg"
        self.dmg.write_bytes(b"not a real dmg, only test bytes")
        self.key = self.dir / "key.b64"
        self.key.write_text(base64.b64encode(RFC_SEED).decode("ascii"), encoding="ascii")
        self.output = self.dir / "appcast.xml"

    def tearDown(self) -> None:
        self.temp.cleanup()

    def run_cli(self, *extra: str) -> subprocess.CompletedProcess[str]:
        command = [
            sys.executable,
            str(SCRIPT),
            "--app-config",
            str(self.conf),
            "--version",
            "0.0.1",
            "--build",
            "100",
            "--minimum-system-version",
            "13.0",
            "--dmg",
            str(self.dmg),
            "--url-base",
            "https://example.test/downloads/",
            "--output",
            str(self.output),
            "--pub-date",
            "2027-01-01T00:00:00Z",
            *extra,
        ]
        return subprocess.run(command, capture_output=True, text=True, check=False)

    def test_signed_appcast_schema_and_signature(self) -> None:
        result = self.run_cli("--private-key", str(self.key), "--public-key", RFC_PUBLIC)
        self.assertEqual(result.returncode, 0, result.stderr)
        raw = self.output.read_text(encoding="utf-8")
        self.assertIn('xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle"', raw)
        self.assertIn(f'xmlns:aere="{AERE_NS}"', raw)
        root = ET.fromstring(raw)
        self.assertEqual(root.tag, "rss")
        self.assertEqual(root.attrib["version"], "2.0")
        channel = root.find("channel")
        self.assertIsNotNone(channel)
        assert channel is not None
        self.assertEqual(channel.findtext("title"), "A & B <Agents>")
        item = channel.find("item")
        self.assertIsNotNone(item)
        assert item is not None
        self.assertEqual(item.findtext("title"), "Version 0.0.1")
        self.assertEqual(item.findtext("pubDate"), "Fri, 01 Jan 2027 00:00:00 GMT")
        self.assertEqual(item.findtext(f"{{{NS}}}version"), "100")
        self.assertEqual(item.findtext(f"{{{NS}}}shortVersionString"), "0.0.1")
        self.assertEqual(item.findtext(f"{{{NS}}}minimumSystemVersion"), "13.0")
        enclosure = item.find("enclosure")
        self.assertIsNotNone(enclosure)
        assert enclosure is not None
        data = self.dmg.read_bytes()
        self.assertEqual(
            enclosure.attrib["url"],
            "https://example.test/downloads/Aere-Agents-0.0.1-macos-arm64.dmg",
        )
        self.assertEqual(enclosure.attrib["length"], str(len(data)))
        self.assertEqual(enclosure.attrib["type"], "application/octet-stream")
        expected = base64.b64encode(make_appcast.ed25519_sign(RFC_SEED, data)).decode("ascii")
        self.assertEqual(enclosure.attrib[f"{{{NS}}}edSignature"], expected)
        self.assertEqual(
            channel.findtext(f"{{{AERE_NS}}}generated"),
            "Fri, 01 Jan 2027 00:00:00 GMT",
        )
        payload = make_appcast.feed_payload(
            app_name="A & B <Agents>",
            generated="Fri, 01 Jan 2027 00:00:00 GMT",
            items=[
                (
                    "0.0.1",
                    "100",
                    "https://example.test/downloads/Aere-Agents-0.0.1-macos-arm64.dmg",
                    len(data),
                )
            ],
        )
        feed_expected = base64.b64encode(make_appcast.ed25519_sign(RFC_SEED, payload)).decode("ascii")
        self.assertEqual(channel.findtext(f"{{{AERE_NS}}}signature"), feed_expected)
        self.assertIsNone(item.find(f"{{{AERE_NS}}}signature"))

    def test_unsigned_feed_has_no_signature(self) -> None:
        result = self.run_cli("--unsigned")
        self.assertEqual(result.returncode, 0, result.stderr)
        root = ET.fromstring(self.output.read_bytes())
        enclosure = root.find("channel/item/enclosure")
        self.assertIsNotNone(enclosure)
        assert enclosure is not None
        self.assertNotIn(f"{{{NS}}}edSignature", enclosure.attrib)
        self.assertIsNone(root.find(f"channel/{{{AERE_NS}}}signature"))

    def test_missing_key_is_refused(self) -> None:
        result = self.run_cli()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--private-key", result.stderr)
        self.assertFalse(self.output.exists())

    def test_plain_http_feed_url_is_refused(self) -> None:
        result = self.run_cli("--unsigned", "--url-base", "http://example.test")
        self.assertEqual(result.returncode, 1)
        self.assertIn("https://", result.stderr)
        self.assertFalse(self.output.exists())

    def test_public_key_mismatch_is_refused(self) -> None:
        result = self.run_cli("--private-key", str(self.key), "--public-key", "00" * 32)
        self.assertEqual(result.returncode, 1)
        self.assertIn("does not match", result.stderr)
        self.assertFalse(self.output.exists())

    def test_hex_key_and_public_key_printing(self) -> None:
        hex_key = self.dir / "key.hex"
        hex_key.write_text(RFC_SEED.hex() + "\n", encoding="ascii")
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--private-key", str(hex_key), "--print-public-key"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), base64.b64encode(bytes.fromhex(RFC_PUBLIC)).decode())

    def test_generator_imports_no_network_modules(self) -> None:
        tree = ast.parse(SCRIPT.read_text(encoding="utf-8"))
        imported: set[str] = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imported.update(alias.name for alias in node.names)
            elif isinstance(node, ast.ImportFrom) and node.module:
                imported.add(node.module)
        for module in imported:
            self.assertFalse(
                module == "socket"
                or module == "http"
                or module.startswith("http.")
                or module.startswith("urllib.request")
                or module == "requests",
                f"network module imported: {module}",
            )


if __name__ == "__main__":
    unittest.main()
