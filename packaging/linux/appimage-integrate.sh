#!/bin/sh
# Desktop integration helper for the Aere Agents Linux AppImage (A · First-Run).
# Installs or removes ~/.local/share/applications/<bundle-id>.desktop and
# hicolor PNG + scalable SVG icons without sudo, refusing to clobber unmanaged
# launchers, existing unmanaged icons, or symlinks.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
if [ -f "$here/app.conf" ]; then
  root=$here
  . "$here/app.conf"
else
  root=$(cd "$here/../.." && pwd)
  . "$root/packaging/app.conf"
fi

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<EOF
usage: appimage-integrate.sh <status|install|skip|uninstall> [options]
  --appimage <path>   AppImage path to invoke (default: \$APPIMAGE)
  --icon-dir <dir>    Directory with hicolor or *-<size>.png icons
  --svg <path>        Scalable SVG icon path
  -h, --help          Show this help
EOF
}

[ $# -gt 0 ] || { usage >&2; exit 64; }
cmd=$1
shift

appimage_path="${APPIMAGE:-}"
icon_dir=""
svg_path=""

while [ $# -gt 0 ]; do
  case "$1" in
    --appimage)
      shift
      [ $# -gt 0 ] || die "--appimage needs a path"
      appimage_path=$1
      ;;
    --icon-dir)
      shift
      [ $# -gt 0 ] || die "--icon-dir needs a directory"
      icon_dir=$1
      ;;
    --svg)
      shift
      [ $# -gt 0 ] || die "--svg needs a path"
      svg_path=$1
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1 (try --help)"
      ;;
  esac
  shift
done

data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
state_home="${XDG_STATE_HOME:-$HOME/.local/state}"
pkg=$(printf '%s' "$APP_NAME" | tr '[:upper:]' '[:lower:]' | tr ' ' '-')
desktop_file="$data_home/applications/$APP_BUNDLE_ID.desktop"
hicolor_dir="$data_home/icons/hicolor"
state_dir="$state_home/$pkg"
skip_marker="$state_dir/appimage-first-run-skipped"
icons_manifest="$state_dir/appimage-managed-icons"
managed_key="X-Aere-Managed-By=appimage-integrate"

tmp_desktop=""
tmp_manifest=""
tmp_skip=""
tmp_icon=""
cleanup_tmps() {
  [ -n "$tmp_desktop" ] && [ -e "$tmp_desktop" ] && rm -f "$tmp_desktop" || true
  [ -n "$tmp_manifest" ] && [ -e "$tmp_manifest" ] && rm -f "$tmp_manifest" || true
  [ -n "$tmp_skip" ] && [ -e "$tmp_skip" ] && rm -f "$tmp_skip" || true
  [ -n "$tmp_icon" ] && [ -e "$tmp_icon" ] && rm -f "$tmp_icon" || true
}
trap cleanup_tmps EXIT INT TERM

is_managed_desktop() {
  [ -f "$desktop_file" ] && [ ! -L "$desktop_file" ] && grep -Fxq "$managed_key" "$desktop_file"
}

manifest_contains() {
  [ -f "$icons_manifest" ] && [ ! -L "$icons_manifest" ] && grep -Fxq "$1" "$icons_manifest"
}

# Validate no ASCII control bytes (0x01..0x1f, 0x7f) and encode according to
# the freedesktop Desktop Entry Specification (v1.5):
# - string: escapes backslash and leading/trailing spaces
# - exec:   escapes % -> %%, quotes with \" / \\ / \$ / \`, then applies string layer
encode_desktop_value() {
  mode=$1
  raw=$2
  AERE_RAW_VALUE="$raw" AERE_ENCODE_MODE="$mode" awk '
    function encode_string(s,    i, n, c, out) {
      n = length(s)
      out = ""
      for (i = 1; i <= n; i++) {
        c = substr(s, i, 1)
        if (c == "\\") out = out "\\\\"
        else if (c == " " && (i == 1 || i == n)) out = out "\\s"
        else out = out c
      }
      return out
    }
    function encode_exec_arg(s,    i, n, c, q) {
      n = length(s)
      q = "\""
      for (i = 1; i <= n; i++) {
        c = substr(s, i, 1)
        if (c == "%") q = q "%%"
        else if (c == "\\" || c == "\"" || c == "$" || c == "`") q = q "\\" c
        else q = q c
      }
      q = q "\""
      return encode_string(q)
    }
    BEGIN {
      s = ENVIRON["AERE_RAW_VALUE"]
      if (s ~ /[\001-\037\177]/) exit 2
      if (ENVIRON["AERE_ENCODE_MODE"] == "exec") print encode_exec_arg(s)
      else print encode_string(s)
    }
  '
}

install_icon_safely() {
  src=$1
  dst=$2
  new_manifest=$3
  if [ -L "$dst" ]; then
    return 0
  fi
  if [ -e "$dst" ] && ! manifest_contains "$dst"; then
    return 0
  fi
  dst_dir=$(dirname "$dst")
  mkdir -p "$dst_dir"
  tmp_icon=$(mktemp "$dst_dir/.$(basename "$dst").XXXXXX")
  cp "$src" "$tmp_icon"
  chmod 0644 "$tmp_icon"
  mv -f "$tmp_icon" "$dst"
  tmp_icon=""
  printf '%s\n' "$dst" >>"$new_manifest"
}

refresh_caches() {
  command -v update-desktop-database >/dev/null 2>&1 &&
    update-desktop-database "$data_home/applications" 2>/dev/null || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 &&
    gtk-update-icon-cache -q "$hicolor_dir" 2>/dev/null || true
}

case "$cmd" in
  status)
    if [ -L "$desktop_file" ]; then
      printf 'unmanaged\n'
    elif is_managed_desktop; then
      printf 'integrated\n'
    elif [ -e "$desktop_file" ]; then
      printf 'unmanaged\n'
    elif [ -f "$skip_marker" ] && [ ! -L "$skip_marker" ]; then
      printf 'skipped\n'
    else
      printf 'unconfigured\n'
    fi
    ;;

  skip)
    [ ! -L "$skip_marker" ] || die "refusing to follow symlink: $skip_marker"
    mkdir -p "$state_dir"
    tmp_skip=$(mktemp "$state_dir/.skip.XXXXXX")
    : >"$tmp_skip"
    chmod 0644 "$tmp_skip"
    mv -f "$tmp_skip" "$skip_marker"
    tmp_skip=""
    printf 'skipped\n'
    ;;

  install)
    [ -n "$appimage_path" ] || die "AppImage path not set (pass --appimage or set APPIMAGE)"
    encode_desktop_value string "$appimage_path" >/dev/null ||
      die "AppImage path contains unsupported control characters"
    [ -e "$appimage_path" ] || die "AppImage not found: $appimage_path"

    if [ -L "$desktop_file" ]; then
      die "refusing to follow symlink: $desktop_file"
    fi
    if [ -e "$desktop_file" ] && ! is_managed_desktop; then
      die "refusing to overwrite unmanaged desktop entry: $desktop_file"
    fi
    [ ! -L "$icons_manifest" ] || die "refusing to follow symlink: $icons_manifest"

    appimage_dir=$(cd "$(dirname -- "$appimage_path")" && pwd)
    appimage_base=$(basename -- "$appimage_path")
    appimage_abs="$appimage_dir/$appimage_base"

    encoded_exec=$(encode_desktop_value exec "$appimage_abs") ||
      die "AppImage path contains unsupported control characters"
    encoded_try_exec=$(encode_desktop_value string "$appimage_abs") ||
      die "AppImage path contains unsupported control characters"

    if [ -z "$icon_dir" ]; then
      if [ -n "${APPDIR:-}" ] && [ -d "$APPDIR/usr/share/icons/hicolor" ]; then
        icon_dir="$APPDIR/usr/share/icons/hicolor"
      elif [ -d "$here/../../share/icons/hicolor" ]; then
        icon_dir="$here/../../share/icons/hicolor"
      elif [ -d "$root/${APP_LINUX_ICON_DIR:-assets/icon/png}" ]; then
        icon_dir="$root/${APP_LINUX_ICON_DIR:-assets/icon/png}"
      fi
    fi

    if [ -z "$svg_path" ]; then
      if [ -n "${APPDIR:-}" ] && [ -f "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg" ]; then
        svg_path="$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg"
      elif [ -f "$here/../../share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg" ]; then
        svg_path="$here/../../share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg"
      elif [ -f "$root/assets/icon/$APP_EXECUTABLE.svg" ]; then
        svg_path="$root/assets/icon/$APP_EXECUTABLE.svg"
      fi
    fi

    mkdir -p "$data_home/applications" "$hicolor_dir" "$state_dir"

    tmp_desktop=$(mktemp "$data_home/applications/.$APP_BUNDLE_ID.desktop.XXXXXX")
    cat >"$tmp_desktop" <<EOF
