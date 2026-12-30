#!/usr/bin/env bash
# The version every package carries, from the program itself.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
awk -F '"' '/^version = "/ { print $2; exit }' desktop/app/Cargo.toml
