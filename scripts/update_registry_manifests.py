#!/usr/bin/env python3
"""Synchronize cross-platform package registry manifests for a Kosh release."""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path


def parse_sha256sums(path: Path) -> dict[str, str]:
    sums: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        parts = re.split(r"\s+", line, maxsplit=1)
        if len(parts) == 2:
            digest, filename = parts
            sums[Path(filename.strip()).name] = digest.lower()
    return sums


def replace_or_fail(text: str, pattern: str, repl: str, label: str) -> str:
    updated, count = re.subn(pattern, repl, text, count=1, flags=re.MULTILINE)
    if count != 1:
        raise ValueError(f"Expected 1 match for {label}, found {count}")
    return updated


def update_homebrew_cask(root: Path, ver: str, dmg_sha: str) -> None:
    cask = root / "packaging/macos/kosh.rb"
    txt = cask.read_text(encoding="utf-8")
    txt = replace_or_fail(txt, r'^\s*version\s+"[^"]+"', f'  version "{ver}"', "homebrew version")
    txt = replace_or_fail(txt, r'^\s*sha256\s+(?::no_check|"[^"]+")', f'  sha256 "{dmg_sha}"', "homebrew sha256")
    cask.write_text(txt, encoding="utf-8")


def update_scoop_manifest(root: Path, ver: str, x64_sha: str, arm64_sha: str) -> None:
    scoop_path = root / "packaging/windows/scoop/kosh.json"
    data = json.loads(scoop_path.read_text(encoding="utf-8"))
    data["version"] = ver
    data["architecture"]["64bit"]["url"] = (
        f"https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-x86_64-windows.zip"
    )
    data["architecture"]["64bit"]["hash"] = x64_sha
    data["architecture"]["arm64"]["url"] = (
        f"https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-aarch64-windows.zip"
    )
    data["architecture"]["arm64"]["hash"] = arm64_sha
    scoop_path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def update_chocolatey_files(root: Path, ver: str, msi_x64_sha: str) -> None:
    nuspec = root / "packaging/windows/chocolatey/kosh.nuspec"
    ntxt = nuspec.read_text(encoding="utf-8")
    ntxt = replace_or_fail(ntxt, r"<version>[^<]+</version>", f"<version>{ver}</version>", "choco version")
    ntxt = replace_or_fail(
        ntxt,
        r"<releaseNotes>[^<]+</releaseNotes>",
        f"<releaseNotes>https://github.com/koshdb/kosh/releases/tag/v{ver}</releaseNotes>",
        "choco releaseNotes",
    )
    nuspec.write_text(ntxt, encoding="utf-8")

    inst = root / "packaging/windows/chocolatey/tools/chocolateyinstall.ps1"
    itxt = inst.read_text(encoding="utf-8")
    itxt = replace_or_fail(
        itxt,
        r"url64bit\s*=\s*'[^']+'",
        f"url64bit       = 'https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-x86_64.msi'",
        "choco url64bit",
    )
    itxt = replace_or_fail(
        itxt,
        r"checksum64\s*=\s*'[^']+'",
        f"checksum64     = '{msi_x64_sha}'",
        "choco checksum64",
    )
    inst.write_text(itxt, encoding="utf-8")


