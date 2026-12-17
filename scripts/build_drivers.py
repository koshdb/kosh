"""Build one executable per driver family, plus the index pinned by the desktop build."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tomllib

FAMILIES = {
    "sqlite": "driver-sqlite",
    "postgresql": "driver-postgres",
    "libsql": "driver-libsql,driver-sqlite",
    "duckdb": "driver-duckdb",
    "mongodb": "driver-mongodb",
    "redis": "driver-redis",
    "clickhouse": "driver-clickhouse",
    "sqlserver": "driver-mssql",
}


def package_version():
    return tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target")
    parser.add_argument("--only", choices=FAMILIES, nargs="+")
    args = parser.parse_args()
    native = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
    target = args.target or native
    out = Path("dist/drivers")
    out.mkdir(parents=True, exist_ok=True)
    entries = {}
    version = package_version()
    suffix = ".exe" if "windows" in target else ""
    for name in args.only or FAMILIES:
        flags = ["--target", target] if args.target else []
        subprocess.run(["cargo", "build", "--locked", "--release", "-p", "database-drivers",
                        "--bin", "kosh-driver", "--no-default-features", "--features", FAMILIES[name],
                        *flags], check=True)
        asset = out / f"kosh-driver-{name}-{version}-{target}{suffix}"
        shutil.copy2(Path("target") / (args.target or "") / "release" / f"kosh-driver{suffix}", asset)
        with asset.open("rb") as driver:
            digest = hashlib.file_digest(driver, "sha256").hexdigest()
        entries[name] = {"sha256": digest, "bytes": asset.stat().st_size, "asset": asset.name}
    (out / f"kosh-drivers-{version}-{target}.json").write_text(json.dumps(entries, indent=2) + "\n")


if __name__ == "__main__":
    main()
