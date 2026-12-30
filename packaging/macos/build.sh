#!/usr/bin/env bash
# Consilium.app and the command, in one archive:
#   packaging/macos/build.sh target/release/consilium dist
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

bin="$1"
mkdir -p "$2"
out="$(cd "$2" && pwd)"
machine="${3:-$(uname -m)}"
version="$(packaging/version.sh)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

name="consilium-$version-macos-$machine"
app="$work/$name/Consilium.app/Contents"
mkdir -p "$app/MacOS" "$app/Resources"
cp "$bin" "$app/MacOS/consilium"
cp LICENSE THIRD_PARTY_NOTICES.txt "$app/Resources/"
icons="$work/consilium.iconset"
mkdir "$icons"
for px in 16 32 128 256 512; do
  cp "desktop/icons/cluster/png/consilium-$px.png" "$icons/icon_${px}x$px.png"
done
cp desktop/icons/cluster/png/consilium-32.png "$icons/icon_16x16@2x.png"
cp desktop/icons/cluster/png/consilium-64.png "$icons/icon_32x32@2x.png"
cp desktop/icons/cluster/png/consilium-256.png "$icons/icon_128x128@2x.png"
cp desktop/icons/cluster/png/consilium-512.png "$icons/icon_256x256@2x.png"
iconutil --convert icns --output "$app/Resources/consilium.icns" "$icons"
cat >"$app/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Consilium</string>
  <key>CFBundleDisplayName</key><string>Consilium</string>
  <key>CFBundleIdentifier</key><string>com.flintglade.consilium</string>
  <key>CFBundleExecutable</key><string>consilium</string>
  <key>CFBundleIconFile</key><string>consilium</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
# An ad-hoc signature: enough to run on Apple silicon, not a developer ID.
codesign --force --sign - "$work/$name/Consilium.app"
tar -C "$work" -czf "$out/$name.tar.gz" "$name"
