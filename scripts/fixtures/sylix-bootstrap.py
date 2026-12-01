#!/usr/bin/env python3
"""Exercise missing-flock installation over loopback FTP/Telnet, including crash injection."""
import base64
from contextlib import contextmanager
import ftplib
import io
import json
import os
from pathlib import Path, PurePosixPath
import socket
import socketserver
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading


FLOCK = "/apps/qa-bootstrap/flock"
REG = "/var/lib/amr/@sylixos-middleware/flock@1.0.0"
INSTALLING = REG + ".installing"
DIRS = ("/", "/tmp", "/tmp/.amr", "/tmp/.amr/locks", "/var", "/var/lib", "/var/lib/amr", "/apps", "/apps/qa-bootstrap")
KILL_POINTS = ("staging", "publish", "registry", "flush-before", "flush-after")


class State:
    def __init__(self, uname_ready, kill_at, lose_registry_ack, expected):
        self.uname_ready = uname_ready
        self.kill_at = kill_at
        self.lose_registry_ack = lose_registry_ack
        self.expected = expected
        self.nodes = {path: (stat.S_IFDIR | 0o755, b"") for path in DIRS}
        self.commands = []
        self.rejected = []
        self.stored = []
        self.synced = False
        self.killed = False
        self.process = None
        self.guard = threading.RLock()

    def kill(self):
        with self.guard:
            if self.killed:
                return
            self.killed = True
            if self.process is not None and self.process.poll() is None:
                self.process.kill()

    def stored_payload(self, path):
        self.stored.append(path)
        if self.kill_at == "staging" and path in self.expected:
            self.kill()
        if self.kill_at == "publish" and set(self.expected) <= set(self.stored):
            self.kill()


def parent(path):
    return str(PurePosixPath(path).parent)


