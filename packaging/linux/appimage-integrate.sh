#!/bin/sh
# Desktop integration helper for the Aere Agents Linux AppImage (A · First-Run).
# Installs or removes ~/.local/share/applications/<bundle-id>.desktop and
# hicolor PNG + scalable SVG icons without sudo, and tracks whether the user
# chose "Add to apps" or "Just run" on first launch.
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
  --icon-dir <dir>    Directory with *-<size>.png hicolor icons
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
skip_marker="$state_home/$pkg/appimage-first-run-skipped"

escape_exec_arg() {
  # freedesktop Desktop Entry Exec quoting: wrap in double quotes and escape
  # backslash, double quote, dollar, and backtick.
  printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/\$/\\$/g' -e 's/`/\\`/g'
}

refresh_caches() {
  command -v update-desktop-database >/dev/null 2>&1 &&
    update-desktop-database "$data_home/applications" 2>/dev/null || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 &&
    gtk-update-icon-cache -q "$hicolor_dir" 2>/dev/null || true
}

case "$cmd" in
  status)
    if [ -f "$desktop_file" ]; then
      printf 'integrated\n'
    elif [ -f "$skip_marker" ]; then
      printf 'skipped\n'
    else
      printf 'unconfigured\n'
    fi
    ;;

  skip)
    mkdir -p "$(dirname "$skip_marker")"
    : >"$skip_marker"
    printf 'skipped\n'
    ;;

  install)
    [ -n "$appimage_path" ] || die "AppImage path not set (pass --appimage or set APPIMAGE)"
    [ -e "$appimage_path" ] || die "AppImage not found: $appimage_path"
    appimage_abs=$(cd "$(dirname "$appimage_path")" && printf '%s/%s\n' "$(pwd)" "$(basename "$appimage_path")")

    if [ -z "$icon_dir" ]; then
      if [ -n "${APPDIR:-}" ] && [ -d "$APPDIR/usr/share/icons/hicolor" ]; then
        icon_dir="$APPDIR/usr/share/icons/hicolor"
      elif [ -d "$root/${APP_LINUX_ICON_DIR:-assets/icon/png}" ]; then
        icon_dir="$root/${APP_LINUX_ICON_DIR:-assets/icon/png}"
      fi
    fi

    if [ -z "$svg_path" ]; then
      if [ -n "${APPDIR:-}" ] && [ -f "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg" ]; then
        svg_path="$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg"
      elif [ -f "$root/assets/icon/$APP_EXECUTABLE.svg" ]; then
        svg_path="$root/assets/icon/$APP_EXECUTABLE.svg"
      fi
    fi

    mkdir -p "$data_home/applications" "$hicolor_dir"
    escaped_exec=$(escape_exec_arg "$appimage_abs")
    cat >"$desktop_file" <<EOF
[Desktop Entry]
Type=Application
Name=$APP_NAME
GenericName=Coding Agent Workbench
Comment=Run Claude Code, Codex and other coding agents side by side
Exec="$escaped_exec" %U
TryExec=$appimage_abs
Icon=$APP_BUNDLE_ID
Terminal=false
Categories=Development;IDE;
Keywords=AI;agent;claude;codex;coding;
StartupWMClass=$APP_EXECUTABLE
X-AppImage-Integrate=true
EOF
    chmod 0644 "$desktop_file"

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
          mkdir -p "$hicolor_dir/${size}x${size}/apps"
          cp "$src" "$hicolor_dir/${size}x${size}/apps/$APP_BUNDLE_ID.png"
        fi
      done
    fi

    if [ -n "$svg_path" ] && [ -f "$svg_path" ]; then
      mkdir -p "$hicolor_dir/scalable/apps"
      cp "$svg_path" "$hicolor_dir/scalable/apps/$APP_BUNDLE_ID.svg"
    fi

    rm -f "$skip_marker"
    refresh_caches
    printf 'integrated: %s\n' "$desktop_file"
    ;;

  uninstall)
    rm -f "$desktop_file" "$skip_marker"
    for icon in \
      "$hicolor_dir"/*/apps/"$APP_BUNDLE_ID".png \
      "$hicolor_dir/scalable/apps/$APP_BUNDLE_ID.svg"; do
      [ -e "$icon" ] && rm -f "$icon"
    done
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
