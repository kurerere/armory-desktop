import base64
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

TARGETS = {
    "windows-x86_64": ("msi", ".msi"),
    "windows-aarch64": ("nsis", ".exe"),
    "darwin-x86_64": ("app", ".app.tar.gz"),
    "darwin-aarch64": ("app", ".app.tar.gz"),
}


def find_asset(directory, suffix):
    matches = list(directory.rglob(f"*{suffix}"))
    if len(matches) != 1 or not matches[0].is_file():
        raise SystemExit(f"Expected one {suffix} file in {directory}, found {matches}")
    return matches[0]


def main(repo, tag, source, output):
    config = json.loads(Path("src-tauri/tauri.conf.json").read_text(encoding="utf-8"))
    version = config["version"]
    if re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag) is None or tag != f"v{version}":
        raise SystemExit(f"Tag {tag} must match stable app version v{version}")
    manifest = {"version": version, "platforms": {}}
    output.mkdir()
    base = f"https://github.com/{repo}/releases/download/{tag}"
    with TemporaryDirectory() as temp:
        public_key = Path(temp) / "update.pub"
        signature_file = Path(temp) / "update.sig"
        public_key.write_bytes(base64.b64decode(config["plugins"]["updater"]["pubkey"], validate=True))
        for platform, (kind, suffix) in TARGETS.items():
            directory = source / platform
            bundle = find_asset(directory, suffix)
            signature = bundle.with_name(bundle.name + ".sig").read_text(encoding="utf-8").strip()
            decoded = base64.b64decode(signature, validate=True)
            signature_file.write_bytes(decoded)
            subprocess.run(["minisign", "-Vqm", str(bundle), "-p", str(public_key), "-x", str(signature_file)], check=True)
            if not decoded.splitlines()[2].endswith(f"\tversion:{version}".encode()):
                raise SystemExit(f"Signature version does not match {version}: {bundle.name}")
            name = f"armory-desktop-{version}-{platform}{suffix}"
            update = {"signature": signature, "url": f"{base}/{name}"}
            manifest["platforms"][platform] = update
            manifest["platforms"][f"{platform}-{kind}"] = update
            shutil.copyfile(bundle, output / name)
            shutil.copyfile(bundle.with_name(bundle.name + ".sig"), output / f"{name}.sig")
            if kind == "app":
                shutil.copyfile(find_asset(directory, ".dmg"), output / f"armory-desktop-{version}-{platform}.dmg")
    (output / "latest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    repo, tag, source, output = sys.argv[1:]
    main(repo, tag, Path(source), Path(output))
