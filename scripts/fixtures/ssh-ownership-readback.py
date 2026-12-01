#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import queue
import stat
import subprocess
import sys
import threading
import time


PAYLOAD = "opt/armory-qa/tool"
TRACE = "opt/armory-qa/hooks"
REGISTRY = "var/lib/amr/@qa"


def snapshot(root, version):
    record = f"{REGISTRY}/tool@{version}"

    def entry(relative):
        info = (root / relative).lstat()
        return f"{info.st_uid}:{info.st_gid}:{stat.S_IMODE(info.st_mode):04o}"

    raw = (root / record / "amr.json").read_bytes()
    manifest = json.loads(raw)
    core_keys = ["namespace", "name", "version", "scripts", "files"]
    if "originalVersion" in manifest:
        core_keys.append("originalVersion")
    assert list(manifest)[:len(core_keys)] == core_keys
    assert raw == json.dumps(manifest, ensure_ascii=False, indent=4).encode("utf-8")
    core = {key: manifest[key] for key in core_keys}
    script = (root / record / "uninst.sh").read_bytes()
    assert manifest["files"] == [f"/{PAYLOAD}"]
    assert script == f'rm -f "/{PAYLOAD}"'.encode("ascii")
    return {
        "manifest_order": manifest["files"],
        "registry_wire": {
            "full_sha256": hashlib.sha256(raw).hexdigest(),
            "core_fields_sha256": hashlib.sha256(json.dumps(core, ensure_ascii=False, indent=4).encode("utf-8")).hexdigest(),
            "uninst_sha256": hashlib.sha256(script).hexdigest(),
            "extra_fields": [key for key in manifest if key not in core_keys],
        },
        "payload": entry(PAYLOAD), "payload_sha256": hashlib.sha256((root / PAYLOAD).read_bytes()).hexdigest(),
        "payload_parent": entry("opt/armory-qa"), "registry_root": entry("var/lib/amr"),
        "namespace": entry(REGISTRY), "version_dir": entry(record), "lock_dir": entry("tmp/.amr/locks"),
        **{name: entry(f"{record}/{name}") for name in ("amr.json", "preinst.sh", "postinst.sh", "prerm.sh", "postrm.sh", "uninst.sh")},
    }


def verify(executable, root):
    assert root.name == "root" and root.parent.name.startswith("armory-sudo-fixture.")
    assert (root / "opt/armory-qa/untouched").read_bytes() == b"fixture sentinel"
    assert executable.suffix == ".exe" and os.environ.get("ARMORY_QA_OWNERSHIP") == "1"
    snapshots = {}
    lines = queue.Queue()
    with subprocess.Popen([str(executable), "--exact", "commands::deployment::linux_qa::isolated_openssh_sudo_files",
            "--ignored", "--nocapture"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, encoding="utf-8", errors="replace") as proc:
        def receive():
            for line in proc.stdout:
                lines.put(line)
            lines.put(None)

        threading.Thread(target=receive, daemon=True).start()
        deadline = time.monotonic() + 130
        try:
            while True:
                line = lines.get(timeout=max(0, deadline - time.monotonic()))
                if line is None:
                    break
                print(line, end="", flush=True)
                if "ARMORY_OWNERSHIP:" not in line:
                    continue
                version = line.split("ARMORY_OWNERSHIP:", 1)[1].strip()
                assert version in ("1.0.0", "2.0.0") and version not in snapshots
                snapshots[version] = snapshot(root, version)
                proc.stdin.write("observed\n")
                proc.stdin.flush()
            assert proc.wait(timeout=5) == 0
        except BaseException:
            proc.kill()
            raise
    assert list(snapshots) == ["1.0.0", "2.0.0"]
    assert not (root / PAYLOAD).exists() and not list((root / REGISTRY).glob("tool@*"))
    data = {"engine": "desktop", "mode": os.environ["ARMORY_QA_SUDO_MODE"], "installed": snapshots,
        "backup": (root / "opt/armory-qa/backup-owner").read_text().strip(),
        "held_lock": (root / "opt/armory-qa/lock-owner").read_text().strip(),
        "hooks": (root / TRACE).read_text().splitlines(), "uninstalled": True}
    if data["mode"] == "files":
        account = (root / "home/qa").lstat()
        owner = f"{account.st_uid}:{account.st_gid}:0777"
        for version, observed in snapshots.items():
            for name in ("payload", "amr.json", "uninst.sh", "preinst.sh", "postinst.sh", "prerm.sh", "postrm.sh"):
                assert observed[name] == owner, (version, name, observed[name], owner)
        mask = int(os.environ["ARMORY_QA_REMOTE_UMASK"], 8) | 0o022
        backup = f"0:0:{0o777 & ~mask:o}"
        assert data["backup"] == backup, (data["backup"], backup)
    print("ARMORY_OWNERSHIP_JSON " + json.dumps(data, sort_keys=True), flush=True)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: ssh-ownership-readback.py TEST_EXE PRIVATE_DEVICE_ROOT")
    verify(Path(sys.argv[1]).resolve(strict=True), Path(sys.argv[2]).resolve(strict=True))
