#!/bin/sh
# Changed for Aere Agents.
# Build Linux packages from a release build:
#   - portable .tar.gz with bin/, web/, licences, desktop entry and icons
#   - .deb when dpkg-deb is available
#   - .AppImage when appimagetool is available
# All names, identifiers and icon paths come from packaging/app.conf; the
# version comes from [workspace.package] in Cargo.toml.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/packaging/app.conf"

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}
info() {
  printf '%s\n' "$*"
}
usage() {
  cat <<EOF
usage: packaging/linux/package.sh [options]
  --dry-run                validate config, inputs and tools, print the plan
  --strict                 fail if dpkg-deb or appimagetool is missing
  --profile <dist|release> cargo profile under target/ (default: \$AERE_PROFILE or dist)
  --bin-dir <dir>          explicit binaries directory (mutually exclusive with --profile)
  --web-dir <dir>          release web client directory (default: target/web)
  --out-dir <dir>          output directory (default: target/dist/linux)
  --version <version>      override Cargo.toml version
  --arch <x64|arm64>       target architecture (default: this machine)
  --strip <cmd>            strip tool for staged ELF binaries (or set STRIP env var)
  --no-strip               leave staged ELF binaries unstripped
  --skip-tar               do not build the portable tarball
  --skip-deb               do not build the .deb
  --skip-appimage          do not build the AppImage
  -h, --help               show this help
EOF
}

profile=""
bin_dir=""
web_dir="$root/target/web"
out_dir="$root/target/dist/linux"
arch=""
version=""
strip_cmd="${STRIP:-}"
strip_explicit=0
[ -n "$strip_cmd" ] && strip_explicit=1
no_strip=0
dry_run=0
strict=0
make_tar=1
make_deb=1
make_appimage=1

while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry_run=1 ;;
    --strict) strict=1 ;;
    --profile)
      shift
      [ $# -gt 0 ] || die "--profile needs dist or release"
      profile=$1
      ;;
    --bin-dir)
      shift
      [ $# -gt 0 ] || die "--bin-dir needs a directory"
      bin_dir=$1
      ;;
    --web-dir)
      shift
      [ $# -gt 0 ] || die "--web-dir needs a directory"
      web_dir=$1
      ;;
    --out-dir)
      shift
      [ $# -gt 0 ] || die "--out-dir needs a directory"
      out_dir=$1
      ;;
    --version)
      shift
      [ $# -gt 0 ] || die "--version needs a value"
      version=$1
      ;;
    --arch)
      shift
      [ $# -gt 0 ] || die "--arch needs x64 or arm64"
      arch=$1
      ;;
    --strip)
      shift
      [ $# -gt 0 ] || die "--strip needs a command"
      strip_cmd=$1
      strip_explicit=1
      ;;
    --no-strip) no_strip=1 ;;
    --skip-tar) make_tar=0 ;;
    --skip-deb) make_deb=0 ;;
    --skip-appimage) make_appimage=0 ;;
    -h | --help)
      usage
      exit 0
      ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
  shift
done

for var in APP_NAME APP_BUNDLE_ID APP_EXECUTABLE APP_DAEMON APP_HOMEPAGE APP_DATA_DIR APP_LINUX_ICON_DIR; do
  eval "value=\${$var:-}"
  [ -n "$value" ] || die "packaging/app.conf: missing $var"
done

if [ -z "$version" ]; then
  version=$(awk '
    /^\[workspace\.package\]/ { section=1; next }
    /^\[/ { section=0 }
    section && /^version[[:space:]]*=/ {
      sub(/^version[[:space:]]*=[[:space:]]*"/, "")
      sub(/".*$/, "")
      print
      exit
    }' "$root/Cargo.toml")
fi
[ -n "$version" ] || die "could not read version from Cargo.toml; pass --version"

host_os=$(uname -s)
host_arch=""
case "$(uname -m)" in
  x86_64 | amd64) host_arch=x64 ;;
  arm64 | aarch64) host_arch=arm64 ;;
esac
if [ -z "$arch" ]; then
  [ -n "$host_arch" ] || die "unknown architecture $(uname -m); pass --arch x64 or arm64"
  arch=$host_arch
fi
case "$arch" in
  x64) deb_arch=amd64; appimage_arch=x86_64 ;;
  arm64) deb_arch=arm64; appimage_arch=aarch64 ;;
  *) die "--arch must be x64 or arm64" ;;
