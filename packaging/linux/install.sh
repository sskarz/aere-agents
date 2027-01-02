#!/bin/sh
# Changed for Aere Agents.
# Install or uninstall from this folder for the current user:
#   ~/.local/share/<package> (binaries, web client and licences),
#   ~/.local/bin/<exe> and <daemon> (links), the menu entry and icons.
# sudo PREFIX=/usr/local ./install.sh installs for everyone instead (sudo
# drops PREFIX from the environment when it comes first).
# `./install.sh uninstall` removes the app and its downloaded browser/agents
# caches, leaving chats, settings and projects alone.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
. "$here/app.conf"
prefix=${PREFIX:-$HOME/.local}
pkg_dir=$(printf '%s' "$APP_NAME" | tr '[:upper:]' '[:lower:]' | tr ' ' '-')
dest="$prefix/share/$pkg_dir"

if [ "${1:-install}" = "uninstall" ]; then
  rm -rf "$dest"
  rm -f "$prefix/bin/$APP_EXECUTABLE" "$prefix/bin/$APP_DAEMON"
  rm -f "$prefix/share/applications/$APP_BUNDLE_ID.desktop"
  for icon in "$prefix"/share/icons/hicolor/*/apps/"$APP_BUNDLE_ID".png \
    "$prefix/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg"; do
    [ -e "$icon" ] && rm -f "$icon"
  done
  if [ -n "${APP_DATA_DIR:-}" ]; then
    rm -rf "$HOME/$APP_DATA_DIR/private/chrome" "$HOME/$APP_DATA_DIR/agents"
  fi
  echo "Uninstalled $APP_NAME from $dest (removed its downloaded browser and agent programs)"
  exit 0
fi

# A running daemon keeps the old binary; it is replaced when the app next
# starts (it asks an outdated daemon to make way).
rm -rf "$dest.new"
mkdir -p "$dest.new"
cp -R "$here/bin" "$here/web" "$dest.new/"
for doc in LICENSE LICENSE-APACHE THIRD_PARTY_NOTICES.md app.conf; do
  [ -f "$here/$doc" ] && cp "$here/$doc" "$dest.new/"
done
rm -rf "$dest.old"
[ -d "$dest" ] && mv "$dest" "$dest.old"
mv "$dest.new" "$dest"
rm -rf "$dest.old"

mkdir -p "$prefix/bin"
ln -sf "$dest/bin/$APP_EXECUTABLE" "$prefix/bin/$APP_EXECUTABLE"
ln -sf "$dest/bin/$APP_DAEMON" "$prefix/bin/$APP_DAEMON"

mkdir -p "$prefix/share/applications"
sed \
  -e "s|^Exec=$APP_EXECUTABLE\$|Exec=$dest/bin/$APP_EXECUTABLE|" \
  -e "s|^Exec=$APP_EXECUTABLE |Exec=$dest/bin/$APP_EXECUTABLE |" \
  "$here/share/applications/$APP_BUNDLE_ID.desktop" \
  > "$prefix/share/applications/$APP_BUNDLE_ID.desktop"
for icon in "$here"/share/icons/hicolor/*/apps/"$APP_BUNDLE_ID".png; do
  [ -e "$icon" ] || continue
  size=$(basename "$(dirname "$(dirname "$icon")")")
  mkdir -p "$prefix/share/icons/hicolor/$size/apps"
  cp "$icon" "$prefix/share/icons/hicolor/$size/apps/"
done
if [ -f "$here/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg" ]; then
  mkdir -p "$prefix/share/icons/hicolor/scalable/apps"
  cp "$here/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg" \
    "$prefix/share/icons/hicolor/scalable/apps/$APP_BUNDLE_ID.svg"
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$prefix/share/applications" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q "$prefix/share/icons/hicolor" 2>/dev/null || true

echo "Installed $APP_NAME in $dest"
case ":$PATH:" in
  *":$prefix/bin:"*) echo "Run it from your app menu, or: $APP_EXECUTABLE" ;;
  *) echo "Run it from your app menu, or: $prefix/bin/$APP_EXECUTABLE ($prefix/bin is not on your PATH)" ;;
esac
