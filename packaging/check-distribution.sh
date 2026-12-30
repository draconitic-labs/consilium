#!/usr/bin/env bash
# What a release relies on: one version everywhere, valid launcher and store
# metadata, complete third-party notices and pinned build actions.
#   packaging/check-distribution.sh [--release vX.Y.Z]
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

fail() {
  printf 'distribution check failed: %s\n' "$*" >&2
  exit 1
}

version="$(packaging/version.sh)"
id=com.flintglade.consilium
meta="packaging/linux/$id.metainfo.xml"

if [[ "${1:-}" == --release ]]; then
  [[ "${2:-}" == "v$version" ]] || fail "tag must be v$version, got ${2:-<empty>}"
fi

cargo metadata --locked --no-deps --format-version 1 |
  jq -e --arg version "$version" 'all(.packages[];
    .version == $version and
    .license == "Apache-2.0" and
    .authors == ["Draconitic Labs <support@draconitic.com>"] and
    .homepage == "https://ai.draconitic.com/consilium" and
    .repository == "https://github.com/draconitic-labs/consilium")' >/dev/null ||
  fail "a crate's version or publisher details differ"

shellcheck packaging/*.sh packaging/*/*.sh
desktop-file-validate "packaging/linux/$id.desktop"
appstreamcli validate --no-net "$meta"
grep -Fq "<release version=\"$version\"" "$meta" || fail "$meta does not list $version"
grep -Fq "## $version" CHANGELOG.md || fail "CHANGELOG.md does not list $version"
packaging/generate-third-party-notices.sh --check

unpinned="$(grep -hE '^[[:space:]]*(- )?uses:' .github/workflows/*.yml |
  grep -vE 'uses: ([^@ ]+@[0-9a-f]{40}|\./)' || true)"
[[ -z "$unpinned" ]] || fail "actions not pinned to a commit: $unpinned"

printf 'distribution checks passed for Consilium %s\n' "$version"
