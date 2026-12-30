# Releasing Consilium

1. Set the new version in every `Cargo.toml` and run `cargo check` so `Cargo.lock` follows.
2. Add it to `CHANGELOG.md` and to `packaging/linux/com.flintglade.consilium.metainfo.xml`.
3. Run `packaging/generate-third-party-notices.sh` and `packaging/check-distribution.sh`.
4. After the change is on `main`, tag it `vX.Y.Z` and push the tag.

The [release workflow](../.github/workflows/release-desktop.yml) builds each package on its own system, installs it, checks that the window opens, and drafts a release with `SHA256SUMS`, the Homebrew formula and the Scoop manifest. Read the draft and publish it.

For winget and the AUR, write the files from the release's checksums:

```bash
curl -fsSLO https://github.com/draconitic-labs/consilium/releases/download/vX.Y.Z/SHA256SUMS
python3 packaging/manifests.py vX.Y.Z SHA256SUMS manifests
```

| Where | How it updates |
| --- | --- |
| GitHub releases | The workflow |
| `packaging/install.sh` | Follows the latest release |
| [Homebrew](https://github.com/draconitic-labs/homebrew-tap) and [Scoop](https://github.com/draconitic-labs/scoop-bucket) | Copy their file from the latest release every six hours |
| [AppImageHub](https://appimage.github.io/Consilium/) | Links to the latest release |

The application ID `com.flintglade.consilium` and the Windows data folder `Flintglade\Consilium` stay as they are. Changing them would break installed copies and the AppImageHub listing.

The Linux builds run on Ubuntu 22.04, so they work with glibc 2.35 and newer. The Windows files have no code signature and the macOS app isn't notarized.
