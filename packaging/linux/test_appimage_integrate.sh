#!/bin/sh
# Unit tests for packaging/linux/appimage-integrate.sh (isolated temp HOME).
# Covers lifecycle, unmanaged-file & symlink protection, icon provenance,
# control-character rejection, and freedesktop Desktop Entry parser round trips.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
script="$root/packaging/linux/appimage-integrate.sh"

tmp=$(mktemp -d "${TMPDIR:-/tmp}"/aere-appimage-test.XXXXXX)
tmp=$(cd "$tmp" && pwd)
trap 'rm -rf "$tmp"' EXIT

export HOME="$tmp/home"
export XDG_DATA_HOME="$tmp/data"
export XDG_STATE_HOME="$tmp/state"
mkdir -p "$HOME" "$tmp/apps"

assert_eq() {
  if [ "$1" != "$2" ]; then
    printf 'FAIL: expected "%s", got "%s" (%s)\n' "$2" "$1" "$3" >&2
    exit 1
  fi
}

assert_fails() {
  desc=$1
  shift
  if "$@" >/dev/null 2>&1; then
    printf 'FAIL: expected failure (%s)\n' "$desc" >&2
    exit 1
  fi
}

desktop="$XDG_DATA_HOME/applications/dev.sanskar.aere-agents.desktop"
svg_dst="$XDG_DATA_HOME/icons/hicolor/scalable/apps/dev.sanskar.aere-agents.svg"
png512_dst="$XDG_DATA_HOME/icons/hicolor/512x512/apps/dev.sanskar.aere-agents.png"

# 1. Initial status, skip, install, re-install, uninstall with special characters.
tricky_dir="$tmp/apps/a b\\c\"d\$e\`f%U%20;g"
mkdir -p "$tricky_dir"
fake_appimage="$tricky_dir/Aere Agents.AppImage"
: >"$fake_appimage"
chmod 755 "$fake_appimage"

assert_eq "$("$script" status)" "unconfigured" "initial status"

"$script" skip >/dev/null
assert_eq "$("$script" status)" "skipped" "status after skip"

# Pre-seed an unmanaged 512px icon to verify install preserves it and uninstall does not delete it.
mkdir -p "$(dirname "$png512_dst")"
printf 'UNMANAGED-ICON' >"$png512_dst"

"$script" install --appimage "$fake_appimage" >/dev/null
assert_eq "$("$script" status)" "integrated" "status after install"
[ -f "$desktop" ] || { printf 'FAIL: missing %s\n' "$desktop" >&2; exit 1; }
grep -Fxq 'X-Aere-Managed-By=appimage-integrate' "$desktop" || {
  printf 'FAIL: missing ownership marker\n' >&2
  exit 1
}

# Verify round-trip parsing of Exec and TryExec using a freedesktop Desktop Entry parser.
python3 - "$desktop" "$fake_appimage" <<'PY'
import sys

desktop_path, expected_path = sys.argv[1], sys.argv[2]
entries = {}
for line in open(desktop_path, encoding="utf-8"):
    line = line.rstrip("\r\n")
    if not line or line.startswith("#") or line.startswith("["):
        continue
    k, _, v = line.partition("=")
    entries[k.strip()] = v

def decode_desktop_string(val: str) -> str:
    out = []
    i = 0
    while i < len(val):
        ch = val[i]
        if ch == "\\" and i + 1 < len(val):
            nxt = val[i + 1]
            mapping = {"s": " ", "n": "\n", "t": "\t", "r": "\r", "\\": "\\"}
            if nxt in mapping:
                out.append(mapping[nxt])
                i += 2
                continue
        out.append(ch)
        i += 1
    return "".join(out)

def parse_exec_argv(raw_exec: str) -> list[str]:
    s = decode_desktop_string(raw_exec)
    args = []
    cur = []
    in_arg = False
    i = 0
    while i < len(s):
        ch = s[i]
        if ch.isspace():
            if in_arg:
                args.append("".join(cur))
                cur = []
                in_arg = False
            i += 1
        elif ch == '"':
            in_arg = True
            i += 1
            while i < len(s) and s[i] != '"':
                if s[i] == "\\" and i + 1 < len(s) and s[i + 1] in ('"', "`", "$", "\\"):
                    cur.append(s[i + 1])
                    i += 2
                else:
                    cur.append(s[i])
                    i += 1
            if i >= len(s) or s[i] != '"':
                raise AssertionError(f"unterminated quote in Exec: {s!r}")
            i += 1
        else:
            in_arg = True
            cur.append(ch)
            i += 1
    if in_arg:
        args.append("".join(cur))
    # Field code expansion on arg0 (%% -> %)
    expanded = []
    for arg in args:
        out = []
        j = 0
        while j < len(arg):
            if arg[j] == "%" and j + 1 < len(arg):
                if arg[j + 1] == "%":
                    out.append("%")
                    j += 2
                    continue
                if arg[j + 1] in "fFuUdDnNickvm":
                    out.append(arg[j : j + 2])
                    j += 2
                    continue
            out.append(arg[j])
            j += 1
        expanded.append("".join(out))
    return expanded

