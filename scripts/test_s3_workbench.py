"""Exercise the packaged Files panel against a private, read-only S3 fixture."""

import argparse
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.parse
import uuid


class Bucket(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        params = urllib.parse.parse_qs(url.query)
        if url.path.rstrip("/") == "/demo":
            prefix = params["prefix"][0]
            marker = params.get("continuation-token", [""])[0]
            delimiter = params.get("delimiter", [""])[0]
            if prefix == "reports/" and not marker:
                body = ("<IsTruncated>true</IsTruncated>"
                        "<CommonPrefixes><Prefix>reports/lab/</Prefix></CommonPrefixes>"
                        "<NextContinuationToken>next+==</NextContinuationToken>")
            else:
                body = "<IsTruncated>false</IsTruncated>" + "".join(
                    f"<Contents><Key>{prefix}{name}</Key><Size>{len(data)}</Size>"
                    "<ETag>&quot;v1&quot;</ETag></Contents>"
                    for name, data in self.server.objects.items()
                )
            data = f'<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">{body}</ListBucketResult>'.encode()
            event = (prefix, delimiter, marker)
            self.send_response(200)
        else:
            name = url.path.removeprefix("/demo/reports/lab/")
            data = self.server.objects[name]
            if self.headers["If-Match"] != '"v1"' or self.headers["Range"] != f"bytes=0-{len(data)-1}":
                self.send_error(412)
                return
            event = (name,)
            self.send_response(206)
            self.send_header("ETag", '"v1"')
            self.send_header("Content-Range", f"bytes 0-{len(data)-1}/{len(data)}")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        self.server.requests.append((self.client_address[1], event))


def exercise(app, config, env, bucket):
    def xdo(*args):
        return subprocess.check_output(["xdotool", *args], env=env, text=True, timeout=20).strip()

    def wait_for(condition, description):
        until = time.monotonic() + 12
        while time.monotonic() < until:
            if app.poll() is not None:
                raise RuntimeError(f"Desktop exited with {app.returncode}")
            if condition():
                return
            time.sleep(0.05)
        raise RuntimeError(f"Timed out waiting for {description}, got {bucket.requests}")

    def press(key):
        xdo("key", "--clearmodifiers", key)
        time.sleep(0.35)

    expected = []

    def expect(*events):
        expected.extend(events)
        wait_for(lambda: len(bucket.requests) >= len(expected), events)
        assert [event for _, event in bucket.requests] == expected
        assert len({port for port, _ in bucket.requests}) == 1, "S3 socket changed"
        time.sleep(0.3)

    window = xdo("search", "--sync", "--onlyvisible", "--name", "^Kosh$").splitlines()[0]
    xdo("windowfocus", "--sync", window)
    time.sleep(1)
    assert not bucket.requests, "Restoring a tab accessed S3"
    root = ("reports/", "/", "")
    press("ctrl+5")
    expect(("reports/", "", ""), root)
    press("Return")
    expect(("reports/lab/", "/", ""))
    press("Return")
    expect(("notes.txt",))
    # Round-trip selection through the app clipboard on this private display.
    for key in ("ctrl+a", "ctrl+c", "Escape", "ctrl+1", "ctrl+a", "ctrl+v"):
        press(key)
    tabs = config / "console_tabs.json"
    wait_for(lambda: json.loads(tabs.read_bytes())["tabs"][0]["sql"] == bucket.objects["notes.txt"].decode(),
             "copied UTF-8 preview")
    for key in ("ctrl+5", "Down", "Return"):
        press(key)
    expect(("chart.png",))
    press("Escape")
    press("BackSpace")
    expect(root)
    press("Next")
    expect(("reports/", "/", "next+=="))
    press("Prior")
    expect(root)
    press("ctrl+Return")
    assert not (config / "history.json").exists() or not json.loads((config / "history.json").read_bytes())
    expect()
    print("S3 folders, UTF-8 selection, image range and paging shared one connection")


def run(args, bucket, home):
    config = home / "config/kosh"
    drivers = config / "drivers" / args.version
    drivers.mkdir(parents=True)
    shutil.copy2(args.driver, drivers / args.driver.name)
    profile = dict(id=str(uuid.uuid4()), name="Fixture", engine={"kind": "S3"},
                   host="127.0.0.1", port=bucket.server_port, database="demo", username="",
                   tls_mode="Disable", read_only=True, environment="Local", max_rows_per_page=150,
                   query_timeout_secs=20, options={"region": "us-east-1", "prefix": "reports/"})
    tab = dict(id=str(uuid.uuid4()), connection_id=profile["id"], engine=profile["engine"],
               title="Bucket", sql="LIST", saved_snapshot="LIST")
    (config / "connections.json").write_text(json.dumps([profile]))
    (config / "preferences.json").write_text(json.dumps({"auto_check_updates": False}))
    (config / "console_tabs.json").write_text(json.dumps({"tabs": [tab], "active_idx": 0}))
    (home / "run").mkdir(mode=0o700)
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(config.parent),
               XDG_DATA_HOME=str(home / "data"), XDG_CACHE_HOME=str(home / "cache"),
               XDG_RUNTIME_DIR=str(home / "run"), DBUS_SESSION_BUS_ADDRESS="unix:path=/dev/null")
    env.pop("WAYLAND_DISPLAY", None)
    with subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", "980x600x24",
                           "-nolisten", "tcp"], stdout=subprocess.PIPE, text=True) as display:
        try:
            env["DISPLAY"] = f":{int(display.stdout.readline())}"
            with subprocess.Popen([args.desktop.resolve()], env=env) as app:
                try:
                    exercise(app, config, env, bucket)
                finally:
                    app.terminate()
        finally:
            display.terminate()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("driver", type=Path)
    parser.add_argument("version")
    args = parser.parse_args()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Bucket) as bucket:
        bucket.requests = []
        bucket.objects = {"notes.txt": "Summary for 東京".encode(),
                          "chart.png": Path("packaging/assets/kosh-256.png").read_bytes()}
        threading.Thread(target=bucket.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory(prefix="kosh-bucket-") as home:
                run(args, bucket, Path(home))
        finally:
            bucket.shutdown()


if __name__ == "__main__":
    main()
