"""Reproduce embedded WIT packages from the pinned official Git revisions."""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess

REVISIONS = {
    "0.3.0": "3ee2a590c766594ae44a54730fc74fc27da5c609",
    "0.3.1": "59e48bfe3fae9bf2480eb15abd8f55999eb3b395",
    "0.3.2": "bdadbbb8cadd287cc5014c4b5a0bf76efc60291c",
    "0.3.3": "b21c0a17b777e13af68e2a34dd4e3b4ec4523b3e",
}
FAMILIES = ["clocks", "random", "sockets", "filesystem", "cli", "http"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repository", type=pathlib.Path)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    root = pathlib.Path(__file__).resolve().parent.parent / "crates/wasmd-wasi-02/wit"
    manifest = {}
    for version, revision in REVISIONS.items():
        for family in FAMILIES:
            prefix = f"proposals/{family}/wit"
            files = subprocess.check_output(["git", "-C", str(args.repository), "ls-tree", "--name-only", "-r", revision, "--", prefix], text=True).splitlines()
            chunks = [f"package wasi:{family}@{version};\n"]
            for file in sorted(files):
                if not file.endswith(".wit"):
                    continue
                raw = subprocess.check_output(["git", "-C", str(args.repository), "show", f"{revision}:{file}"])
                manifest[f"{version}/{file}"] = hashlib.sha256(raw).hexdigest()
                # Only consolidate repeated package declarations; retain attributes/docs.
                chunks.append(re.sub(r"(?m)^package [^;]+;\s*", "", raw.decode("utf-8")))
            target = root / version / f"{family}.wit"
            data = "\n".join(chunks).encode("utf-8")
            if args.check:
                assert target.read_bytes() == data, f"snapshot differs: {target}"
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
    data = (json.dumps({"revisions": REVISIONS, "sources_sha256": manifest}, indent=2) + "\n").encode()
    target = root / "sources.json"
    if args.check:
        assert target.read_bytes() == data, "source manifest differs"
    else:
        target.write_bytes(data)
    print(f"Verified {len(manifest)} official WIT sources" if args.check else f"Wrote {len(manifest)} source snapshots")


if __name__ == "__main__":
    main()
