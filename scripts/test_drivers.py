"""Validate the native package set and exercise each driver without a network."""
import hashlib
import json
from pathlib import Path
import subprocess
import uuid
from build_drivers import FAMILIES, package_version


def check(name, path):
    requests = []
    if name in ("sqlite", "duckdb", "libsql"):
        engine = {"sqlite": "Sqlite", "duckdb": "DuckDb", "libsql": "LibSql"}[name]
        profile = dict(id=str(uuid.uuid4()), name="sample", engine={"kind": engine},
                       host="", port=None, database=":memory:", username="", file_path=None,
                       uri=None, tls_mode="Disable", read_only=False, environment="Local",
                       max_rows_per_page=25, query_timeout_secs=10, folder=None, options={})
        requests.append({"method": "Connect", "params": {"profile": profile}})
        requests.append({"method": "ExecuteQuery", "params": {"query": "SELECT 42", "max_rows": 1}})
    requests.append({"method": "Ping"})
    requests.append({"method": "Disconnect"})
    raw = "".join(json.dumps(dict(id=i, **q)) + "\n" for i, q in enumerate(requests))
    process = subprocess.run([path], input=raw, capture_output=True, text=True, check=True, timeout=30)
    replies = [json.loads(line) for line in process.stdout.splitlines()]
    if [r["id"] for r in replies] != list(range(len(requests))):
        raise ValueError(f"{name}: malformed response sequence")
    if len(requests) == 4:
        if not all(r["ok"] for r in replies) or replies[1]["result"]["payload"]["grid"]["row_count"] != 1:
            raise ValueError(f"{name}: {replies}")
    elif any(r["ok"] or "Connect first" not in r["error"] for r in replies):
        raise ValueError(f"{name}: driver must reject operations before connect")
    print(f"{name} verified")


def main():
    target = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
    root = Path("dist/drivers")
    version = package_version()
    packages = json.loads((root / f"kosh-drivers-{version}-{target}.json").read_text())
    if set(packages) != set(FAMILIES):
        raise ValueError("Incomplete driver catalog")
    for name, entry in packages.items():
        suffix = ".exe" if "windows" in target else ""
        if entry["asset"] != f"kosh-driver-{name}-{version}-{target}{suffix}":
            raise ValueError(f"{name}: incorrect release asset")
        path = root / entry["asset"]
        with path.open("rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        if entry["bytes"] != path.stat().st_size or digest != entry["sha256"]:
            raise ValueError(f"{name}: driver digest or byte count mismatch")
        check(name, path.resolve())


if __name__ == "__main__":
    main()
