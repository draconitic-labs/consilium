#!/bin/sh
# Installs Consilium for the current user on Linux or macOS:
#   curl -fsSL https://raw.githubusercontent.com/draconitic-labs/consilium/main/packaging/install.sh | sh
# Run it again to update. `sh install.sh --uninstall` removes it. Saved chats stay.
set -eu

# A function, so that half a download runs nothing.
main() {
  repo=https://github.com/draconitic-labs/consilium
  id=com.flintglade.consilium
  prefix="${CONSILIUM_PREFIX:-$HOME/.local}"

  case "$(uname -s)" in
    Linux) system=linux ;;
    Darwin) system=macos ;;
    *) echo "Consilium has no build for $(uname -s)." >&2; exit 1 ;;
  esac

  if [ "${1:-}" = --uninstall ]; then
    rm -f "$prefix/bin/consilium" "$prefix/share/applications/$id.desktop" \
      "$prefix/share/metainfo/$id.metainfo.xml" "$prefix"/share/icons/hicolor/*/apps/"$id.png"
    rm -rf "$prefix/share/licenses/consilium"
    [ "$system" = macos ] && rm -rf "$HOME/Applications/Consilium.app"
    echo "Consilium is removed. Saved chats are untouched."
    exit
  fi

  case "$(uname -m)" in
    x86_64 | amd64) machine=x86_64 ;;
    aarch64 | arm64) machine=$([ "$system" = macos ] && echo arm64 || echo aarch64) ;;
    *) echo "Consilium has no build for $(uname -m)." >&2; exit 1 ;;
  esac

  # The latest release's address ends in its tag.
  tag="${CONSILIUM_VERSION:-$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$repo/releases/latest")}"
  version="${tag##*/}"
  version="${version#v}"
  name="consilium-$version-$system-$machine"

  work="$(mktemp -d)"
  trap 'rm -rf "$work"' EXIT
  curl -fL --progress-bar -o "$work/$name.tar.gz" "$repo/releases/download/v$version/$name.tar.gz"
  curl -fsSL -o "$work/SHA256SUMS" "$repo/releases/download/v$version/SHA256SUMS"
  sum="$( (sha256sum "$work/$name.tar.gz" 2>/dev/null || shasum -a 256 "$work/$name.tar.gz") | cut -d' ' -f1)"
  grep -q "^$sum  $name.tar.gz\$" "$work/SHA256SUMS" || {
    echo "The download does not match its published checksum. Nothing was installed." >&2
    exit 1
  }
  tar -C "$work" -xzf "$work/$name.tar.gz"
  if [ "$system" = linux ] && ! "$work/$name/bin/consilium" --version >/dev/null; then
    echo "Consilium needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36). Nothing was installed." >&2
    exit 1
  fi

  mkdir -p "$prefix/bin"
  if [ "$system" = macos ]; then
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/Consilium.app"
    mv "$work/$name/Consilium.app" "$HOME/Applications/"
    ln -sf "$HOME/Applications/Consilium.app/Contents/MacOS/consilium" "$prefix/bin/consilium"
    echo "Consilium $version is in $HOME/Applications."
  else
    # A running copy keeps its old file.
    rm -f "$prefix/bin/consilium"
    cp -R "$work/$name/bin" "$work/$name/share" "$prefix/"
    sed -i "s|^Exec=.*|Exec=$prefix/bin/consilium|" "$prefix/share/applications/$id.desktop"
    update-desktop-database "$prefix/share/applications" 2>/dev/null || true
    gtk-update-icon-cache -q "$prefix/share/icons/hicolor" 2>/dev/null || true
    echo "Consilium $version is installed. Start it from the application menu or run $prefix/bin/consilium"
  fi
}
main "$@"
