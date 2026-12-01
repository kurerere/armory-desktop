# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
# ─── How to run ───
# uv run scripts/fixtures/sylix-device.py QEMU_DIR BSP.elf sdcard.img RUST_TEST_EXE
# ARMORY_QA_SYLIX_USER and ARMORY_QA_SYLIX_PASSWORD belong to the disposable guest.
from __future__ import annotations

import argparse
import ftplib
import io
import ipaddress
import json
import os
import re
import secrets
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from collections import deque
from contextlib import closing, suppress
from pathlib import Path
from typing import BinaryIO

LOOPBACK = "127.0.0.1"
DEFAULT_GUEST = "192.168.76.10"
CASE = "commands::deployment::linux_qa::isolated_sylixos_device"
SHELL_CASE = "commands::device::telnet::tests::isolated_sylixos_hook_shell"


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind((LOOPBACK, 0))
        return int(sock.getsockname()[1])


class GuestNetwork:
    def __init__(self, reader: BinaryIO, writer: BinaryIO, guest: str) -> None:
        self.reader = reader
        self.writer = writer
        self.guest = guest
        self.lock = threading.Lock()
        if "QMP" not in json.loads(reader.readline()):
            raise RuntimeError("Expected private QEMU monitor")
        self.request("qmp_capabilities")

    def request(self, name: str, args: dict[str, str] | None = None) -> str:
        with self.lock:
            self.writer.write(json.dumps({"execute": name, "arguments": args or {}}).encode() + b"\n")
            self.writer.flush()
            while True:
                reply = json.loads(self.reader.readline())
                if "error" in reply:
                    raise RuntimeError("Private QEMU monitor refused the request")
                if "return" in reply:
                    return str(reply["return"])

    def port(self, local: int, guest: int | None) -> None:
        command = (f"hostfwd_remove net0 tcp:{LOOPBACK}:{local}" if guest is None else
                   f"hostfwd_add net0 tcp:{LOOPBACK}:{local}-{self.guest}:{guest}")
        result = self.request("human-monitor-command", {"command-line": command})
        if result.strip() and not (guest is None and "removed" in result.lower()):
            raise RuntimeError(f"QEMU port mapping failed: {result.strip()}")


def ftp_handler(network: GuestNetwork, port: int, trace: deque[str]) -> type[socketserver.StreamRequestHandler]:
    pasv_address = re.escape(network.guest.replace(".", ",").encode("ascii"))
    class Control(socketserver.StreamRequestHandler):
        def handle(self) -> None:
            with socket.create_connection((LOOPBACK, port), timeout=15) as upstream:
                upstream.settimeout(90)
                def commands() -> None:
                    try:
                        for command in self.rfile:
                            verb = command.split(maxsplit=1)[0].decode("ascii", errors="replace").strip()
                            trace.append(verb if verb in {"MKD", "PASV", "SIZE", "SITE", "LIST", "STOR", "RETR", "RNFR", "RNTO", "RMD", "DELE", "TYPE"} else "…")
                            upstream.sendall(command)
                    except (ConnectionError, TimeoutError):
                        return
                    finally:
                        with suppress(OSError):
                            upstream.shutdown(socket.SHUT_WR)
                pump = threading.Thread(target=commands, daemon=True)
                pump.start()
                mapped = None
                try:
                    with upstream.makefile("rb") as responses:
                        for line in responses:
                            if line[:3].isdigit():
                                trace.append(line[:3].decode("ascii"))
                            if line.startswith(b"227 "):
                                rule = re.search(rb"\(" + pasv_address + rb",(\d{1,3}),(\d{1,3})\)", line)
                                if not rule or max(map(int, rule.groups())) > 255:
                                    raise RuntimeError("PASV does not name the private guest")
                                hi, lo = map(int, rule.groups())
                                remote = hi * 256 + lo
                                if remote < 1024:
                                    raise RuntimeError("Invalid guest data port")
                                if mapped is not None:
                                    network.port(mapped, None)
                                mapped = free_port()
                                network.port(mapped, remote)
                                line = f"227 Entering Passive Mode (127,0,0,1,{mapped // 256},{mapped % 256})\r\n".encode()
                            self.wfile.write(line)
                finally:
                    if mapped is not None:
                        network.port(mapped, None)
                    with suppress(OSError):
                        self.connection.shutdown(socket.SHUT_RDWR)
                    pump.join(timeout=3)
    return Control


