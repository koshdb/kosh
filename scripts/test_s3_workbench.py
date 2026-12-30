"""Exercise the packaged Files panel against a private, read-only S3 fixture."""

import argparse
import http.server
import io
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
import wave


def two_pages():
    # Distinct solid colors let the test inspect the actual rendered pages.
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 128 128] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 128 128] /Contents 6 0 R >>",
    ]
    for color in ("1 0 1", "0 1 0"):
        data = f"{color} rg 0 0 128 128 re f\n"
        objects.append(f"<< /Length {len(data)} >>\nstream\n{data}endstream")
    document = "%PDF-1.4\n"
    table = f"xref\n0 {len(objects) + 1}\n0000000000 65535 f \n"
    for index, obj in enumerate(objects, 1):
        table += f"{len(document):010} 00000 n \n"
        document += f"{index} 0 obj\n{obj}\nendobj\n"
    trailer = f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{len(document)}\n%%EOF\n"
    return (document + table + trailer).encode("ascii")


def silence():
    data = io.BytesIO()
    with wave.open(data, "wb") as audio:
        audio.setnchannels(1)
        audio.setsampwidth(2)
        audio.setframerate(16000)
        audio.writeframes(bytes(16000 * 2 * 6))
    return data.getvalue()


FRAME_WIDTH, FRAME_HEIGHT = 980, 600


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
    for key in ("1", "minus", "0", "Escape", "Down", "Return"):
        press(key)
    expect(("report.PDF",))

    def pixels(color):
        frame = Path(env["XDG_RUNTIME_DIR"]) / "Xvfb_screen0"
        # Xvfb stores its depth-24 framebuffer after the XWD metadata as
        # 32-bit pixels. Keep channel tests aligned and ignore the alpha byte.
        raw = memoryview(frame.read_bytes())[-4 * FRAME_WIDTH * FRAME_HEIGHT:]
        return sum((pixel & 0xFFFFFF) == color for pixel in raw.cast("I"))

    first, second = 0xFF00FF, 0x00FF00
    wait_for(lambda: pixels(first) > 8_000, "first PDF page")
    original = pixels(first)
    press("1")
    press("minus")
    wait_for(lambda: abs(pixels(first) - original) > 1_000, "zoomed PDF page")
    press("0")
    press("Next")
    wait_for(lambda: pixels(first) < 4_000 and pixels(second) > 8_000, "second PDF page")
    press("Prior")
    wait_for(lambda: pixels(first) > 8_000, "previous PDF page")
    press("Escape")
    expect()  # changing pages and zooming must not re-read the object
    if "silence.wav" in bucket.objects:
        press("Down")
        press("Return")
        expect(("silence.wav",))

        # Only the preview is sampled. The status bar contains live counters.
        # Keep the decoder, clock and controls in the test, even without
        # speakers. A headless host needs a clocked virtual audio sink.
        def region(left, top, right, bottom):
            raw = (Path(env["XDG_RUNTIME_DIR"]) / "Xvfb_screen0").read_bytes()
            data = memoryview(raw)[-4 * FRAME_WIDTH * FRAME_HEIGHT:]
            # Ignore X11's unused byte and slight text antialiasing variation.
            return bytes(value > 155 for y in range(top, bottom)
                         for value in data[4 * (y * FRAME_WIDTH + left):4 * (y * FRAME_WIDTH + right):4])

        def clock():
            return region(535, 235, 690, 345)

        def controls():
            return region(250, 540, 515, 570)

        def slider():
            return region(250, 500, 965, 540)

        def clock_visible():
            # The centered mm:ss display is narrower than the loading
            # message. Ignore blank frames while the decoder is starting.
            frame = clock()
            columns = [i % 155 for i, lit in enumerate(frame) if lit]
            return bool(columns) and 25 <= max(columns) - min(columns) <= 70

        wait_for(clock_visible, "initial audio clock")
        start, unmuted = clock(), controls()
        press("m")
        wait_for(lambda: controls() != unmuted, "visible mute change")
        muted = controls()
        press("space")
        wait_for(lambda: clock() != start and controls() != muted, "playing audio clock")
        playing = controls()
        press("space")
        wait_for(lambda: controls() != playing, "paused controls")
        time.sleep(0.4)
        paused, progress = clock(), slider()
        time.sleep(1.1)
        assert clock() == paused and slider() == progress, "Playback continued while paused"
        press("Home")
        wait_for(lambda: clock() == start and slider() != progress, "return to start")
        press("Escape")
        expect()
    press("BackSpace")
    expect(root)
    press("Next")
    expect(("reports/", "/", "next+=="))
    press("Prior")
    expect(root)
    press("ctrl+Return")
    assert not (config / "history.json").exists() or not json.loads((config / "history.json").read_bytes())
    expect()
    media = ", media playback" if "silence.wav" in bucket.objects else ""
    print(f"S3 folders, UTF-8 selection, image zoom, PDF preview{media} and paging shared one connection")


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
    with subprocess.Popen(["Xvfb", "-displayfd", "1", "-screen", "0", f"{FRAME_WIDTH}x{FRAME_HEIGHT}x24",
                           "-fbdir", str(home / "run"), "-nolisten", "tcp"], stdout=subprocess.PIPE, text=True) as display:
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
    parser.add_argument("--media", action="store_true", help="Also test the installed libmpv decoder")
    args = parser.parse_args()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Bucket) as bucket:
        bucket.requests = []
        bucket.objects = {"notes.txt": "Summary for 東京".encode(),
                          "chart.png": Path("packaging/assets/kosh-256.png").read_bytes(),
                          "report.PDF": two_pages()}
        if args.media:
            bucket.objects["silence.wav"] = silence()
        threading.Thread(target=bucket.serve_forever, daemon=True).start()
        try:
            with tempfile.TemporaryDirectory(prefix="kosh-bucket-") as home:
                run(args, bucket, Path(home))
        finally:
            bucket.shutdown()


if __name__ == "__main__":
    main()