assert entries["Name"] == "Aere Agents", entries["Name"]
assert entries["Icon"] == "dev.sanskar.aere-agents", entries["Icon"]
decoded_try = decode_desktop_string(entries["TryExec"])
assert decoded_try == expected_path, f"TryExec mismatch: {decoded_try!r} != {expected_path!r}"
argv = parse_exec_argv(entries["Exec"])
assert argv == [expected_path, "%U"], f"Exec argv mismatch: {argv!r} != {[expected_path, '%U']!r}"
PY

for size in 16 24 32 48 64 128 256; do
  [ -f "$XDG_DATA_HOME/icons/hicolor/${size}x${size}/apps/dev.sanskar.aere-agents.png" ] || {
    printf 'FAIL: missing %spx png\n' "$size" >&2
    exit 1
  }
done
[ -f "$svg_dst" ] || { printf 'FAIL: missing scalable svg\n' >&2; exit 1; }
assert_eq "$(cat "$png512_dst")" "UNMANAGED-ICON" "unmanaged 512px icon preserved on install"

# Re-install over our own managed entry with an empty --icon-dir preserves
# ownership of previously installed PNGs so uninstall leaves zero orphans.
empty_icons="$tmp/empty-icons"
mkdir -p "$empty_icons"
"$script" install --appimage "$fake_appimage" --icon-dir "$empty_icons" >/dev/null
assert_eq "$("$script" status)" "integrated" "status after re-install with empty icon-dir"

# Uninstall removes managed launcher & all managed icons (including PNGs from
# the first install), leaving the unmanaged 512px icon untouched.
"$script" uninstall >/dev/null
assert_eq "$("$script" status)" "unconfigured" "status after uninstall"
[ ! -f "$desktop" ] || { printf 'FAIL: managed desktop file still present\n' >&2; exit 1; }
[ ! -f "$svg_dst" ] || { printf 'FAIL: managed scalable svg still present\n' >&2; exit 1; }
for size in 16 24 32 48 64 128 256; do
  [ ! -f "$XDG_DATA_HOME/icons/hicolor/${size}x${size}/apps/dev.sanskar.aere-agents.png" ] || {
    printf 'FAIL: orphaned %spx png left after uninstall\n' "$size" >&2
    exit 1
  }
done
assert_eq "$(cat "$png512_dst")" "UNMANAGED-ICON" "unmanaged 512px icon preserved on uninstall"
rm -f "$png512_dst"

# 2. Unmanaged pre-existing desktop file: refused on install and uninstall.
mkdir -p "$(dirname "$desktop")"
printf '[Desktop Entry]\nName=Custom User Entry\n' >"$desktop"
assert_eq "$("$script" status)" "unmanaged" "status with unmanaged desktop file"
assert_fails "refuse overwrite unmanaged desktop" "$script" install --appimage "$fake_appimage"
assert_fails "refuse uninstall unmanaged desktop" "$script" uninstall
grep -Fq 'Name=Custom User Entry' "$desktop" || {
  printf 'FAIL: unmanaged desktop file was modified\n' >&2
  exit 1
}
rm -f "$desktop"

# 3. Symlink at desktop destination (both dangling and pointing to a target): refused!
victim="$tmp/victim.txt"
printf 'KEEP-ME' >"$victim"
ln -s "$victim" "$desktop"
assert_eq "$("$script" status)" "unmanaged" "status with symlink desktop"
assert_fails "refuse follow symlink on install" "$script" install --appimage "$fake_appimage"
assert_fails "refuse remove symlink on uninstall" "$script" uninstall
assert_eq "$(cat "$victim")" "KEEP-ME" "symlink target untouched"
rm -f "$desktop"

# 4. Symlink at icon destination: never followed or clobbered.
mkdir -p "$(dirname "$svg_dst")"
ln -s "$victim" "$svg_dst"
"$script" install --appimage "$fake_appimage" >/dev/null
assert_eq "$(cat "$victim")" "KEEP-ME" "icon symlink target untouched on install"
"$script" uninstall >/dev/null
[ -L "$svg_dst" ] || { printf 'FAIL: icon symlink was deleted on uninstall\n' >&2; exit 1; }
assert_eq "$(cat "$victim")" "KEEP-ME" "icon symlink target untouched on uninstall"
rm -f "$svg_dst"

# 5. Paths with unsupported control characters (e.g. newline) are rejected.
newline_path="$tmp/apps/bad
name.AppImage"
assert_fails "reject newline in appimage path" "$script" install --appimage "$newline_path"

printf 'appimage-integrate tests: OK\n'
