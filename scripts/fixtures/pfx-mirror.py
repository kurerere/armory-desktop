#!/usr/bin/env python3
"""Run one native PFX handshake test with a throwaway loopback mirror and CA."""
import http.server
import json
import os
from pathlib import Path
import secrets
import ssl
import subprocess
import sys
import tempfile
import threading


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        cert = self.connection.getpeercert()
        subject = dict(pair for names in cert.get("subject", ()) for pair in names).get("commonName") if cert else None
        status = 200 if self.path in ("/v1/config", "/v1/blob/download") and subject else 400
        self.send_response(status)
        self.end_headers()
        self.wfile.write((subject or "").encode("ascii"))

    def log_message(self, *args):
        pass


def run(public_key, test_exe):
    with tempfile.TemporaryDirectory(prefix="armory-pfx-mirror-") as scratch:
        work = Path(scratch)
        armory = work / ".armory"
        armory.mkdir()
        passphrase = secrets.token_hex(12)
        env = {**os.environ, "ARMORY_PFX_QA_SECRET": passphrase}

        def openssl(*args):
            result = subprocess.run([public_key, *args], cwd=work, env=env, capture_output=True)
            if result.returncode:
                raise RuntimeError(f"Generating isolated fixture certificate failed: {args[0]}")

        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=Armory fixture CA",
                "-days", "1", "-keyout", "ca.key", "-out", "ca.pem")
        for name, extensions in (("server", "extendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1\n"),
                                 ("first", "extendedKeyUsage=clientAuth\n"),
                                 ("second", "extendedKeyUsage=clientAuth\n")):
            (work / "extensions.cnf").write_text(extensions, encoding="ascii")
            openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN=Armory fixture {name}",
                    "-keyout", name + ".key", "-out", name + ".csr")
            openssl("x509", "-req", "-in", name + ".csr", "-CA", "ca.pem", "-CAkey", "ca.key",
                    "-CAcreateserial", "-days", "1", "-extfile", "extensions.cnf", "-out", name + ".pem")
        for name in ("first", "second"):
            openssl("pkcs12", "-export", "-inkey", f"{name}.key", "-in", f"{name}.pem", "-certfile", "ca.pem",
                    "-out", f".armory/{name}.pfx", "-passout", "env:ARMORY_PFX_QA_SECRET")

        with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            tls.load_cert_chain(work / "server.pem", work / "server.key")
            tls.load_verify_locations(work / "ca.pem")
            tls.verify_mode = ssl.CERT_REQUIRED
            server.socket = tls.wrap_socket(server.socket, server_side=True)
            origin = f"https://127.0.0.1:{server.server_port}"
            config = {"repo_use": "plain", "repo": {name: {"url": origin} for name in ("first", "second", "plain")},
                      "certs": [{"repo": name, "cert": f"{name}.pfx", "passphrase": passphrase} for name in ("first", "second")]}
            (armory / "config.json").write_text(json.dumps(config), encoding="utf-8")
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            try:
                test_env = {**os.environ, "ARMORY_PFX_QA_ROOT": str(work), "ARMORY_PFX_QA_ORIGIN": origin}
                subprocess.run([test_exe, "--exact", "commands::catalog::identity::tests::loopback_mtls",
                                "--ignored", "--nocapture"], env=test_env, check=True, timeout=30)
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: pfx-mirror.py OPENSSL NATIVE_TEST_EXE")
    run(Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve(strict=True))