def verify(qemu: Path, bsp: Path, source: Path, test: Path, guest: str, case: str) -> None:
    password = os.environ["ARMORY_QA_SYLIX_PASSWORD"]
    user = os.environ["ARMORY_QA_SYLIX_USER"]
    if f"{case}: test" not in subprocess.check_output([test, "--list"], text=True).splitlines():
        raise RuntimeError("Expected the Armory Rust test executable")
    suffix = ".exe" if os.name == "nt" else ""
    img = qemu / f"qemu-img{suffix}"
    emulator = qemu / f"qemu-system-aarch64{suffix}"
    subnet = ipaddress.IPv4Network(f"{guest}/24", strict=False)
    gateway = subnet.network_address + 1
    with tempfile.TemporaryDirectory(prefix="armory-sylix-qa-") as tmp:
        disk = Path(tmp) / "qa.qcow2"
        serial = Path(tmp) / "serial.log"
        size = 1 << (source.stat().st_size - 1).bit_length()
        subprocess.run([img, "create", "-f", "qcow2", "-F", "raw", "-b", source, disk, str(size)], check=True)
        net = [arg for i in range(4) for arg in ("-net", f"nic,netdev=net{i}", "-netdev",
               f"user,id=net{i},restrict=on" + (f",net={subnet},host={gateway}" if i == 0 else ""))]
        with subprocess.Popen([emulator, "-M", "xlnx-zcu102", "-cpu", "cortex-a53", "-smp", "4",
                               "-m", "2048M", "-kernel", bsp, "-drive", f"if=sd,file={disk},format=qcow2",
                               "-display", "none", "-serial", f"file:{serial}", "-qmp", "stdio", *net],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as vm:
            try:
                assert vm.stdout and vm.stdin
                network = GuestNetwork(vm.stdout, vm.stdin, guest)
                ftp, telnet = free_port(), free_port()
                network.port(ftp, 21)
                network.port(telnet, 23)
                expires = time.monotonic() + 90
                while not serial.exists() or b"]# " not in serial.read_bytes():
                    if vm.poll() is not None or time.monotonic() > expires:
                        raise RuntimeError("Private guest did not reach its shell")
                    time.sleep(0.1)
                trace: deque[str] = deque(maxlen=32)
                with socketserver.ThreadingTCPServer((LOOPBACK, 0), ftp_handler(network, ftp, trace)) as relay:
                    listener = threading.Thread(target=relay.serve_forever, daemon=True)
                    listener.start()
                    try:
                        local = relay.server_address[1]
                        challenge = secrets.token_hex(16)
                        with closing(ftplib.FTP(timeout=15)) as client:
                            client.connect(LOOPBACK, local)
                            client.login(user, password)
                            client.storbinary(f"STOR /tmp/armory-qa-{challenge}.id", io.BytesIO(challenge.encode()))
                            client.quit()
                        env = os.environ | {"ARMORY_QA_SYLIX_CHALLENGE": challenge,
                                             "ARMORY_QA_SYLIX_PORT": str(telnet), "ARMORY_QA_SYLIX_FTP": str(local)}
                        try:
                            subprocess.run([test, "--exact", case, "--ignored", "--nocapture"], env=env, check=True, timeout=420)
                        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                            print("FTP controls:", " ".join(trace), file=sys.stderr)
                            raise
                    finally:
                        relay.shutdown()
                        listener.join()
            finally:
                vm.terminate()
                vm.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for arg in ("qemu", "bsp", "image", "test"):
        parser.add_argument(arg, type=lambda value: Path(value).resolve(strict=True))
    parser.add_argument("--guest-ip", type=ipaddress.IPv4Address, default=DEFAULT_GUEST)
    parser.add_argument("--shell-only", action="store_true")
    options = parser.parse_args()
    verify(options.qemu, options.bsp, options.image, options.test, str(options.guest_ip),
           SHELL_CASE if options.shell_only else CASE)
