"""Run the opt-in native session example in a disposable home and check its RSS."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

SHARED_TARGET = 150_000_000
DEDICATED_LIMIT = 500_000_000


def check_budget(peak, require_budget, *, dedicated):
    # These thresholds apply to a measured test run, never to the desktop.
    if peak < SHARED_TARGET:
        return
    limit = DEDICATED_LIMIT if dedicated else SHARED_TARGET
    if require_budget and peak >= limit:
        raise SystemExit(f"Desktop and drivers reached the {limit // 1_000_000} MB memory budget")
    print(f"::warning::Desktop and drivers reached {peak / 1_000_000:.1f} MB "
          f"(150 MB target, {limit // 1_000_000} MB publication threshold)")


def verify(output, require_budget, mode="built-in"):
    matches = re.findall(r"^KOSH_SESSION offline=(\d+) combined=(\d+) samples=(\d+)$",
                         output, re.MULTILINE)
    if len(matches) != 1:
        raise ValueError("Missing or ambiguous native session result")
    offline, combined, samples = map(int, matches[0])
    if not 0 < offline <= combined or samples < 50:
        raise ValueError("Invalid native session measurements")
    print(f"12 tabs, 5 console queries, grid edits, 3 independent SQLite sessions ({mode}). {samples} samples. "
          f"Offline peak {offline} bytes, combined peak {combined} bytes.")
    check_budget(combined, require_budget, dedicated=mode == "dedicated")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("example", type=Path)
    parser.add_argument("--require-budget", action="store_true")
    parser.add_argument("--panels", action="store_true",
                        help="Exercise native panel windows with a pending grid edit")
    args = parser.parse_args()
    for mode in ("built-in", "dedicated"):
        with tempfile.TemporaryDirectory(prefix="kosh-check-") as home:
            env = dict(os.environ, HOME=home, CFFIXED_USER_HOME=home, TMPDIR=home,
                       TMP=home, TEMP=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home)
            command = [str(args.example.resolve())]
            if args.panels:
                command.append("--panels")
            if mode == "dedicated":
                command.append("--isolated")
            result = subprocess.run(command, env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=100,
                                    check=False)
            if result.returncode:
                raise SystemExit(f"Desktop session failed ({result.returncode})\n{result.stderr[-4000:]}")
            if args.panels:
                output = result.stdout + result.stderr
                for line in output.splitlines():
                    if "Failed to get screen resources" in line or "window not found" in line:
                        raise ValueError(f"Tried to refresh a closed panel window: {line[:300]}")
                if "four dock positions and staged edit verified." not in result.stdout:
                    raise ValueError("Panel window checks did not finish")
                print(f"Native panel windows and staged edit passed ({mode})")
            verify(result.stdout, args.require_budget, mode)


if __name__ == "__main__":
    main()
