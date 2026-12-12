"""Package the release executable and declared Tauri resources into a single Windows EXE."""
import argparse
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
from zipfile import ZipFile, ZIP_DEFLATED

sys.path.insert(0, str(Path(__file__).resolve().parent))
from generate_webridge_icons import ensure_icons

root = Path(__file__).resolve().parents[2]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--output", type=Path, default=root.parent / "Portable/WeBridge.exe")
parser.add_argument("--main", type=Path, default=root / (os.environ.get("CARGO_TARGET_DIR", "").strip() or ".build/cargo") / "release/webridge.exe")
args = parser.parse_args()
output = args.output.resolve()
main = args.main.resolve()
ensure_icons(root / "assets" / "icons", force=False)
tauri = root / "src-tauri"
config = json.loads((tauri / "tauri.conf.json").read_text(encoding="utf-8"))
resources = config["bundle"]["resources"]
sidecar_stage = root / "runtime/tailscale-funnel"
if not all((sidecar_stage / filename).is_file() for filename in ("tsnet-funnel.exe", "THIRD-PARTY-LICENSES.txt")):
    subprocess.run(["node", str(root / "scripts/build-tsnet-funnel.mjs")], cwd=root, check=True)
dest = output.parent
dest.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(dir=dest) as tmp:
    archive = Path(tmp) / "payload.zip"
    with ZipFile(archive, "w", ZIP_DEFLATED, compresslevel=6) as zipfile:
        zipfile.write(main, "WeBridge.exe")
        for src, target in resources.items():
            path = tauri / src
            if path.is_dir():
                for child in sorted(path.rglob("*")):
                    if child.is_file() and "__pycache__" not in child.parts and child.suffix != ".pyc":
                        zipfile.write(child, Path(target) / child.relative_to(path))
            else:
                zipfile.write(path, target)
    # Reject corrupted, duplicate or empty core resources before compiling
    # the launcher. A failed build must leave the previous portable EXE intact.
    manifest = Path(tmp) / "payload.sha256"
    with ZipFile(archive, "r") as payload:
        names = payload.namelist()
        if len(names) != len({name.casefold() for name in names}):
            raise RuntimeError("Duplicate paths in portable payload")
        required_files = (
            "WeBridge.exe", "LICENSE", "THIRD_PARTY_NOTICES.md",
            "runtime/tunnel-client/tunnel-client.exe",
            "runtime/tunnel-client/LICENSE",
            "runtime/tailscale-funnel/tsnet-funnel.exe",
            "runtime/tailscale-funnel/THIRD-PARTY-LICENSES.txt",
        )
        toolbox_licenses = sorted((root / "runtime/toolbox/licenses").glob("*.txt"))
        if not toolbox_licenses:
            raise RuntimeError("Missing toolbox licenses")
        for required in (*required_files, *(f"runtime/toolbox/licenses/{file.name}" for file in toolbox_licenses)):
            if payload.getinfo(required).file_size <= 0:
                raise RuntimeError(f"Empty portable payload resource: {required}")
        invalid = payload.testzip()
        if invalid is not None:
            raise RuntimeError(f"Portable ZIP CRC verification failed: {invalid}")
        with manifest.open("w", encoding="utf-8", newline="\n") as handle:
            for entry in payload.infolist():
                if entry.is_dir():
                    continue
                with payload.open(entry) as source:
                    digest = hashlib.file_digest(source, "sha256").hexdigest().upper()
                handle.write(f"{digest}\t{entry.file_size}\t{entry.filename}\n")
    print("PORTABLE_PAYLOAD_VERIFY=PASS", flush=True)
    exe = Path(tmp) / "WeBridge.exe"
    compiler = Path(os.environ["WINDIR"]) / "Microsoft.NET/Framework64/v4.0.30319/csc.exe"
    subprocess.run([str(compiler), "/nologo", "/target:winexe", "/platform:x64", "/optimize+",
                    "/reference:System.IO.Compression.dll", "/reference:System.IO.Compression.FileSystem.dll",
                    "/reference:System.Windows.Forms.dll", f"/win32icon:{root / 'assets/icons/webridge.ico'}",
                    f"/resource:{archive},payload.zip", f"/resource:{manifest},payload.sha256", f"/out:{exe}", str(Path(__file__).with_name("Launcher.cs"))],
                   check=True)
    # Copy into the delivery directory so Windows inherits its ACL instead of
    # retaining the private ACL of TemporaryDirectory across a same-volume move.
    with tempfile.NamedTemporaryFile(dir=dest, suffix=".part", delete=False) as handle:
        staged = Path(handle.name)
        with exe.open("rb") as source:
            shutil.copyfileobj(source, handle)
    try:
        staged.replace(output)
    finally:
        staged.unlink(missing_ok=True)
    print(output)