def update_winget_manifests(
    root: Path,
    ver: str,
    msi_x64_sha: str,
    msi_arm64_sha: str,
    x64_code: str | None,
    arm64_code: str | None,
) -> None:
    wdir = root / "packaging/windows/winget"
    ver_file = wdir / "cd.cc.kosh.Kosh.yaml"
    vtxt = ver_file.read_text(encoding="utf-8")
    vtxt = replace_or_fail(vtxt, r"^PackageVersion:\s*.+$", f"PackageVersion: {ver}", "winget version")
    ver_file.write_text(vtxt, encoding="utf-8")

    loc_file = wdir / "cd.cc.kosh.Kosh.locale.en-US.yaml"
    ltxt = loc_file.read_text(encoding="utf-8")
    ltxt = replace_or_fail(ltxt, r"^PackageVersion:\s*.+$", f"PackageVersion: {ver}", "winget locale version")
    ltxt = replace_or_fail(
        ltxt,
        r"^ReleaseNotesUrl:\s*.+$",
        f"ReleaseNotesUrl: https://github.com/koshdb/kosh/releases/tag/v{ver}",
        "winget locale releaseNotesUrl",
    )
    loc_file.write_text(ltxt, encoding="utf-8")

    x64_pc = x64_code or "{00000000-0000-0000-0000-000000000000}"
    arm_pc = arm64_code or "{00000000-0000-0000-0000-000000000000}"
    inst_file = wdir / "cd.cc.kosh.Kosh.installer.yaml"
    inst_content = f"""# yaml-language-server: $schema=https://aka.ms/winget-manifest.installer.1.10.0.schema.json
PackageIdentifier: cd.cc.kosh.Kosh
PackageVersion: {ver}
InstallerLocale: en-US
InstallerType: wix
Scope: machine
InstallModes:
  - interactive
  - silent
  - silentWithProgress
UpgradeBehavior: install
Commands:
  - kosh
FileExtensions:
  - sql
  - sqlite
  - sqlite3
  - db
  - duckdb
Installers:
  - Architecture: x64
    InstallerUrl: https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-x86_64.msi
    InstallerSha256: {msi_x64_sha.upper()}
    ProductCode: '{x64_pc}'
  - Architecture: arm64
    InstallerUrl: https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-aarch64.msi
    InstallerSha256: {msi_arm64_sha.upper()}
    ProductCode: '{arm_pc}'
ManifestType: installer
ManifestVersion: 1.10.0
"""
    inst_file.write_text(inst_content, encoding="utf-8")


def update_flatpak_manifest(root: Path, ver: str, commit: str) -> None:
    # The development manifest builds this checkout with its own Cargo.lock.
    # Published manifests must pin the exact tree used to generate cargo-sources.
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("Expected a full Git commit for Flatpak")
    yml = root / "packaging/linux/flatpak/cd.cc.kosh.Kosh.yml"
    txt = yml.read_text(encoding="utf-8")
    source = f"""      - type: git
        url: https://github.com/koshdb/kosh.git
        tag: v{ver}
        commit: '{commit}'"""
    txt = replace_or_fail(
        txt,
        r"^      - type: (?:dir\n        path: \.\./\.\./\.\.|git\n        url: https://github\.com/koshdb/kosh\.git\n        tag: v\S+\n        commit: '[0-9a-f]{40}')$",
        source,
        "flatpak source",
    )
    yml.write_text(txt, encoding="utf-8")


