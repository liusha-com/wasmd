"""Download release-pinned tools into a fresh local directory; verify before extraction."""
import argparse
import hashlib
import json
import platform
import shutil
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--platform", choices=("linux", "windows"), default=platform.system().lower())
    args = parser.parse_args()
    if platform.machine().lower() not in ("amd64", "x86_64"):
        raise RuntimeError("these tool pins are x86_64 only")
    pins = json.loads(args.manifest.read_text(encoding="utf-8"))
    if pins["schema"] != 1: raise ValueError("unknown tool manifest")
    args.output.mkdir(parents=True, exist_ok=True)
    paths = {}
    for name, pin in pins[args.platform].items():
        archive = args.output / pin["url"].split("/")[-1]
        request = urllib.request.Request(pin["url"], headers={"User-Agent": "wasmd-interop"})
        if not archive.exists() or hashlib.sha256(archive.read_bytes()).hexdigest() != pin["sha256"]:
            for attempt in range(3):
                try:
                    with urllib.request.urlopen(request, timeout=120) as response, archive.open("wb") as dest:
                        shutil.copyfileobj(response, dest)
                    break
                except (urllib.error.URLError, TimeoutError):
                    if attempt == 2: raise
                    time.sleep(1)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != pin["sha256"]:
            raise ValueError(f"checksum mismatch: {name}")
        dest = Path(tempfile.mkdtemp(prefix=name + "-", dir=args.output)).resolve()
        if zipfile.is_zipfile(archive):
            with zipfile.ZipFile(archive) as contents:
                for member in contents.infolist():
                    resolved = (dest / member.filename).resolve()
                    if resolved != dest and dest not in resolved.parents:
                        raise ValueError("archive path escape")
                contents.extractall(dest)
        else:
            with tarfile.open(archive) as contents:
                # Extract regular files/directories only; no links, devices or ownership.
                # This also supports Python versions before tarfile's data filter.
                for member in contents:
                    resolved = (dest / member.name).resolve()
                    if resolved != dest and dest not in resolved.parents:
                        raise ValueError("archive path escape")
                    if member.isdir():
                        resolved.mkdir(parents=True, exist_ok=True)
                    elif member.isfile():
                        resolved.parent.mkdir(parents=True, exist_ok=True)
                        with contents.extractfile(member) as src, resolved.open("wb") as dst:
                            shutil.copyfileobj(src, dst)
                        resolved.chmod(member.mode & 0o777)
                    else:
                        raise ValueError(f"unsupported archive entry: {member.name}")
        executables = [p for p in dest.rglob(pin["binary"]) if p.is_file()]
        if len(executables) != 1: raise ValueError(f"expected exactly one {pin['binary']}")
        paths[name] = str(executables[0])
        print(f"verified {name} {pin['version']}", flush=True)
    (args.output / "tools.json").write_text(json.dumps(paths, indent=2) + "\n", encoding="utf-8")
    shutil.copyfile(args.manifest, args.output / "runtimes.json")


if __name__ == "__main__": main()
