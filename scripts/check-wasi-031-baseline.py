"""Read-only M28 source identity gate; not a WASI conformance checker."""

import copy
import json
from pathlib import Path
import re
import subprocess
import sys
import unittest

PINS = {
    "wasi": "59e48bfe3fae9bf2480eb15abd8f55999eb3b395",
    "component_model": "d98a0c4553fba25d707810777a589bf17a068db6",
}
PATHS = {
    "wasi": {"docs/ComponentModelFeatures.md"} | {
        f"proposals/{package}/wit" for package in
        ("cli", "clocks", "filesystem", "http", "random", "sockets")
    },
    "component_model": {"design/mvp/Explainer.md", "design/mvp/Binary.md",
                        "design/mvp/CanonicalABI.md", "design/mvp/WIT.md", "test"},
}
FEATURES = ["baseline", "async", "future", "stream", "map", "implements", "external-id"]


def validate_manifest(manifest):
    """Reject incomplete or accidentally promoted baseline data."""
    if (manifest["schema"] != "wasmd.wasi-upgrade/v1"
            or manifest["milestone"] != "M28"
            or manifest["target_version"] != "0.3.1"
            or manifest["runtime_version_at_start"] != "0.3.0"
            or manifest["compatibility_claim"] is not False
            or manifest["required_component_features"] != FEATURES):
        raise ValueError("unexpected M28 baseline contract")
    if manifest["scope"] != {
        "stable_wit_only": True, "implicit_network_grant": False,
        "preserve_wasi_030": True, "inherit_m17_disputes_automatically": False,
    }:
        raise ValueError("unexpected upgrade scope")
    if set(manifest["sources"]) != set(PINS):
        raise ValueError("incomplete source set")
    for source, pin in PINS.items():
        record = manifest["sources"][source]
        if record["revision"] != pin or set(record["objects"]) != PATHS[source]:
            raise ValueError("source revision/path inventory mismatch")
        if any(not re.fullmatch(r"[0-9a-f]{40}", value)
               for value in record["objects"].values()):
            raise ValueError("malformed Git object identity")


def git(root, *args):
    return subprocess.run(
        ["git", "-C", str(root), *args], check=True, capture_output=True,
        encoding="utf-8", errors="strict", timeout=60,
    ).stdout.strip()


def verify_source(root, record):
    """Check checkout identity plus tracked, staged and untracked modifications."""
    if git(root, "rev-parse", "HEAD") != record["revision"]:
        raise ValueError("checkout revision differs from reviewed pin")
    if git(root, "status", "--porcelain", "--untracked-files=all"):
        raise ValueError("source checkout is dirty")
    for path, expected in record["objects"].items():
        if git(root, "rev-parse", f"HEAD:{path}") != expected:
            raise ValueError(f"source object mismatch: {path}")


class ManifestTests(unittest.TestCase):
    def setUp(self):
        self.manifest = json.loads(
            (Path(__file__).resolve().parent.parent / "spec/wasi-031-upgrade.json")
            .read_text(encoding="utf-8")
        )

    def test_complete_manifest(self):
        validate_manifest(self.manifest)

    def test_rejects_corrupt_contracts(self):
        mutations = [
            lambda m: m.update(target_version="0.3.2"),
            lambda m: m.update(compatibility_claim=True),
            lambda m: m["required_component_features"].remove("external-id"),
            lambda m: m["sources"].pop("wasi"),
            lambda m: m["sources"]["wasi"].update(revision="main"),
            lambda m: m["sources"]["wasi"]["objects"].pop("proposals/cli/wit"),
            lambda m: m["sources"]["wasi"]["objects"].update({"../outside": "0" * 40}),
            lambda m: m["sources"]["wasi"]["objects"].update({"proposals/cli/wit": "invalid"}),
            lambda m: m["scope"].update(implicit_network_grant=True),
        ]
        for index, mutate in enumerate(mutations):
            with self.subTest(index=index):
                altered = copy.deepcopy(self.manifest)
                mutate(altered)
                with self.assertRaises(ValueError):
                    validate_manifest(altered)

    def test_rejects_source_state(self):
        from unittest.mock import patch
        record = self.manifest["sources"]["wasi"]
        for outputs in (["0" * 40], [record["revision"], " M file.wit"],
                        [record["revision"], "?? injected.wit"],
                        [record["revision"], "", "0" * 40]):
            with self.subTest(outputs=outputs), patch(__name__ + ".git", side_effect=outputs):
                with self.assertRaises(ValueError):
                    verify_source(Path("unused"), record)


def main():
    if sys.argv[1:] == ["--self-test"]:
        unittest.main(argv=[sys.argv[0]], verbosity=2)
    elif len(sys.argv) == 4:
        manifest = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8-sig"))
        validate_manifest(manifest)
        for source, root in zip(PINS, sys.argv[2:]):
            verify_source(Path(root), manifest["sources"][source])
            print(f"{source}: pinned clean checkout and object inventory passed")
        print("M28.1 source identity passed; WASI 0.3.1 compatibility remains unclaimed")
    else:
        raise ValueError("usage: MANIFEST WASI_CHECKOUT COMPONENT_MODEL_CHECKOUT | --self-test")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        raise SystemExit(f"M28 baseline rejected: {error}") from error
