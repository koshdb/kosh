#!/usr/bin/env python3
"""Check the complete set of installer and driver artifacts before publication."""
from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path
from uuid import UUID
from zipfile import ZipFile

SERVICES = {"rabbitmq", "jenkins", "kubernetes"}
DRIVERS = SERVICES | {"clickhouse", "duckdb", "libsql", "mongodb", "postgresql", "redis", "mysql", "sqlserver", "s3"}
ARCHES = (("x86_64", "x64", "amd64"), ("aarch64", "arm64", "arm64"))
PLATFORMS = ("apple-darwin", "pc-windows-msvc", "unknown-linux-gnu")


def digest(path: Path) -> str:
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def families_for(version: str) -> set[str]:
    # Preserve the original indexes for rollback verification.
    if version == "0.6.3":
        return (DRIVERS - SERVICES - {"mysql"}) | {"sqlite"}
    if version == "0.6.4":
        return DRIVERS - SERVICES
    return DRIVERS


def verify(version: str, assets: Path, metadata: Path) -> None:
    expected = set()
    families = families_for(version)

    def require(name: str) -> Path:
        path = assets / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f"Missing or empty asset {name}")
        expected.add(name)
        return path

    prefix = f"Kosh-{version}-"
    for suffix in ("source.tar.gz", "source.zip", "universal.dmg", "universal.pkg",
                   "macos-universal.tar.gz", "x86_64-setup.exe"):
        require(prefix + suffix)

    products = set()
    for arch, win, deb in ARCHES:
        for suffix in (f"{arch}.AppImage", f"{arch}.rpm", f"{deb}.deb",
                       f"{arch}-windows.zip", f"{arch}.msix"):
            require(prefix + suffix)
        if version != "0.6.3":
            require(f"{prefix}{arch}.flatpak")
        msi = require(f"{prefix}{arch}.msi")
        info = json.loads((metadata / f"msi-metadata-{arch}.json").read_bytes())
        code = UUID(info["product_code"])
        if (not code.int or code in products or info["product_code"].upper() != f"{{{str(code).upper()}}}"
                or info["arch"] != win or info["file_arch"] != arch or info["msi"] != msi.name
                or info["sha256"] != digest(msi)):
            raise ValueError(f"Invalid installer metadata for {msi.name}")
        products.add(code)
        if win == "x64":
            with ZipFile(require(f"kosh.{version}.nupkg")) as package:
                script = package.read("tools/chocolateyinstall.ps1").decode("utf-8")
                if f"/download/v{version}/{msi.name}'" not in script or f"'{info['sha256']}'" not in script:
                    raise ValueError("Chocolatey package does not reference the staged MSI")

        for platform in PLATFORMS:
            target = f"{arch}-{platform}"
            ext = ".exe" if platform == "pc-windows-msvc" else ""
            if not ext:
                require(f"{prefix}{target}.tar.gz")
            index = require(f"kosh-drivers-{version}-{target}.json")
            entries = json.loads(index.read_bytes())
            if set(entries) != families:
                raise ValueError(f"Unexpected driver list in {index.name}")
            for family, entry in entries.items():
                driver = require(f"kosh-driver-{family}-{version}-{target}{ext}")
                if (entry["asset"] != driver.name or not 0 < driver.stat().st_size <= 64 * 1024 * 1024
                        or entry["bytes"] != driver.stat().st_size or entry["sha256"] != digest(driver)):
                    raise ValueError(f"Driver does not match its index: {driver.name}")

    extras = {item.name for item in assets.iterdir()} - expected
    if extras:
        raise ValueError(f"Unexpected release assets: {sorted(extras)}")
    print(f"Checked {len(expected)} assets, including {len(ARCHES)*len(PLATFORMS)*len(families)} native drivers")


if __name__ == "__main__":
    verify(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]))
