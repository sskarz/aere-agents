#!/usr/bin/env python3
"""Write a Sparkle 2-compatible appcast for one release, offline.

The generated XML is for a static feed the person (or their release script)
publishes. Aere Agents itself does not fetch it at launch (docs/network.md).
Ed25519 signing uses only Python's standard library; no network call is made.
"""

from __future__ import annotations

import argparse
import base64
import datetime as dt
import email.utils
import hashlib
import os
import sys
import urllib.parse
import xml.etree.ElementTree as ET
from pathlib import Path

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
AERE_NS = "https://github.com/sskarz/aere-agents/update-feed"

# edwards25519 (RFC 8032), kept small and dependency-free.
_P = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_I = pow(2, (_P - 1) // 4, _P)


def _recover_x(y: int) -> int:
    xx = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P) % _P
    x = pow(xx, (_P + 3) // 8, _P)
    if (x * x - xx) % _P != 0:
        x = x * _I % _P
    return x if x % 2 == 0 else _P - x


_BY = 4 * pow(5, _P - 2, _P) % _P
_B = (_recover_x(_BY), _BY)
_IDENTITY = (0, 1)


def _add(p1: tuple[int, int], p2: tuple[int, int]) -> tuple[int, int]:
    x1, y1 = p1
    x2, y2 = p2
    t = _D * x1 * x2 * y1 * y2 % _P
    x3 = (x1 * y2 + x2 * y1) * pow(1 + t, _P - 2, _P) % _P
    y3 = (y1 * y2 + x1 * x2) * pow(1 - t, _P - 2, _P) % _P
    return x3, y3


def _multiply(k: int, point: tuple[int, int] = _B) -> tuple[int, int]:
    result = _IDENTITY
    addend = point
    while k:
        if k & 1:
            result = _add(result, addend)
        addend = _add(addend, addend)
        k >>= 1
    return result


def _encode(point: tuple[int, int]) -> bytes:
    x, y = point
    return (y | ((x & 1) << 255)).to_bytes(32, "little")


def ed25519_public_key(seed: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 private key seed must be 32 bytes")
    digest = hashlib.sha512(seed).digest()
    scalar = int.from_bytes(digest[:32], "little")
    scalar &= (1 << 254) - 8
    scalar |= 1 << 254
    return _encode(_multiply(scalar))


def ed25519_sign(seed: bytes, message: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 private key seed must be 32 bytes")
    digest = hashlib.sha512(seed).digest()
    scalar = int.from_bytes(digest[:32], "little")
    scalar &= (1 << 254) - 8
    scalar |= 1 << 254
    public = _encode(_multiply(scalar))
    r = int.from_bytes(hashlib.sha512(digest[32:] + message).digest(), "little") % _L
    big_r = _encode(_multiply(r))
    k = int.from_bytes(hashlib.sha512(big_r + public + message).digest(), "little") % _L
    s = (r + k * scalar) % _L
    return big_r + s.to_bytes(32, "little")


def decode_key(text: str, what: str) -> bytes:
    compact = "".join(text.split())
    if len(compact) == 64:
        try:
            return bytes.fromhex(compact)
        except ValueError:
            pass
    try:
        raw = base64.b64decode(compact, validate=True)
    except Exception as exc:  # noqa: BLE001 - report a clean error, never the key
        raise ValueError(f"{what} is not base64 or hex") from exc
    if len(raw) != 32:
        raise ValueError(f"{what} must decode to 32 bytes")
    return raw


def read_private_seed(path: Path) -> bytes:
    try:
        text = path.read_text(encoding="ascii")
    except OSError as exc:
        raise ValueError(f"cannot read private key file {path}") from exc
    return decode_key(text, f"private key file {path}")


def parse_app_config(path: Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for number, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if "=" not in line:
            raise ValueError(f"{path}:{number}: expected KEY=\"value\"")
        key, value = line.split("=", 1)
        key = key.strip()
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
            value = value[1:-1]
        if not key or not value:
            raise ValueError(f"{path}:{number}: empty key or value")
        values[key] = value
    return values


def workspace_version(cargo_toml: Path) -> str:
    in_section = False
    for raw in cargo_toml.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if line.startswith("["):
            in_section = line == "[workspace.package]"
            continue
        if in_section and line.startswith("version"):
            key, _, value = line.partition("=")
            if key.strip() == "version":
                value = value.strip()
                if len(value) >= 2 and value[0] == value[-1] == '"':
                    return value[1:-1]
    raise ValueError(f"{cargo_toml}: no version in [workspace.package]")


def require_https_url(url: str, what: str) -> None:
    parsed = urllib.parse.urlparse(url)
    local = parsed.hostname in ("localhost", "127.0.0.1", "::1")
    if parsed.netloc and (parsed.scheme == "https" or (local and parsed.scheme == "http")):
        return
    raise ValueError(f"{what} must be an https:// address")


def format_pub_date(value: str | None) -> str:
    if value:
        text = value.strip()
        if text.endswith("Z"):
            text = text[:-1] + "+00:00"
        try:
            moment = dt.datetime.fromisoformat(text)
        except ValueError as exc:
            raise ValueError("--pub-date must be ISO 8601, e.g. 2027-01-01T00:00:00Z") from exc
        if moment.tzinfo is None:
            moment = moment.replace(tzinfo=dt.timezone.utc)
        return email.utils.format_datetime(moment.astimezone(dt.timezone.utc), usegmt=True)
    epoch = os.environ.get("SOURCE_DATE_EPOCH")
    if epoch:
        try:
            moment = dt.datetime.fromtimestamp(int(epoch), tz=dt.timezone.utc)
        except (ValueError, OverflowError) as exc:
            raise ValueError("SOURCE_DATE_EPOCH is not an integer epoch") from exc
        return email.utils.format_datetime(moment, usegmt=True)
    return email.utils.format_datetime(dt.datetime.now(tz=dt.timezone.utc), usegmt=True)


def feed_payload(
    *,
    app_name: str,
    generated: str,
    items: list[tuple[str, str, str, int]],
) -> bytes:
    """Canonical bytes for the whole feed, checked against the embedded key.

    Each item is (version, build, enclosure_url, enclosure_length). The count
    and every item in document order are signed, so truncating or appending
    items invalidates the signature.
    """
    lines = ["aere-agents feed v2", app_name, generated, str(len(items))]
    for version, build, enclosure_url, enclosure_length in items:
        lines.extend(
            [version, build, enclosure_url, str(enclosure_length)]
        )
    return ("\n".join(lines) + "\n").encode("utf-8")


def build_appcast(
    *,
    app_name: str,
    link_url: str,
    version: str,
    build: str,
    minimum_system_version: str,
    pub_date: str,
    enclosure_url: str,
    enclosure_length: int,
    signature_base64: str | None,
    feed_signature_base64: str | None,
    channel: str | None,
    release_notes_url: str | None,
) -> bytes:
    for field, value in [
        ("app name", app_name),
        ("version", version),
        ("build", build),
        ("minimum system version", minimum_system_version),
        ("pub date", pub_date),
    ]:
        if not value or any(ord(c) < 32 for c in value):
            raise ValueError(f"{field} must be a non-empty single line")
    require_https_url(link_url, "link URL")
    require_https_url(enclosure_url, "enclosure URL")
    if release_notes_url:
        require_https_url(release_notes_url, "release notes URL")
    if enclosure_length <= 0:
        raise ValueError("enclosure must not be empty")

    ET.register_namespace("sparkle", SPARKLE_NS)
    ET.register_namespace("aere", AERE_NS)
    rss = ET.Element("rss", {"version": "2.0"})
    channel_el = ET.SubElement(rss, "channel")
    ET.SubElement(channel_el, "title").text = app_name
    ET.SubElement(channel_el, "link").text = link_url
    ET.SubElement(channel_el, "description").text = f"Most recent changes to {app_name}."
    ET.SubElement(channel_el, "language").text = "en"
    ET.SubElement(channel_el, f"{{{AERE_NS}}}generated").text = pub_date
    if feed_signature_base64:
        ET.SubElement(channel_el, f"{{{AERE_NS}}}signature").text = (
            feed_signature_base64
        )

    item = ET.SubElement(channel_el, "item")
    ET.SubElement(item, "title").text = f"Version {version}"
    ET.SubElement(item, "pubDate").text = pub_date
    ET.SubElement(item, f"{{{SPARKLE_NS}}}version").text = build
    ET.SubElement(item, f"{{{SPARKLE_NS}}}shortVersionString").text = version
    ET.SubElement(item, f"{{{SPARKLE_NS}}}minimumSystemVersion").text = minimum_system_version
    if channel:
        ET.SubElement(item, f"{{{SPARKLE_NS}}}channel").text = channel
    if release_notes_url:
        ET.SubElement(item, f"{{{SPARKLE_NS}}}releaseNotesLink").text = release_notes_url
    attrs = {
        "url": enclosure_url,
        "length": str(enclosure_length),
        "type": "application/octet-stream",
    }
    if signature_base64:
        attrs[f"{{{SPARKLE_NS}}}edSignature"] = signature_base64
    ET.SubElement(item, "enclosure", attrs)

    ET.indent(rss, space="  ")
    return ET.tostring(rss, encoding="utf-8", xml_declaration=True) + b"\n"


def main(argv: list[str] | None = None) -> int:
    repo_root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--app-config",
        type=Path,
        default=repo_root / "packaging/app.conf",
        help="packaging/app.conf (default: repository's)",
    )
    parser.add_argument(
        "--cargo-toml",
        type=Path,
        default=repo_root / "Cargo.toml",
        help="Cargo.toml to read the version from when --version is omitted",
    )
    parser.add_argument("--version", help="user-facing version (default: workspace version)")
    parser.add_argument("--build", help="CFBundleVersion / sparkle:version (default: version)")
    parser.add_argument("--minimum-system-version", default="13.0")
    parser.add_argument("--dmg", type=Path, help="release disk image to sign and link")
    parser.add_argument("--url-base", help="directory URL where the disk image is published")
    parser.add_argument("--output", type=Path, help="appcast XML path to write")
    parser.add_argument("--private-key", type=Path, help="32-byte Ed25519 seed, base64 or hex")
    parser.add_argument("--public-key", help="expected SUPublicEDKey (base64 or hex)")
    parser.add_argument("--print-public-key", action="store_true")
    parser.add_argument("--unsigned", action="store_true", help="write an unsigned test feed")
    parser.add_argument("--pub-date", help="ISO 8601 date, else SOURCE_DATE_EPOCH or now")
    parser.add_argument("--link-url", help="channel link (default: --url-base)")
    parser.add_argument("--release-notes-url")
    parser.add_argument("--channel", help="optional Sparkle channel name")
    args = parser.parse_args(argv)

    try:
        if args.print_public_key:
            if not args.private_key:
                parser.error("--print-public-key needs --private-key")
            seed = read_private_seed(args.private_key)
            print(base64.b64encode(ed25519_public_key(seed)).decode("ascii"))
            return 0
        if not args.dmg or not args.url_base or not args.output:
            parser.error("--dmg, --url-base and --output are required")
        if args.unsigned and args.private_key:
            parser.error("choose --private-key or --unsigned, not both")
        if not args.unsigned and not args.private_key:
            parser.error("pass --private-key (signed feed) or --unsigned (test only)")
        config = parse_app_config(args.app_config)
        app_name = config.get("APP_NAME", "")
        if not app_name:
            raise ValueError(f"{args.app_config}: missing APP_NAME")
        version = args.version or workspace_version(args.cargo_toml)
        build = args.build or version

        dmg = args.dmg
        if not dmg.is_file():
            raise ValueError(f"disk image not found: {dmg}")
        data = dmg.read_bytes()
        if not data:
            raise ValueError(f"disk image is empty: {dmg}")

        signature = None
        feed_signature = None
        seed = None
        if args.private_key:
            seed = read_private_seed(args.private_key)
            public = ed25519_public_key(seed)
            if args.public_key:
                expected = decode_key(args.public_key, "--public-key")
                if expected != public:
                    raise ValueError("private key does not match --public-key")
            signature = base64.b64encode(ed25519_sign(seed, data)).decode("ascii")

        url_base = args.url_base.rstrip("/")
        require_https_url(url_base, "--url-base")
        enclosure_url = f"{url_base}/{urllib.parse.quote(dmg.name)}"
        generated = format_pub_date(args.pub_date)
        if seed is not None:
            payload = feed_payload(
                app_name=app_name,
                generated=generated,
                items=[(version, build, enclosure_url, len(data))],
            )
            feed_signature = base64.b64encode(ed25519_sign(seed, payload)).decode("ascii")
        link_url = args.link_url or url_base
        xml = build_appcast(
            app_name=app_name,
            link_url=link_url,
            version=version,
            build=build,
            minimum_system_version=args.minimum_system_version,
            pub_date=generated,
            enclosure_url=enclosure_url,
            enclosure_length=len(data),
            signature_base64=signature,
            feed_signature_base64=feed_signature,
            channel=args.channel,
            release_notes_url=args.release_notes_url,
        )
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_bytes(xml)
        print(args.output)
        return 0
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
