#!/usr/bin/env python3
"""Exercise the installed stdio interface without creating a profile or running SQL."""
import json
import subprocess
import sys
from pathlib import Path


def check(binary: Path, version: str) -> None:
    messages = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25",
          "capabilities": {}, "clientInfo": {"name": "packaging", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/call", "params": {"name": "list_drivers"}},
        {"id": 3, "method": "tools/call", "params": {"name": "list_packages"}},
        {"id": 4, "method": "tools/call", "params": {"name": "execute_sql"}},
    ]
    request = "".join(json.dumps(dict(jsonrpc="2.0", **msg)) + "\n" for msg in messages)
    run = subprocess.run([str(binary.resolve()), "--stdio"], input=request, capture_output=True,
                         encoding="utf-8", check=True, timeout=30)
    replies = [json.loads(line) for line in run.stdout.splitlines()]
    if [reply["id"] for reply in replies] != [1, 2, 3, 4]:
        raise ValueError("Unexpected stdio session")
    init, engines, packages, query = (reply["result"] for reply in replies)
    if init["serverInfo"]["version"] != version:
        raise ValueError("Packaged application version mismatch")
    drivers = json.loads(engines["content"][0]["text"])
    if (len(drivers) != 12 or "Amazon S3" not in {d["name"] for d in drivers} or {d["name"] for d in drivers if d["included"]} != {"MySQL", "MariaDB"}
            or not all(d["included"] or d["package"] for d in drivers)):
        raise ValueError("Packaged executable is missing driver registrations")
    expected = json.loads(Path("packaging/registry/index.json").read_bytes())["entries"]
    if json.loads(packages["content"][0]["text"])["entries"] != expected[:25]:
        raise ValueError("Registry does not match the packaged executable")
    if not query.get("isError"):
        raise ValueError("Schema interface must reject SQL execution")
    print(f"{binary.name} {version} verified with {len(drivers)} engines and the pinned registry")


if __name__ == "__main__":
    check(Path(sys.argv[1]), sys.argv[2])