class Server(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True

    def handle_error(self, request, client_address):
        pass


class Ftp(socketserver.StreamRequestHandler):
    def handle(self):
        self.reply("220 SylixOS fixture")
        data = None
        source = None
        state = self.server.state
        try:
            while line := self.rfile.readline(8192):
                cmd, _, arg = line.decode(errors="replace").rstrip("\r\n").partition(" ")
                if cmd in ("USER", "PASS", "TYPE", "NOOP"):
                    self.reply({"USER": "331 Password", "PASS": "230 OK", "TYPE": "200 TYPE", "NOOP": "200 OK"}[cmd])
                elif cmd in ("PASV", "EPSV"):
                    if data:
                        data.close()
                    data = socket.create_server(("127.0.0.1", 0))
                    data.settimeout(4)
                    port = data.getsockname()[1]
                    self.reply(f"227 Entering Passive Mode (127,0,0,1,{port // 256},{port % 256})" if cmd == "PASV"
                               else f"229 Entering Extended Passive Mode (|||{port}|)")
                elif cmd in ("LIST", "STOR", "RETR") and data:
                    with state.guard:
                        valid = (cmd == "LIST" and arg in state.nodes and stat.S_ISDIR(state.nodes[arg][0])) or (
                            cmd == "STOR" and arg not in state.nodes and parent(arg) in state.nodes) or (
                            cmd == "RETR" and arg in state.nodes and stat.S_ISREG(state.nodes[arg][0]))
                        if not valid:
                            if cmd == "STOR":
                                state.rejected.append(arg)
                            self.reply("550 Not found")
                            continue
                        if cmd == "LIST":
                            payload = "".join(f"{stat.filemode(mode)} 1 qa qa {len(body)} Nov 30 00:00 {PurePosixPath(path).name}\r\n"
                                              for path, (mode, body) in state.nodes.items() if path != arg and parent(path) == arg).encode()
                        elif cmd == "RETR":
                            payload = state.nodes[arg][1]
                    self.reply("150 Opening data connection")
                    with data.accept()[0] as transfer:
                        transfer.settimeout(4)
                        if cmd == "STOR":
                            with transfer.makefile("rb") as stream:
                                body = stream.read(4 << 20)
                            with state.guard:
                                state.nodes[arg] = (stat.S_IFREG | 0o644, body)
                                state.commands.append((cmd, arg))
                                state.stored_payload(arg)
                        else:
                            transfer.sendall(payload)
                    data.close()
                    data = None
                    self.reply("226 Transfer complete")
                elif cmd == "QUIT":
                    self.reply("221 Bye")
                    break
                else:
                    with state.guard:
                        result = "550 Refused"
                        if cmd == "MKD" and arg not in state.nodes and parent(arg) in state.nodes:
                            state.nodes[arg] = (stat.S_IFDIR | 0o755, b"")
                            result = f'257 "{arg}"'
                        elif cmd == "SITE" and arg.startswith("CHMOD "):
                            _, mode, path = arg.split(" ", 2)
                            kind, body = state.nodes[path]
                            state.nodes[path] = (stat.S_IFMT(kind) | int(mode, 8), body)
                            result = "200 CHMOD"
                        elif cmd == "RNFR" and arg in state.nodes:
                            source = arg
                            result = "350 RNFR"
                        elif cmd == "RNTO" and source in state.nodes and arg not in state.nodes:
                            for old in [p for p in state.nodes if p == source or p.startswith(source + "/")]:
                                state.nodes[arg + old[len(source):]] = state.nodes.pop(old)
                            source = None
                            result = "250 Renamed"
                        elif cmd in ("RMD", "DELE") and arg in state.nodes and not any(p.startswith(arg + "/") for p in state.nodes):
                            del state.nodes[arg]
                            result = "250 Removed"
                        state.commands.append((cmd, arg))
                        if cmd == "RNTO" and arg == REG and result == "250 Renamed":
                            if state.kill_at == "registry":
                                state.kill()
                            if state.lose_registry_ack:
                                return
                        self.reply(result)
        finally:
            if data:
                data.close()

    def reply(self, text):
        try:
            self.wfile.write((text + "\r\n").encode())
        except OSError:
            pass


class Telnet(socketserver.StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"login:")
        assert self.rfile.readline(64).strip() == b"qa"
        self.wfile.write(b"Password:")
        assert self.rfile.readline(64).strip() == b"fixture"
        prompt = "[qa@fixture:/root]# "
        self.write(prompt)
        state = self.server.state
        status = 0
        kill_after_status = False
        while line := self.rfile.readline(4096):
            cmd = line.decode().strip()
            with state.guard:
                state.commands.append(("telnet", cmd))
                if cmd == "echo $?":
                    output = str(status)
                elif cmd == "sync":
                    if state.kill_at == "flush-before":
                        state.kill()
                        return
                    status, output = 0, ""
                    state.synced = True
                    kill_after_status = state.kill_at == "flush-after"
                elif cmd in ("flock -v", "flock --version"):
                    status, output = (0, "flock fixture") if FLOCK in state.nodes else (127, "not found")
                elif cmd in ("tar -v", "tar --version") or (cmd in ("uname -v", "uname --version") and not state.uname_ready):
                    status, output = 127, "not found"
                else:
                    status, output = 0, {
                        "uname -v": "3.9.0", "uname -i": "arm32", "uname -s": "SylixOS",
                        "fdentrys": "FD entries",
                    }[cmd]
            self.write(cmd + "\r\n" + (output + "\r\n" if output else "") + prompt)
            if kill_after_status and cmd == "echo $?":
                state.kill()
                return

    def write(self, text):
        try:
            self.wfile.write(text.encode())
        except OSError:
            pass


@contextmanager
def serve(handler, state):
    with Server(("127.0.0.1", 0), handler) as server:
        server.state = state
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server.server_address[1]
        finally:
            server.shutdown()
            thread.join()


def build_source(root, tar_member_order):
    tool = root / "@sylixos-middleware/flock@1.0.0"
    (tool / "apps/qa-bootstrap").mkdir(parents=True)
    expected = {FLOCK: b"fixture flock payload\n"}
    if tar_member_order:
        expected["/apps/qa-bootstrap/auxiliary"] = b"second member\n"
        selected = ["bundle.tar.gz"]
        with tarfile.open(tool / selected[0], "w:gz", format=tarfile.USTAR_FORMAT) as archive:
            for path, body in expected.items():
                entry = tarfile.TarInfo(path[1:])
                entry.size = len(body)
                entry.mode = 0o644
                archive.addfile(entry, io.BytesIO(body))
    else:
        selected = [FLOCK[1:]]
        (tool / FLOCK[1:]).write_bytes(expected[FLOCK])
    (tool / "apps/qa-bootstrap/wrong-arch").write_bytes(b"wrong architecture\n")
    (tool / "armory.json").write_text(json.dumps({"name": "@sylixos-middleware/flock", "version": "1.0.0", "installable": True,
        "platforms": [{"name": "SylixOS", "arch": "arm32", "files": ["apps/qa-bootstrap/wrong-arch"]},
                      {"name": "SylixOS", "arch": "arm64-generic", "files": selected}]}), encoding="utf-8")
    app = root / "@qa/app@1.0.0"
    app.mkdir(parents=True)
    (app / "armory.json").write_text(json.dumps({"name": "@qa/app", "version": "1.0.0", "installable": True,
        "platforms": [{"name": "SylixOS", "arch": "noarch", "files": []}]}), encoding="utf-8")
    return app, expected


def configure(root, app, ftp, telnet):
    conf = root / ".armory"
    conf.mkdir()
    cred = base64.b64encode(b"fixture").decode()
    url = f"remote://qa:{cred}@127.0.0.1?ftpPort={ftp}&telnetPort={telnet}"
    (conf / "config.json").write_text(json.dumps({"repo_use": "fixture", "repo": {"fixture": {"url": "http://127.0.0.1:9"}},
        "remote": {"fixture": {"url": url, "platform": "SylixOS"}}}), encoding="utf-8")
    return {"HOME": str(root), "USERPROFILE": str(root), "ARMORY_BOOTSTRAP_QA": str(app)}


def ftp_session(port):
    client = ftplib.FTP()
    client.connect("127.0.0.1", port, timeout=10)
    client.login("qa", "fixture")
    return client


def ftp_names(port, path):
    client = ftp_session(port)
    try:
        lines = []
        client.retrlines(f"LIST {path}", lines.append)
        return [line.rsplit(" ", 1)[-1] for line in lines if line]
    finally:
        client.quit()


def ftp_read(port, path):
    client = ftp_session(port)
    try:
        chunks = []
        client.retrbinary(f"RETR {path}", chunks.append)
        return b"".join(chunks)
    finally:
        client.quit()


def telnet_script(port, command):
    with socket.create_connection(("127.0.0.1", port), timeout=10) as connection:
        connection.settimeout(10)
        reader = connection.makefile("rb")

        def until(marker):
            data = b""
            while not data.endswith(marker):
                byte = reader.read(1)
                if not byte:
                    raise RuntimeError("Telnet fixture closed before prompt")
                data += byte
            return data

        until(b"login:")
        connection.sendall(b"qa\r\n")
        until(b"Password:")
        connection.sendall(b"fixture\r\n")
        until(b"# ")
        connection.sendall(command.encode() + b"\r\n")
        output = until(b"# ")
        connection.sendall(b"echo $?\r\n")
        status = until(b"# ")
        return output.decode(errors="replace"), status.decode(errors="replace")


def registry_manifest(state):
    raw = state.nodes[REG + "/amr.json"][1]
    manifest = json.loads(raw)
    assert manifest["version"] == "1.0.0"
    assert list(manifest)[:5] == ["namespace", "name", "version", "scripts", "files"]
    assert raw == json.dumps(manifest, ensure_ascii=False, indent=4).encode("utf-8")
    return manifest


def verify_installed(state, expected, ftp, telnet):
    assert {path: state.nodes[path][1] for path in expected} == expected
    assert "/apps/qa-bootstrap/wrong-arch" not in state.nodes
    manifest = registry_manifest(state)
    assert manifest["files"] == list(expected)
    assert state.nodes[REG + "/uninst.sh"][1] == "\n".join(f'rm -f "{path}"' for path in expected).encode("ascii")
    assert [path for command, path in state.commands if command == "STOR" and path in expected] == list(expected)
    assert state.synced and ("telnet", "sync") in state.commands
    namespace = parent(REG)
    for path in (namespace, REG):
        assert stat.S_IMODE(state.nodes[path][0]) == 0o755
    manifest_upload = state.commands.index(("STOR", INSTALLING + "/amr.json"))
    assert state.commands.index(("MKD", namespace)) < state.commands.index(("MKD", INSTALLING)) < manifest_upload
    assert not any(path.endswith((".installing", ".upgrading", ".old", ".new")) for path in state.nodes)
    assert any(path.startswith("/tmp/.amr/@") for path in state.nodes)
    assert ftp_names(ftp, "/var/lib/amr") == ["@sylixos-middleware"]
    assert sorted(ftp_names(ftp, "/apps/qa-bootstrap")) == sorted(PurePosixPath(path).name for path in expected)
    assert "flock fixture" in telnet_script(telnet, "flock -v")[0]


def verify_killed(state, kill_at, expected, ftp, telnet):
    assert state.killed
    assert state.stored
    names = ftp_names(ftp, "/apps/qa-bootstrap")
    for path in expected:
        if path in state.stored:
            assert PurePosixPath(path).name in names
    if kill_at in ("staging", "publish"):
        assert REG not in state.nodes and INSTALLING not in state.nodes
        assert not state.synced
        if kill_at == "publish":
            assert set(expected) <= set(state.stored)
        assert "flock fixture" in telnet_script(telnet, "flock -v")[0]
    else:
        assert REG + "/amr.json" in state.nodes and INSTALLING not in state.nodes
        assert registry_manifest(state)["files"] == list(expected)
        assert ftp_read(ftp, REG + "/amr.json") == state.nodes[REG + "/amr.json"][1]
        assert state.synced == (kill_at == "flush-after")
        assert any(path.startswith("/tmp/.amr/@") for path in state.nodes)


def diagnose(state, output):
    rejected = "\n".join(f"  STOR {path} -> 550 (missing parent {parent(path)})" for path in state.rejected)
    summary = json.dumps({"synced": state.synced, "stored": state.stored,
                          "paths": sorted(path for path in state.nodes if not path.startswith("/tmp/.amr/@")),
                          "tail": state.commands[-12:]}, ensure_ascii=False, indent=2)
    return (f"native bootstrap did not complete.\n{output[-2000:]}\n"
            f"rejected writes:\n{rejected}\nstate:\n{summary}")


def run(executable, uname_ready, kill_at, tar_member_order, lose_registry_ack):
    if kill_at and kill_at not in KILL_POINTS:
        raise SystemExit(f"unknown kill point: {kill_at}")
    if kill_at and lose_registry_ack:
        raise SystemExit("--kill-at and --lose-registry-ack are separate runs")
    with tempfile.TemporaryDirectory(prefix="armory-bootstrap-") as temp:
        app, expected = build_source(Path(temp), tar_member_order)
        state = State(uname_ready, kill_at, lose_registry_ack, expected)
        with serve(Ftp, state) as ftp, serve(Telnet, state) as telnet:
            env = {**os.environ, **configure(Path(temp), app, ftp, telnet)}
            env["ARMORY_QA_LOSE_REGISTRY_ACK"] = "1" if lose_registry_ack else "0"
            command = [str(executable), "--exact", "commands::deployment::bootstrap::tests::loopback_bootstrap_installs_missing_flock",
                       "--ignored", "--nocapture"]
            state.process = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                             text=True, encoding="utf-8", errors="replace")
            try:
                output, _ = state.process.communicate(timeout=80)
            except subprocess.TimeoutExpired:
                state.process.kill()
                output, _ = state.process.communicate()
                raise SystemExit(f"native bootstrap timed out.\n{output[-2000:]}")
            if kill_at:
                verify_killed(state, kill_at, expected, ftp, telnet)
                print(f"PASS: killed at {kill_at}; a fresh FTP/Telnet session observed the surviving payload and registry state")
                return
            if state.process.returncode:
                raise SystemExit(diagnose(state, output))
            if lose_registry_ack:
                assert REG + "/amr.json" in state.nodes and INSTALLING not in state.nodes
                assert registry_manifest(state)["files"] == list(expected)
                assert ftp_read(ftp, REG + "/amr.json") == state.nodes[REG + "/amr.json"][1]
                assert {path: ftp_read(ftp, path) for path in expected} == expected
                assert state.commands.count(("RNTO", REG)) == 1
                assert not state.synced
                assert any(path.startswith("/tmp/.amr/@") for path in state.nodes)
                print("PASS: registry rename landed without receipt; payload and registry remain, no retry or flush")
                return
            verify_installed(state, expected, ftp, telnet)
            if tar_member_order:
                print("PASS: device payload writes, registration list and uninstall lines preserve TAR member order", list(expected))
            print("PASS: missing flock confirmed, published, registered, flushed and independently reopened")


if __name__ == "__main__":
    rest = []
    kill_at = None
    arguments = sys.argv[2:]
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--kill-at":
            if index + 1 >= len(arguments):
                raise SystemExit("--kill-at requires a value")
            kill_at = arguments[index + 1]
            index += 2
            continue
        if argument.startswith("--kill-at="):
            kill_at = argument.split("=", 1)[1]
        else:
            rest.append(argument)
        index += 1
    known = {"--uname-ready", "--tar-member-order", "--lose-registry-ack"}
    if len(sys.argv) < 2 or set(rest) - known:
        raise SystemExit("usage: sylix-bootstrap.py NATIVE_TEST_EXE "
                         "[--uname-ready] [--tar-member-order] [--lose-registry-ack] "
                         "[--kill-at staging|publish|registry|flush-before|flush-after]")
    run(Path(sys.argv[1]).resolve(strict=True), uname_ready="--uname-ready" in rest, kill_at=kill_at,
        tar_member_order="--tar-member-order" in rest, lose_registry_ack="--lose-registry-ack" in rest)
