#!/bin/sh
# Build a custom-layout ULMO (LZMA) macOS disk image for Aere Agents using dmgbuild
# (offline hash-verified wheels in packaging/macos/dmg/wheels/).
# Preserves the signed .app bundle untouched and verifies its code signature
# inside the mounted DMG unless --no-verify is passed.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/packaging/app.conf"

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<EOF
usage: packaging/macos/make-dmg.sh [options] <path/to/App.app> <output.dmg>
  --volname <name>   DMG volume name (default: APP_NAME from packaging/app.conf)
  --no-verify        skip mounting and strict codesign verification of the DMG
  -h, --help         show this help
EOF
}

volname="$APP_NAME"
verify=1

while [ $# -gt 0 ]; do
  case "$1" in
    --volname)
      shift
      [ $# -gt 0 ] || die "--volname needs a value"
      volname=$1
      ;;
    --no-verify)
      verify=0
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    --)
      shift
      break
      ;;
    -*)
      die "unknown option: $1 (try --help)"
      ;;
    *)
      break
      ;;
  esac
  shift
done

[ $# -eq 2 ] || { usage >&2; exit 64; }
app_src=$1
out_dmg=$2

[ -d "$app_src" ] || die "app bundle not found: $app_src"
dmg_art="$root/packaging/macos/dmg"
[ -f "$dmg_art/dmg-settings.py" ] || die "missing $dmg_art/dmg-settings.py"
[ -f "$dmg_art/background.png" ] || die "missing $dmg_art/background.png"
[ -f "$dmg_art/background@2x.png" ] || die "missing $dmg_art/background@2x.png"
[ -d "$dmg_art/wheels" ] || die "missing $dmg_art/wheels"

python_bin="${PYTHON3:-/usr/bin/python3}"
if [ ! -x "$python_bin" ]; then
  python_bin=$(command -v python3 || true)
fi
[ -n "$python_bin" ] || die "python3 is required to run dmgbuild"

stage=$(mktemp -d "${TMPDIR:-/tmp}"/aere-dmg-stage.XXXXXX)
mount_point=""
cleanup() {
  if [ -n "$mount_point" ] && [ -d "$mount_point" ]; then
    hdiutil detach -quiet "$mount_point" 2>/dev/null || hdiutil detach -quiet -force "$mount_point" 2>/dev/null || true
  fi
  rm -rf "$stage"
}
trap cleanup EXIT INT TERM

app_name=$(basename "$app_src")
ditto "$app_src" "$stage/$app_name"
[ -f "$root/LICENSE" ] && cp "$root/LICENSE" "$stage/LICENSE.txt"
[ -f "$root/LICENSE-APACHE" ] && cp "$root/LICENSE-APACHE" "$stage/LICENSE-APACHE.txt"
[ -f "$root/THIRD_PARTY_NOTICES.md" ] && cp "$root/THIRD_PARTY_NOTICES.md" "$stage/Third-Party Notices.txt"

out_dir=$(dirname "$out_dmg")
mkdir -p "$out_dir"
rm -f "$out_dmg"

dmg_venv="$stage/dmgbuild-venv"
"$python_bin" -m venv "$dmg_venv"
"$dmg_venv/bin/python" -m pip install --quiet --disable-pip-version-check \
  --no-index --find-links "$dmg_art/wheels" \
  --require-hashes -r "$dmg_art/requirements.txt"

"$dmg_venv/bin/python" -m dmgbuild \
  -s "$dmg_art/dmg-settings.py" \
  -D "stage=$stage" \
  -D "art=$dmg_art" \
  -D "app=$app_name" \
  "$volname" "$out_dmg" >/dev/null

[ -f "$out_dmg" ] || die "dmgbuild produced no disk image at $out_dmg"

if [ "$verify" = 1 ]; then
  mount_point="$stage/mounted"
  mkdir -p "$mount_point"
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount_point" "$out_dmg"
  [ -L "$mount_point/Applications" ] || die "Applications symlink missing inside $out_dmg"
  [ -f "$mount_point/.background.tiff" ] || [ -d "$mount_point/.background" ] || die "DMG background image missing inside $out_dmg"
  [ -f "$mount_point/.DS_Store" ] || die ".DS_Store missing inside $out_dmg"
  [ -f "$mount_point/.VolumeIcon.icns" ] || die ".VolumeIcon.icns missing inside $out_dmg"
  codesign --verify --deep --strict "$mount_point/$app_name" || die "app signature broken inside $out_dmg"
  hdiutil detach -quiet "$mount_point" || hdiutil detach -quiet -force "$mount_point"
  mount_point=""
fi

printf 'dmg: %s\n' "$out_dmg"
