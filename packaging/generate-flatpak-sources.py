#!/usr/bin/env python3
"""Regenerate packaging/flatpak/cargo-sources.json from Cargo.lock, with no network access.

Output matches Flathub's flatpak-builder-tools Cargo generator for registry crates; a crate
pinned to a git commit is fetched by that commit and vendored the way `cargo vendor` does. After any
Cargo.lock change, run `python3 packaging/generate-flatpak-sources.py` and
`packaging/generate-third-party-notices.sh`; CI fails until both files are current.
"""
import json
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG = '[source.vendored-sources]\ndirectory = "cargo/vendor"\n\n[source.crates-io]\nreplace-with = "vendored-sources"\n'

sources = []
git_config = ""
for package in tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]:
    source = package.get("source", "")
    if source.startswith("git+"):
        # git+https://host/repo?rev=<commit>#<commit>: one crate at the repository root.
        locator, commit = source[len("git+"):].split("#", 1)
        url, _, query = locator.partition("?")
        if len(commit) != 40 or not query.startswith("rev="):
            raise SystemExit(f"{package['name']}: pin git dependencies to a full commit with rev=")
        dest = f"cargo/vendor/{package['name']}-{package['version']}"
        sources.append({"type": "git", "url": url, "commit": commit, "dest": dest})
        sources.append({
            "type": "inline",
            "contents": json.dumps({"package": None, "files": {}}),
            "dest": dest,
            "dest-filename": ".cargo-checksum.json",
        })
        git_config += (
            f'[source."git+{locator}"]\ngit = "{url}"\nrev = "{query[len("rev="):]}"\n'
            'replace-with = "vendored-sources"\n\n'
        )
        continue
    if not source.startswith("registry+"):
        continue
    name, version, checksum = package["name"], package["version"], package["checksum"]
    dest = f"cargo/vendor/{name}-{version}"
    sources.append({
        "type": "archive",
        "archive-type": "tar-gzip",
        "url": f"https://static.crates.io/crates/{name}/{name}-{version}.crate",
        "sha256": checksum,
        "dest": dest,
    })
    sources.append({
        "type": "inline",
        "contents": json.dumps({"package": checksum, "files": {}}),
        "dest": dest,
        "dest-filename": ".cargo-checksum.json",
    })
sources.append({"type": "inline", "contents": CONFIG + git_config, "dest": "cargo", "dest-filename": "config"})
(ROOT / "packaging/flatpak/cargo-sources.json").write_text(json.dumps(sources, indent=4) + "\n")
