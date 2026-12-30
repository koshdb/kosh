"""Exercise release downloads on loopback without publishing any driver assets."""

from collections import Counter
import http.server
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import tempfile
import threading

from verify_release import families_for


def certificate(folder):
    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=folder, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-x509", "-days", "1",
            "-subj", "/CN=Local fixture", "-addext", "basicConstraints=critical,CA:TRUE",
            "-keyout", "ca.key", "-out", "ca.crt")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=127.0.0.1",
            "-keyout", "server.key", "-out", "server.csr")
    (folder / "leaf.txt").write_text(
        "basicConstraints=CA:FALSE\nsubjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n")
    openssl("x509", "-req", "-in", "server.csr", "-CA", "ca.crt", "-CAkey", "ca.key",
            "-CAcreateserial", "-days", "1", "-extfile", "leaf.txt", "-out", "server.crt")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "server.crt", folder / "server.key")
    return context


def main():
    drivers = Path(os.environ["KOSH_DRIVER_DIR"]).resolve()
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "desktop-application")
    target = next(line.split(": ", 1)[1] for line in subprocess.check_output(
        ["rustc", "-vV"], text=True).splitlines() if line.startswith("host: "))
    index = json.loads((drivers / f"kosh-drivers-{version}-{target}.json").read_bytes())
    assets = {entry["asset"] for entry in index.values()}
    families = families_for(version)
    expected_assets = {f"kosh-driver-{family}-{version}-{target}" for family in families}
    if set(index) != families or assets != expected_assets:
        raise ValueError("Invalid fixture driver index")
    mysql = index["mysql"]["asset"]
    prefix = f"/koshdb/kosh/releases/download/v{version}/"
    requests = Counter()

    class Server(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            name = self.path.removeprefix(prefix)
            if self.path != prefix + name or name not in assets:
                self.send_error(404)
                return
            if self.headers.get("User-Agent") != f"Kosh/{version}":
                self.send_error(400)
                return
            requests[name] += 1
            attempt = requests[name] if name == mysql else 0
            if attempt == 1:
                self.send_error(503)
                return
            source = drivers / name
            size = source.stat().st_size
            if attempt == 2:
                size //= 3
            self.send_response(200)
            self.send_header("Content-Length", str(size))
            self.end_headers()
            with source.open("rb") as body:
                if attempt == 2:
                    self.wfile.write(body.read(size))
                    return
                if attempt == 3:
                    self.wfile.write(bytes([body.read(1)[0] ^ 1]))
                shutil.copyfileobj(body, self.wfile)

    with tempfile.TemporaryDirectory(prefix="kosh-delivery-") as folder:
        root = Path(folder)
        with http.server.HTTPServer(("127.0.0.1", 0), Server) as server:
            server.socket = certificate(root).wrap_socket(server.socket, server_side=True)
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                env = dict(os.environ, KOSH_TEST_CA=str(root / "ca.crt"),
                           KOSH_TEST_HTTPS_PORT=str(server.server_port))
                subprocess.run(["cargo", "test", "--release", "--locked", "-p",
                                "desktop-application", "packaged_marketplace", "--", "--ignored"],
                               env=env, check=True)
            finally:
                server.shutdown()
                worker.join()
    expected = Counter(assets)
    expected[mysql] += 3
    if requests != expected:
        raise ValueError(f"Unexpected requests: {requests}")
    print(f"{len(assets)} verified packages, three rejected responses and one shared MySQL/MariaDB download.")


if __name__ == "__main__":
    main()
