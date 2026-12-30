#!/usr/bin/env bash
# Installs and starts what build.sh made, on a throwaway Ubuntu machine:
#   packaging/linux/try.sh dist
set -euo pipefail
dist="$(realpath "$1")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sudo apt-get update -qq
sudo apt-get install -qq -y rpm xvfb >/dev/null

one() {
  local found
  mapfile -t found < <(compgen -G "$dist/$1")
  [[ ${#found[@]} == 1 && -s "${found[0]}" ]] || { echo "expected one $1" >&2; exit 1; }
  echo "${found[0]}"
}

opens() {
  local log="$work/window.log"
  # Still running after six seconds means the window opened.
  if timeout 6 xvfb-run -a env -u WAYLAND_DISPLAY HOME="$work/home" "$@" >"$log" 2>&1; then
    echo "$1 closed by itself" >&2; cat "$log" >&2; exit 1
  elif [[ $? != 124 ]]; then
    echo "$1 did not open" >&2; cat "$log" >&2; exit 1
  fi
  echo "opens: $1"
}

tar -C "$work" -xzf "$(one 'consilium-*-linux-*.tar.gz')"
opens "$work"/consilium-*/bin/consilium

sudo apt-get install -y "$(one '*.deb')"
opens /usr/bin/consilium
test -s /usr/share/applications/com.flintglade.consilium.desktop
sudo apt-get remove -y consilium
test ! -e /usr/bin/consilium

rpm --query --package --info --requires "$(one '*.rpm')"
bsdtar --version >/dev/null 2>&1 || sudo apt-get install -qq -y libarchive-tools >/dev/null
bsdtar -tf "$(one '*.pkg.tar.zst')" | grep -Fx usr/bin/consilium

appimage="$(one '*.AppImage')"
chmod +x "$appimage"
export APPIMAGE_EXTRACT_AND_RUN=1
opens "$appimage"