def update_aur_packages(root: Path, ver: str, src_sha: str, deb_x64_sha: str, deb_arm64_sha: str) -> None:
    src_pkgbuild = root / "packaging/linux/arch/PKGBUILD"
    stxt = src_pkgbuild.read_text(encoding="utf-8")
    stxt = replace_or_fail(stxt, r"^pkgver=.*$", f"pkgver={ver}", "aur src pkgver")
    stxt = replace_or_fail(stxt, r"^sha256sums=\('[^']+'\)$", f"sha256sums=('{src_sha}')", "aur src sha256")
    # The last published 0.5.x tarball predates the bundled feature.
    build = "  cargo build --frozen --release -p desktop-application"
    if tuple(map(int, ver.split(".")[:2])) >= (0, 6):
        build += " --features bundled"
    stxt = replace_or_fail(stxt, r"^  cargo build .+$", build, "aur build command")
    src_pkgbuild.write_text(stxt, encoding="utf-8")

    srcinfo = f"""pkgbase = kosh
\tpkgdesc = Native GPU-accelerated multi-database IDE built with Rust and GPUI
\tpkgver = {ver}
\tpkgrel = 1
\turl = https://kosh.cc.cd
\tarch = x86_64
\tarch = aarch64
\tlicense = Apache-2.0
\tmakedepends = cargo
\tmakedepends = rust
\tmakedepends = cmake
\tmakedepends = pkgconf
\tmakedepends = clang
\tdepends = fontconfig
\tdepends = freetype2
\tdepends = libx11
\tdepends = libxcb
\tdepends = libxkbcommon
\tdepends = libxkbcommon-x11
\tdepends = vulkan-icd-loader
\tdepends = wayland
\tdepends = openssl
\tsource = Kosh-{ver}-source.tar.gz::https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-source.tar.gz
\tsha256sums = {src_sha}

pkgname = kosh
"""
    (root / "packaging/linux/arch/.SRCINFO").write_text(srcinfo, encoding="utf-8")

    bin_pkgbuild = root / "packaging/linux/arch/kosh-bin/PKGBUILD"
    btxt = bin_pkgbuild.read_text(encoding="utf-8")
    btxt = replace_or_fail(btxt, r"^pkgver=.*$", f"pkgver={ver}", "aur bin pkgver")
    btxt = replace_or_fail(btxt, r"^sha256sums_x86_64=\('[^']+'\)$", f"sha256sums_x86_64=('{deb_x64_sha}')", "aur bin x64 sha256")
    btxt = replace_or_fail(btxt, r"^sha256sums_aarch64=\('[^']+'\)$", f"sha256sums_aarch64=('{deb_arm64_sha}')", "aur bin arm64 sha256")
    bin_pkgbuild.write_text(btxt, encoding="utf-8")

    bin_srcinfo = f"""pkgbase = kosh-bin
\tpkgdesc = Native GPU-accelerated multi-database IDE built with Rust and GPUI
\tpkgver = {ver}
\tpkgrel = 1
\turl = https://kosh.cc.cd
\tarch = x86_64
\tarch = aarch64
\tlicense = Apache-2.0
\tdepends = fontconfig
\tdepends = freetype2
\tdepends = libx11
\tdepends = libxcb
\tdepends = libxkbcommon
\tdepends = libxkbcommon-x11
\tdepends = vulkan-icd-loader
\tdepends = wayland
\tprovides = kosh
\tconflicts = kosh
\tsource_x86_64 = https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-amd64.deb
\tsha256sums_x86_64 = {deb_x64_sha}
\tsource_aarch64 = https://github.com/koshdb/kosh/releases/download/v{ver}/Kosh-{ver}-arm64.deb
\tsha256sums_aarch64 = {deb_arm64_sha}

pkgname = kosh-bin
"""
    (root / "packaging/linux/arch/kosh-bin/.SRCINFO").write_text(bin_srcinfo, encoding="utf-8")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--version", required=True)
    ap.add_argument("--checksums", type=Path, required=True)
    ap.add_argument("--commit", required=True)
    ap.add_argument("--x64-product-code", default=None)
    ap.add_argument("--arm64-product-code", default=None)
    ap.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    args = ap.parse_args()

    ver = args.version.lstrip("v")
    sums = parse_sha256sums(args.checksums)
    dmg = sums[f"Kosh-{ver}-universal.dmg"]
    win_zip_x64 = sums[f"Kosh-{ver}-x86_64-windows.zip"]
    win_zip_arm64 = sums[f"Kosh-{ver}-aarch64-windows.zip"]
    msi_x64 = sums[f"Kosh-{ver}-x86_64.msi"]
    msi_arm64 = sums[f"Kosh-{ver}-aarch64.msi"]
    src_tgz = sums[f"Kosh-{ver}-source.tar.gz"]
    deb_x64 = sums[f"Kosh-{ver}-amd64.deb"]
    deb_arm64 = sums[f"Kosh-{ver}-arm64.deb"]

    update_homebrew_cask(args.root, ver, dmg)
    update_scoop_manifest(args.root, ver, win_zip_x64, win_zip_arm64)
    update_chocolatey_files(args.root, ver, msi_x64)
    update_winget_manifests(args.root, ver, msi_x64, msi_arm64, args.x64_product_code, args.arm64_product_code)
    update_flatpak_manifest(args.root, ver, args.commit)
    update_aur_packages(args.root, ver, src_tgz, deb_x64, deb_arm64)
    print(f"Synchronized all registry manifests for Kosh v{ver}.")


if __name__ == "__main__":
    main()
