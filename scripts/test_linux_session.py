"""Exercise a packaged desktop with real SQLite processes on a private X display."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import uuid

LIMIT = 150_000_000


def fixture(home, driver, version, isolated):
    config = home / "config/kosh"
    package = config / "drivers" / version / driver.name
    package.parent.mkdir(parents=True)
    shutil.copy2(driver, package)
    profiles = [
        dict(id=str(uuid.uuid4()), name=f"fixture-{i}", engine={"kind": "Sqlite"},
             host="127.0.0.1", port=None, database=":memory:", username="",
             file_path=None, uri=None, tls_mode="Disable", read_only=False,
             environment="Local", max_rows_per_page=150, query_timeout_secs=20,
             folder=None, options={"seed_sample": "true"})
        for i in range(3)
    ]
    if isolated:
        for profile in profiles:
            profile["options"]["sqlite_isolated"] = "true"
    tabs = []
    for i in range(12):
        profile = profiles[i % 3]
        sql = f"SELECT {i + 1} AS result;"
        tabs.append(dict(id=str(uuid.uuid4()), connection_id=profile["id"],
                         title=f"Sales {i}.sql", engine=profile["engine"],
                         sql=sql, saved_snapshot=sql))
    for name, data in {
        "preferences": {"auto_check_updates": False},
        "connections": profiles,
        "console_tabs": {"tabs": tabs, "active_idx": 0},
    }.items():
        (config / f"{name}.json").write_text(json.dumps(data))
    return config, package


def memory(pid):
    lines = Path(f"/proc/{pid}/status").read_text().splitlines()
    return {key: int(value.split()[0]) * 1024 for line in lines
            for key, _, value in [line.partition(":")] if key in ("VmHWM", "VmRSS")}


def children(pid):
    # Some kernels omit the per-thread children file.
    result = set()
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                parent = (entry / "stat").read_text().rsplit(")", 1)[1].split()[1]
            except (FileNotFoundError, ProcessLookupError):
                continue
            if parent == str(pid):
                result.add(int(entry.name))
    return result


def exercise(app, config, package, display, isolated):
    peak = 0
    drivers = set()

    def sample():
        nonlocal peak
        if app.poll() is not None:
            raise RuntimeError(f"Desktop exited with {app.returncode}")
        desktop = memory(app.pid)
        pids = children(app.pid)
        total = desktop["VmRSS"] + sum(memory(pid)["VmRSS"] for pid in pids)
        peak = max(peak, desktop["VmHWM"], total)
        return pids

    def wait_for(condition, message):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            sample()
            if condition():
                return
            time.sleep(0.05)
        raise RuntimeError(message)

    def xdo(*args):
        return subprocess.run(["xdotool", *args], env=display, timeout=10, check=True,
                              capture_output=True, text=True).stdout.strip()

    window = xdo("search", "--sync", "--onlyvisible", "--name", "^Kosh$").splitlines()[0]
    xdo("windowfocus", "--sync", window)
    time.sleep(1)
    history = config / "history.json"

    def queries():
        try:
            return json.loads(history.read_text())
        except FileNotFoundError:
            return []

    if sample() or queries():
        raise RuntimeError("Restoring tabs started a driver or ran SQL")
    print(f"Restored 12 tabs offline, desktop high-water mark {peak} bytes")
    for index in range(4):
        if index:
            time.sleep(0.25)
            xdo("key", "--clearmodifiers", "ctrl+1")
            xdo("key", "--clearmodifiers", "ctrl+Tab")
            time.sleep(0.25)
        xdo("key", "--clearmodifiers", "ctrl+Return")
        wait_for(lambda: len(queries()) > index, f"Query {index + 1} did not complete")
        entries = queries()
        latest = entries[0]
        if not (len(entries) == index + 1 and latest["ok"] and latest["rows"] == 1
                and latest["connection_name"] == f"fixture-{index % 3}"
                and latest["sql"].rstrip(";") == f"SELECT {index + 1} AS result"):
            raise RuntimeError(f"Unexpected query or connection in tab {index + 1}")
        pids = sample()
        expected = min(index + 1, 3) if isolated else 1
        if not drivers <= pids or len(pids) != expected:
            raise RuntimeError("Unexpected driver count or replacement")
        for pid in pids:
            if not Path(f"/proc/{pid}/exe").samefile(package):
                raise RuntimeError("Unexpected child executable")
        drivers = pids

    # Keep the results visible with focus back in the editor while idle.
    def cpu_ticks():
        return sum(sum(map(int, Path(f"/proc/{p}/stat").read_text().rsplit(")", 1)[1]
                           .split()[11:13])) for p in drivers | {app.pid})

    xdo("key", "--clearmodifiers", "ctrl+1")
    time.sleep(2)
    started = time.monotonic()
    initial = cpu_ticks()
    while time.monotonic() - started < 5:
        if sample() != drivers:
            raise RuntimeError("Driver processes changed while idle")
        time.sleep(0.05)
    cpu = 100 * (cpu_ticks() - initial) / os.sysconf("SC_CLK_TCK") / (time.monotonic() - started)
    print(f"Four queries, three sessions, {len(drivers)} stable driver processes, idle CPU {cpu:.2f}%, "
          f"peak sampled combined RSS or desktop high-water mark {peak} bytes")
    return peak


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("driver", type=Path)
    parser.add_argument("version")
    parser.add_argument("--require-budget", action="store_true")
    args = parser.parse_args()
    # Exercise both a fresh dock and a real restored layout. The very first
    # shortcut must work without a click or a focus-changing command.
    layout = run_session(args, False)
    run_session(args, True, layout)


def run_session(args, isolated, layout=None):
    with tempfile.TemporaryDirectory(prefix="kosh-session-") as directory:
        home = Path(directory)
        config, package = fixture(home, args.driver, args.version, isolated)
        dock = config / "workspace_layout.json"
        if layout is not None:
            dock.write_bytes(layout)
        runtime = home / "run"
        runtime.mkdir(mode=0o700)
        env = dict(os.environ, HOME=directory, XDG_CONFIG_HOME=str(config.parent),
                   XDG_CACHE_HOME=str(home / "cache"), XDG_DATA_HOME=str(home / "data"),
                   XDG_RUNTIME_DIR=str(runtime))
        for key in ("KOSH_RENDERER", "LIBGL_ALWAYS_SOFTWARE", "WAYLAND_DISPLAY"):
            env.pop(key, None)
        # Never send simulated keys to an existing display.
        with subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "1440x900x24",
                               "-nolisten", "tcp"], stdout=subprocess.PIPE, text=True) as x:
            try:
                env["DISPLAY"] = f":{int(x.stdout.readline())}"
                with subprocess.Popen([args.desktop.resolve()], env=env) as app:
                    try:
                        peak = exercise(app, config, package, env, isolated)
                    finally:
                        app.terminate()
            finally:
                x.terminate()
        if peak >= LIMIT:
            if args.require_budget:
                raise SystemExit("Desktop and drivers exceeded the 150 MB memory budget")
            print("::warning::Desktop and drivers exceeded the 150 MB memory budget")
        return dock.read_bytes()


if __name__ == "__main__":
    main()
