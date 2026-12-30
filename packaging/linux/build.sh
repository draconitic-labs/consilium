#!/usr/bin/env bash
# Every Linux download from one binary:
#   packaging/linux/build.sh target/release/consilium dist
# Needs nfpm and appimagetool on PATH.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

bin="$(realpath "$1")"
mkdir -p "$2"
out="$(realpath "$2")"
machine="${3:-$(uname -m)}"
version="$(packaging/version.sh)"
case "$machine" in
  x86_64) arch=amd64 ;;
  aarch64) arch=arm64 ;;
  *) echo "unknown machine: $machine" >&2; exit 1 ;;
esac
id=com.flintglade.consilium
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Program, launcher and icon, laid out as under /usr or ~/.local.
tree="$work/consilium-$version-linux-$machine"
install -Dm755 "$bin" "$tree/bin/consilium"
install -Dm644 "packaging/linux/$id.desktop" "$tree/share/applications/$id.desktop"
install -Dm644 "packaging/linux/$id.metainfo.xml" "$tree/share/metainfo/$id.metainfo.xml"
for px in 48 128 256; do
  install -Dm644 "desktop/icons/cluster/png/consilium-$px.png" \
    "$tree/share/icons/hicolor/${px}x$px/apps/$id.png"
done
install -Dm644 LICENSE "$tree/share/licenses/consilium/LICENSE"
install -Dm644 THIRD_PARTY_NOTICES.txt "$tree/share/licenses/consilium/THIRD_PARTY_NOTICES.txt"
tar -C "$work" --owner=0 --group=0 -czf "$out/$(basename "$tree").tar.gz" "$(basename "$tree")"

export VERSION="$version" ARCH="$arch" BIN="$bin" LIBC
for kind in deb rpm archlinux; do
  case "$kind" in deb) LIBC="libc6 (>= 2.35)" ;; *) LIBC="glibc >= 2.35" ;; esac
  [[ "$kind" == archlinux ]] && LIBC="glibc>=2.35"
  nfpm package --config packaging/linux/nfpm.yaml --packager "$kind" --target "$out"
done

app="$work/Consilium.AppDir"
mkdir -p "$app/usr"
cp -R "$tree/bin" "$tree/share" "$app/usr/"
ln -s "usr/share/applications/$id.desktop" "$app/$id.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$id.png" "$app/$id.png"
ln -s "$id.png" "$app/.DirIcon"
ln -s usr/bin/consilium "$app/AppRun"
ARCH="$machine" appimagetool ${APPIMAGE_RUNTIME:+--runtime-file "$APPIMAGE_RUNTIME"} \
  "$app" "$out/consilium-$version-$machine.AppImage"