esac

slug=$(printf '%s' "$APP_NAME" | tr ' ' '-')
pkg=$(printf '%s' "$slug" | tr '[:upper:]' '[:lower:]')
[ -n "$pkg" ] || die "packaging/app.conf: APP_NAME is empty"

if [ -n "$bin_dir" ] && [ -n "$profile" ]; then
  die "pass either --profile or --bin-dir, not both"
fi
if [ -z "$bin_dir" ]; then
  if [ -z "$profile" ]; then
    profile="${AERE_PROFILE:-dist}"
  fi
  case "$profile" in
    dist | release) bin_dir="$root/target/$profile" ;;
    *) die "--profile must be dist or release (got: $profile)" ;;
  esac
fi

require_file() {
  [ -f "$1" ] || die "missing $2: $1"
  [ -s "$1" ] || die "empty $2: $1"
}
require_file "$bin_dir/$APP_EXECUTABLE" "release binary"
require_file "$bin_dir/$APP_DAEMON" "release daemon binary"
[ -x "$bin_dir/$APP_EXECUTABLE" ] || die "release binary is not executable: $bin_dir/$APP_EXECUTABLE"
[ -x "$bin_dir/$APP_DAEMON" ] || die "release daemon is not executable: $bin_dir/$APP_DAEMON"
require_file "$web_dir/index.html" "release web client (index.html)"
has_wasm=0
for candidate in "$web_dir"/*.wasm "$web_dir"/*.wasm.br; do
  if [ -f "$candidate" ] && [ -s "$candidate" ]; then
    has_wasm=1
    break
  fi
done
[ "$has_wasm" = 1 ] || die "missing wasm in release web client: $web_dir"
for doc in LICENSE LICENSE-APACHE THIRD_PARTY_NOTICES.md; do
  require_file "$root/$doc" "$doc"
done
require_file "$root/packaging/linux/app.desktop.in" "desktop entry template"
require_file "$root/packaging/linux/appimage-integrate.sh" "AppImage integration helper"
require_file "$root/assets/icon/$APP_EXECUTABLE.svg" "scalable SVG icon"
[ -d "$root/$APP_LINUX_ICON_DIR" ] || die "missing icon directory: $APP_LINUX_ICON_DIR"

icon_sizes="16 24 32 48 64 128 256 512"
find_icon() {
  size=$1
  for candidate in "$root/$APP_LINUX_ICON_DIR"/*-"$size".png; do
    if [ -f "$candidate" ]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}
for size in $icon_sizes; do
  find_icon "$size" >/dev/null || die "missing ${size}px icon in $APP_LINUX_ICON_DIR"
done

have() {
  command -v "$1" >/dev/null 2>&1
}
deb_ok=0
if [ "$make_deb" = 1 ]; then
  if have dpkg-deb; then
    deb_ok=1
  elif [ "$strict" = 1 ]; then
    die "dpkg-deb is required with --strict"
  fi
fi
appimage_ok=0
if [ "$make_appimage" = 1 ]; then
  if have appimagetool; then
    appimage_ok=1
  elif [ "$strict" = 1 ]; then
    die "appimagetool is required with --strict"
  fi
fi
have tar || die "tar is required"
if ! have sha256sum && ! have shasum; then
  die "sha256sum or shasum is required for SHA256SUMS.txt"
fi

if [ "$no_strip" = 1 ]; then
  strip_cmd=""
elif [ "$strip_explicit" = 1 ]; then
  have "$strip_cmd" || die "strip tool not found: $strip_cmd"
elif [ "$host_os" = "Linux" ] && [ -n "$host_arch" ] && [ "$arch" = "$host_arch" ] && have strip; then
  strip_cmd="strip"
else
  strip_cmd=""
fi

info "$APP_NAME $version ($pkg, linux-$arch)"
info "  binaries: $bin_dir"
info "  web:      $web_dir"
info "  output:   $out_dir"
if [ -n "$strip_cmd" ]; then
  info "  strip:    $strip_cmd"
elif [ "$no_strip" = 1 ]; then
  info "  strip:    disabled (--no-strip)"
elif [ "$host_os" != "Linux" ] || [ -z "$host_arch" ] || [ "$arch" != "$host_arch" ]; then
  info "  strip:    skipped for cross-built linux-$arch (set STRIP or --strip)"
else
  info "  strip:    skipped (strip not found)"
fi
if [ "$make_tar" = 1 ]; then
  info "  would build: $out_dir/$slug-linux-$arch.tar.gz"
else
  info "  skipping tarball (--skip-tar)"
fi
if [ "$make_deb" = 1 ] && [ "$deb_ok" = 1 ]; then
  info "  would build: $out_dir/$slug-linux-$arch.deb"
elif [ "$make_deb" = 1 ]; then
  info "  skipping .deb (dpkg-deb not found)"
else
  info "  skipping .deb (--skip-deb)"
fi
if [ "$make_appimage" = 1 ] && [ "$appimage_ok" = 1 ]; then
  info "  would build: $out_dir/$slug-linux-$arch.AppImage"
elif [ "$make_appimage" = 1 ]; then
  info "  skipping AppImage (appimagetool not found)"
else
  info "  skipping AppImage (--skip-appimage)"
fi

if [ "$dry_run" = 1 ]; then
  info "dry-run: configuration and inputs are valid"
  exit 0
fi

mkdir -p "$out_dir"
stage="$out_dir/.stage"
rm -rf "$stage"
mkdir -p "$stage"
sha_file="$out_dir/SHA256SUMS.txt"
rm -f "$sha_file"

render_desktop() {
  destination=$1
  mkdir -p "$(dirname "$destination")"
  sed \
    -e "s|@APP_NAME@|$APP_NAME|g" \
    -e "s|@APP_BUNDLE_ID@|$APP_BUNDLE_ID|g" \
    -e "s|@EXECUTABLE@|$APP_EXECUTABLE|g" \
    "$root/packaging/linux/app.desktop.in" >"$destination"
}
copy_icons() {
  hicolor_dir=$1
  for size in $icon_sizes; do
    icon=$(find_icon "$size")
    mkdir -p "$hicolor_dir/${size}x${size}/apps"
    cp "$icon" "$hicolor_dir/${size}x${size}/apps/$APP_BUNDLE_ID.png"
  done
  mkdir -p "$hicolor_dir/scalable/apps"
  cp "$root/assets/icon/$APP_EXECUTABLE.svg" "$hicolor_dir/scalable/apps/$APP_BUNDLE_ID.svg"
}
sha256() {
  if have sha256sum; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}
add_sum() {
  printf '%s  %s\n' "$(sha256 "$1")" "$(basename "$1")" >>"$sha_file"
}

stage_binaries() {
  dest_dir=$1
  mkdir -p "$dest_dir"
  cp "$bin_dir/$APP_EXECUTABLE" "$dest_dir/"
  cp "$bin_dir/$APP_DAEMON" "$dest_dir/"
  chmod 755 "$dest_dir/$APP_EXECUTABLE" "$dest_dir/$APP_DAEMON"
  # Strip the staged copies (never `$bin_dir`) when a compatible strip tool is
  # selected, so shipped ELF packages drop debug/symbol tables while leaving
  # build outputs intact and never running host strip on foreign-arch inputs.
  if [ -n "$strip_cmd" ]; then
    "$strip_cmd" "$dest_dir/$APP_EXECUTABLE" "$dest_dir/$APP_DAEMON"
  fi
}

# Portable layout (the same one install.sh installs):
#   <pkg>/bin/{executable,daemon}, <pkg>/web/, share/..., licences, install.sh
app_stage="$stage/$pkg"
mkdir -p "$app_stage/bin" "$app_stage/share/applications" "$app_stage/share/icons/hicolor"
stage_binaries "$app_stage/bin"
cp -RL "$web_dir" "$app_stage/web"
for doc in LICENSE LICENSE-APACHE THIRD_PARTY_NOTICES.md; do
  cp "$root/$doc" "$app_stage/$doc"
done
cp "$root/packaging/app.conf" "$app_stage/app.conf"
cp "$root/packaging/linux/install.sh" "$app_stage/install.sh"
chmod 755 "$app_stage/install.sh"
copy_icons "$app_stage/share/icons/hicolor"
render_desktop "$app_stage/share/applications/$APP_BUNDLE_ID.desktop"

if [ "$make_tar" = 1 ]; then
  GZIP=-9 tar -C "$stage" -czf "$out_dir/$slug-linux-$arch.tar.gz" "$pkg"
  [ -s "$out_dir/$slug-linux-$arch.tar.gz" ] || die "tar wrote nothing"
  add_sum "$out_dir/$slug-linux-$arch.tar.gz"
  info "built $out_dir/$slug-linux-$arch.tar.gz"
fi

if [ "$make_deb" = 1 ] && [ "$deb_ok" = 1 ]; then
  deb_root="$stage/deb"
  mkdir -p \
    "$deb_root/DEBIAN" \
    "$deb_root/usr/lib/$pkg/bin" \
    "$deb_root/usr/bin" \
    "$deb_root/usr/share/applications" \
    "$deb_root/usr/share/icons/hicolor" \
    "$deb_root/usr/share/doc/$pkg"
  cp "$app_stage/bin/$APP_EXECUTABLE" "$deb_root/usr/lib/$pkg/bin/"
  cp "$app_stage/bin/$APP_DAEMON" "$deb_root/usr/lib/$pkg/bin/"
  chmod 755 "$deb_root/usr/lib/$pkg/bin/$APP_EXECUTABLE" "$deb_root/usr/lib/$pkg/bin/$APP_DAEMON"
  cp -RL "$web_dir" "$deb_root/usr/lib/$pkg/web"
  ln -s "../lib/$pkg/bin/$APP_EXECUTABLE" "$deb_root/usr/bin/$APP_EXECUTABLE"
  ln -s "../lib/$pkg/bin/$APP_DAEMON" "$deb_root/usr/bin/$APP_DAEMON"
  render_desktop "$deb_root/usr/share/applications/$APP_BUNDLE_ID.desktop"
  copy_icons "$deb_root/usr/share/icons/hicolor"
  for doc in LICENSE LICENSE-APACHE THIRD_PARTY_NOTICES.md; do
    cp "$root/$doc" "$deb_root/usr/share/doc/$pkg/$doc"
  done
  installed_size=$(du -sk "$deb_root/usr" | awk '{print $1}')
  cat >"$deb_root/DEBIAN/control" <<EOF
Package: $pkg
Version: $version
Section: devel
Priority: optional
Architecture: $deb_arch
Maintainer: Sanskar Thapa <98921536+sskarz@users.noreply.github.com>
Installed-Size: $installed_size
Homepage: $APP_HOMEPAGE
Description: $APP_NAME
 Run coding agents side by side with a local engine and web client.
EOF
  chmod 0644 "$deb_root/DEBIAN/control"
  out_deb="$out_dir/$slug-linux-$arch.deb"
  dpkg-deb --root-owner-group --build "$deb_root" "$out_deb" >/dev/null
  [ -s "$out_deb" ] || die "dpkg-deb wrote nothing"
  [ "$(dpkg-deb --field "$out_deb" Package)" = "$pkg" ] || die "unexpected package name in $out_deb"
  add_sum "$out_deb"
  info "built $out_deb"
fi

if [ "$make_appimage" = 1 ] && [ "$appimage_ok" = 1 ]; then
  appdir="$stage/$slug.AppDir"
  mkdir -p \
    "$appdir/usr/lib/$pkg/bin" \
    "$appdir/usr/bin" \
    "$appdir/usr/share/applications" \
    "$appdir/usr/share/icons/hicolor" \
    "$appdir/usr/share/doc/$pkg"
  cp "$app_stage/bin/$APP_EXECUTABLE" "$appdir/usr/lib/$pkg/bin/"
  cp "$app_stage/bin/$APP_DAEMON" "$appdir/usr/lib/$pkg/bin/"
  chmod 755 "$appdir/usr/lib/$pkg/bin/$APP_EXECUTABLE" "$appdir/usr/lib/$pkg/bin/$APP_DAEMON"
  cp -RL "$web_dir" "$appdir/usr/lib/$pkg/web"
  for doc in LICENSE LICENSE-APACHE THIRD_PARTY_NOTICES.md; do
    cp "$root/$doc" "$appdir/usr/share/doc/$pkg/$doc"
  done
  cp "$root/packaging/app.conf" "$appdir/usr/lib/$pkg/app.conf"
  cp "$root/packaging/linux/appimage-integrate.sh" "$appdir/usr/lib/$pkg/appimage-integrate.sh"
  chmod 755 "$appdir/usr/lib/$pkg/appimage-integrate.sh"
  ln -s "../lib/$pkg/bin/$APP_EXECUTABLE" "$appdir/usr/bin/$APP_EXECUTABLE"
  ln -s "../lib/$pkg/bin/$APP_DAEMON" "$appdir/usr/bin/$APP_DAEMON"
  cat >"$appdir/AppRun" <<EOF
#!/bin/sh
here=\$(CDPATH= cd -- "\$(dirname -- "\$0")" && pwd)
integrator="\$here/usr/lib/$pkg/appimage-integrate.sh"
export AERE_AGENTS_APPIMAGE_INTEGRATOR="\$integrator"
case "\${1:-}" in
  --integrate-desktop) shift; exec "\$integrator" install "\$@" ;;
  --uninstall-desktop) shift; exec "\$integrator" uninstall "\$@" ;;
  --skip-desktop-integration) shift; exec "\$integrator" skip "\$@" ;;
  --desktop-integration-status) shift; exec "\$integrator" status "\$@" ;;
esac
if [ -n "\${APPIMAGE:-}" ] && [ "\${AERE_AGENTS_NO_INTEGRATE:-0}" != "1" ] && [ -x "\$integrator" ]; then
  (
    status=\$(APPDIR="\$here" "\$integrator" status 2>/dev/null || true)
    if [ "\$status" = "unconfigured" ] && [ -n "\${DISPLAY:-\${WAYLAND_DISPLAY:-}}" ]; then
      if command -v zenity >/dev/null 2>&1; then
        if zenity --question --title="$APP_NAME" --text="Add $APP_NAME to your apps?" --ok-label="Add to apps" --cancel-label="Just run"; then
          APPDIR="\$here" "\$integrator" install
        else
          APPDIR="\$here" "\$integrator" skip
        fi
      elif command -v kdialog >/dev/null 2>&1; then
        if kdialog --title "$APP_NAME" --yesno "Add $APP_NAME to your apps?" --yes-label "Add to apps" --no-label "Just run"; then
          APPDIR="\$here" "\$integrator" install
        else
          APPDIR="\$here" "\$integrator" skip
        fi
      fi
    fi
  ) >/dev/null 2>&1 &
fi
exec "\$here/usr/bin/$APP_EXECUTABLE" "\$@"
EOF
  chmod 755 "$appdir/AppRun"
  render_desktop "$appdir/$APP_BUNDLE_ID.desktop"
  render_desktop "$appdir/usr/share/applications/$APP_BUNDLE_ID.desktop"
  copy_icons "$appdir/usr/share/icons/hicolor"
  largest_icon=$(find_icon 512 || find_icon 256)
  cp "$largest_icon" "$appdir/$APP_BUNDLE_ID.png"
  out_appimage="$out_dir/$slug-linux-$arch.AppImage"
  ARCH="$appimage_arch" appimagetool "$appdir" "$out_appimage"
  [ -s "$out_appimage" ] || die "appimagetool wrote nothing"
  add_sum "$out_appimage"
  info "built $out_appimage"
fi

rm -rf "$stage"
if [ -s "$sha_file" ]; then
  info "checksums: $sha_file"
else
  rmdir "$out_dir" 2>/dev/null || true
  info "no packages were built"
fi
