"""Run the opt-in native session example in a disposable home and check its RSS."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

LIMIT = 150_000_000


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
    if combined >= LIMIT:
        if require_budget:
            raise SystemExit("Desktop and drivers exceeded the 150 MB memory budget")
        print("::warning::Desktop and drivers exceeded the 150 MB memory budget")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("example", type=Path)
    parser.add_argument("--require-budget", action="store_true")
    args = parser.parse_args()
    for mode in ("built-in", "dedicated"):
        with tempfile.TemporaryDirectory(prefix="kosh-check-") as home:
            env = dict(os.environ, HOME=home, CFFIXED_USER_HOME=home, TMPDIR=home,
                       TMP=home, TEMP=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home)
            command = [str(args.example.resolve())]
            if mode == "dedicated":
                command.append("--isolated")
            result = subprocess.run(command, env=env, check=True,
                                    stdout=subprocess.PIPE, text=True, timeout=100)
            verify(result.stdout, args.require_budget, mode)


if __name__ == "__main__":
    main()
