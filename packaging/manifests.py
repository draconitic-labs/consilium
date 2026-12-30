#!/usr/bin/env python3
"""Writes the package-manager files for a published release:

    packaging/manifests.py v0.3.0 [folder]

Homebrew, Scoop, winget and AUR each want the version, the addresses and the
checksums. All of it comes from the release's own SHA256SUMS.
"""
import json
import sys
from pathlib import Path
from textwrap import dedent
from urllib.request import urlopen

tag = sys.argv[1]
out = Path(sys.argv[2] if len(sys.argv) > 2 else "manifests")
version = tag.removeprefix("v")
repo = "https://github.com/draconitic-labs/consilium"
page = "https://draconitic.com/consilium/"
base = f"{repo}/releases/download/{tag}"
about = "Chat with models on this computer and with other AI tools"
sums = dict(reversed(line.split()) for line in
            urlopen(f"{base}/SHA256SUMS").read().decode().splitlines())


def write(path, text):
    path = out / path
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    print(path)


def brew(system, machine):
    name = f"consilium-{version}-{system}-{machine}.tar.gz"
    return f'url "{base}/{name}"\n      sha256 "{sums[name]}"'


write("homebrew/Formula/consilium.rb", f'''class Consilium < Formula
  desc "{about}"
  homepage "{page}"
  version "{version}"
  license "Apache-2.0"

  on_macos do
    on_arm do
      {brew("macos", "arm64")}
    end
    on_intel do
      {brew("macos", "x86_64")}
    end
  end

  on_linux do
    on_arm do
      {brew("linux", "aarch64")}
    end
    on_intel do
      {brew("linux", "x86_64")}
    end
  end

  def install
    if OS.mac?
      prefix.install "Consilium.app"
      bin.install_symlink prefix/"Consilium.app/Contents/MacOS/consilium"
    else
      bin.install "bin/consilium"
      share.install Dir["share/*"]
    end
  end

  def caveats
    on_macos do
      <<~EOS
        Start it with `consilium`. To have it in Applications:
          ln -s #{{opt_prefix}}/Consilium.app ~/Applications/
      EOS
    end
  end

  test do
    system bin/"consilium", "--shots", testpath
    assert_path_exists testpath/"chat-choose.png"
  end
end
''')

zip_name = f"Consilium_{version}_windows_x86_64_portable.zip"
write("scoop/bucket/consilium.json", json.dumps({
    "version": version,
    "description": about,
    "homepage": page,
    "license": "Apache-2.0",
    "architecture": {"64bit": {"url": f"{base}/{zip_name}", "hash": sums[zip_name]}},
    "bin": [["Consilium.exe", "consilium"]],
    "shortcuts": [["Consilium.exe", "Consilium"]],
    "checkver": {"github": repo},
    "autoupdate": {
        "architecture": {"64bit": {
            "url": f"{repo}/releases/download/v$version/"
                   "Consilium_$version_windows_x86_64_portable.zip"}},
        "hash": {"url": "$baseurl/SHA256SUMS"},
    },
}, indent=4) + "\n")

setup = f"Consilium_{version}_x64-setup.exe"
winget = {"PackageIdentifier": "DraconiticLabs.Consilium", "PackageVersion": version}


def yaml(kind, **fields):
    lines = [f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{kind}.1.10.0.schema.json"]
    lines += [f"{k}: {v}" for k, v in {**winget, **fields, "ManifestType": kind,
                                       "ManifestVersion": "1.10.0"}.items()]
    return "\n".join(lines) + "\n"


folder = f"winget/manifests/d/DraconiticLabs/Consilium/{version}/DraconiticLabs.Consilium"
write(f"{folder}.yaml", yaml("version", DefaultLocale="en-US"))
write(f"{folder}.installer.yaml", yaml(
    "installer", InstallerType="nullsoft", Scope="user", UpgradeBehavior="install",
    Installers=f"\n- Architecture: x64\n  InstallerUrl: {base}/{setup}\n"
               f"  InstallerSha256: {sums[setup].upper()}"))
write(f"{folder}.locale.en-US.yaml", yaml(
    "defaultLocale", PackageLocale="en-US", Publisher="Draconitic Labs",
    PublisherUrl="https://draconitic.com/", PackageName="Consilium", PackageUrl=page,
    License="Apache-2.0", LicenseUrl=f"{repo}/blob/{tag}/LICENSE", ShortDescription=about,
    Tags="\n- ai\n- chat\n- llama.cpp\n- llm\n- lm-studio\n- ollama",
    ReleaseNotesUrl=f"{repo}/releases/tag/{tag}"))

arch = [sums[f"consilium-{version}-linux-{m}.tar.gz"] for m in ("x86_64", "aarch64")]
write("aur/PKGBUILD", dedent(f'''\
    # Maintainer: Draconitic Labs <support@draconitic.com>
    pkgname=consilium-bin
    pkgver={version}
    pkgrel=1
    pkgdesc="{about}"
    arch=('x86_64' 'aarch64')
    url="{page}"
    license=('Apache-2.0')
    depends=('glibc' 'gcc-libs')
    optdepends=('bubblewrap: commands for local models, in a sandbox'
                'llama.cpp: start GGUF files'
                'ollama: serve models')
    provides=('consilium')
    conflicts=('consilium')
    source_x86_64=("{repo}/releases/download/v$pkgver/consilium-$pkgver-linux-x86_64.tar.gz")
    source_aarch64=("{repo}/releases/download/v$pkgver/consilium-$pkgver-linux-aarch64.tar.gz")
    sha256sums_x86_64=('{arch[0]}')
    sha256sums_aarch64=('{arch[1]}')

    package() {{
      cd "consilium-$pkgver-linux-$CARCH"
      install -d "$pkgdir/usr"
      cp -r bin share "$pkgdir/usr/"
    }}
    '''))
