#!/bin/sh
# Unit tests for packaging/linux/appimage-integrate.sh (isolated temp HOME).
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

fake_appimage="$tmp/apps/Aere Agents-linux-x64.AppImage"
: >"$fake_appimage"
chmod 755 "$fake_appimage"

assert_eq() {
  if [ "$1" != "$2" ]; then
    printf 'FAIL: expected "%s", got "%s" (%s)\n' "$2" "$1" "$3" >&2
    exit 1
  fi
}

assert_eq "$("$script" status)" "unconfigured" "initial status"

"$script" skip >/dev/null
assert_eq "$("$script" status)" "skipped" "status after skip"

"$script" install --appimage "$fake_appimage" >/dev/null
assert_eq "$("$script" status)" "integrated" "status after install"

desktop="$XDG_DATA_HOME/applications/dev.sanskar.aere-agents.desktop"
[ -f "$desktop" ] || { printf 'FAIL: missing %s\n' "$desktop" >&2; exit 1; }
grep -Fq 'Name=Aere Agents' "$desktop" || { printf 'FAIL: missing Name\n' >&2; exit 1; }
grep -Fq 'Icon=dev.sanskar.aere-agents' "$desktop" || { printf 'FAIL: missing Icon\n' >&2; exit 1; }
grep -Fq "Exec=\"$fake_appimage\" %U" "$desktop" || { printf 'FAIL: Exec line wrong\n' >&2; cat "$desktop" >&2; exit 1; }

for size in 16 24 32 48 64 128 256 512; do
  [ -f "$XDG_DATA_HOME/icons/hicolor/${size}x${size}/apps/dev.sanskar.aere-agents.png" ] || {
    printf 'FAIL: missing %spx png\n' "$size" >&2
    exit 1
  }
done
[ -f "$XDG_DATA_HOME/icons/hicolor/scalable/apps/dev.sanskar.aere-agents.svg" ] || {
  printf 'FAIL: missing scalable svg\n' >&2
  exit 1
}

"$script" uninstall >/dev/null
assert_eq "$("$script" status)" "unconfigured" "status after uninstall"
[ ! -f "$desktop" ] || { printf 'FAIL: desktop file still present\n' >&2; exit 1; }
[ ! -f "$XDG_DATA_HOME/icons/hicolor/scalable/apps/dev.sanskar.aere-agents.svg" ] || {
  printf 'FAIL: scalable svg still present\n' >&2
  exit 1
}

printf 'appimage-integrate tests: OK\n'
