#!/usr/bin/env python3
"""Exercise the installed stdio interface without creating a profile or running SQL."""
import argparse
import json
import subprocess
from pathlib import Path


def verify_drivers(drivers, version):
    # The two wire-compatible pairs share an asset, not a connection.
    expected = {"sqlite", "mysql", "mariadb", "postgresql", "redis", "valkey",
                "clickhouse", "duckdb", "libsql", "mongodb", "sqlserver", "s3"}
    if len(drivers) != len(expected) or {d["id"] for d in drivers} != expected:
        raise ValueError("Packaged executable is missing driver registrations")
    included = {"mysql", "mariadb"} if version == "0.6.3" else {"sqlite"}
    for driver in drivers:
        builtin = driver["id"] in included
        downloadable = not builtin
        if driver["included"] is not builtin or driver["package"] is not downloadable:
            raise ValueError(f"Incorrect delivery mode for {driver['id']}")


def check(binary: Path, version: str, flatpak=False) -> None:
    messages = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25",
          "capabilities": {}, "clientInfo": {"name": "packaging", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/call", "params": {"name": "list_drivers"}},
        {"id": 3, "method": "tools/call", "params": {"name": "list_packages"}},
        {"id": 4, "method": "tools/call", "params": {"name": "execute_sql"}},
    ]
    request = "".join(json.dumps(dict(jsonrpc="2.0", **msg)) + "\n" for msg in messages)
    command = (["flatpak", "build", "--runtime", "--readonly", "--unshare=network",
                str(binary.resolve()), "/app/bin/kosh"] if flatpak else [str(binary.resolve())])
    run = subprocess.run([*command, "--stdio"], input=request, capture_output=True,
                         encoding="utf-8", check=True, timeout=30)
    replies = [json.loads(line) for line in run.stdout.splitlines()]
    if [reply["id"] for reply in replies] != [1, 2, 3, 4]:
        raise ValueError("Unexpected stdio session")
    init, engines, packages, query = (reply["result"] for reply in replies)
    if init["serverInfo"]["version"] != version:
        raise ValueError("Packaged application version mismatch")
    drivers = json.loads(engines["content"][0]["text"])
    verify_drivers(drivers, version)
    expected = json.loads(Path("packaging/registry/index.json").read_bytes())["entries"]
    if json.loads(packages["content"][0]["text"])["entries"] != expected[:25]:
        raise ValueError("Registry does not match the packaged executable")
    if not query.get("isError"):
        raise ValueError("Schema interface must reject SQL execution")
    print(f"{binary.name} {version} verified with {len(drivers)} engines and the pinned registry")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("version")
    parser.add_argument("--flatpak", action="store_true", help="Run inside a Flatpak build directory")
    check(**vars(parser.parse_args()))