[Desktop Entry]
# Managed by Aere Agents AppImage integration; delete or remove X-Aere-Managed-By to manage manually.
Type=Application
Name=$APP_NAME
GenericName=Coding Agent Workbench
Comment=Run Claude Code, Codex and other coding agents side by side
Exec=$encoded_exec %U
TryExec=$encoded_try_exec
Icon=$APP_BUNDLE_ID
Terminal=false
Categories=Development;IDE;
Keywords=AI;agent;claude;codex;coding;
StartupWMClass=$APP_EXECUTABLE
X-AppImage-Integrate=true
$managed_key
EOF
    chmod 0644 "$tmp_desktop"
    mv -f "$tmp_desktop" "$desktop_file"
    tmp_desktop=""

    tmp_manifest=$(mktemp "$state_dir/.icons.XXXXXX")
    : >"$tmp_manifest"

    if [ -n "$icon_dir" ] && [ -d "$icon_dir" ]; then
      for size in 16 24 32 48 64 128 256 512; do
        src=""
        if [ -f "$icon_dir/${size}x${size}/apps/$APP_BUNDLE_ID.png" ]; then
          src="$icon_dir/${size}x${size}/apps/$APP_BUNDLE_ID.png"
        else
          for candidate in "$icon_dir"/*-"$size".png; do
            if [ -f "$candidate" ]; then
              src="$candidate"
              break
            fi
          done
        fi
        if [ -n "$src" ]; then
          install_icon_safely "$src" "$hicolor_dir/${size}x${size}/apps/$APP_BUNDLE_ID.png" "$tmp_manifest"
        fi
      done
    fi

    if [ -n "$svg_path" ] && [ -f "$svg_path" ]; then
      install_icon_safely "$svg_path" "$hicolor_dir/scalable/apps/$APP_BUNDLE_ID.svg" "$tmp_manifest"
    fi

    # Carry forward previously managed icons that still exist on disk so
    # reinstalling with a different/empty --icon-dir never drops ownership.
    if [ -f "$icons_manifest" ] && [ ! -L "$icons_manifest" ]; then
      while IFS= read -r old_icon; do
        case "$old_icon" in
          "$hicolor_dir"/*)
            case "$old_icon" in
              */../* | */..) ;;
              *)
                if [ -f "$old_icon" ] && [ ! -L "$old_icon" ] && ! grep -Fxq "$old_icon" "$tmp_manifest"; then
                  printf '%s\n' "$old_icon" >>"$tmp_manifest"
                fi
                ;;
            esac
            ;;
        esac
      done <"$icons_manifest"
    fi

    chmod 0644 "$tmp_manifest"
    mv -f "$tmp_manifest" "$icons_manifest"
    tmp_manifest=""

    if [ -f "$skip_marker" ] && [ ! -L "$skip_marker" ]; then
      rm -f "$skip_marker"
    fi
    refresh_caches
    printf 'integrated: %s\n' "$desktop_file"
    ;;

  uninstall)
    if [ -L "$desktop_file" ]; then
      die "refusing to remove symlink: $desktop_file"
    fi
    if [ -e "$desktop_file" ] && ! is_managed_desktop; then
      die "refusing to remove unmanaged desktop entry: $desktop_file"
    fi
    if is_managed_desktop; then
      rm -f "$desktop_file"
    fi
    if [ -f "$icons_manifest" ] && [ ! -L "$icons_manifest" ]; then
      while IFS= read -r icon; do
        case "$icon" in
          "$hicolor_dir"/*)
            case "$icon" in
              */../* | */..) ;;
              *)
                if [ -f "$icon" ] && [ ! -L "$icon" ]; then
                  rm -f "$icon"
                fi
                ;;
            esac
            ;;
        esac
      done <"$icons_manifest"
      rm -f "$icons_manifest"
    fi
    if [ -f "$skip_marker" ] && [ ! -L "$skip_marker" ]; then
      rm -f "$skip_marker"
    fi
    refresh_caches
    printf 'removed\n'
    ;;

  -h | --help)
    usage
    ;;

  *)
    die "unknown command: $cmd (expected status, install, skip, or uninstall)"
    ;;
esac
