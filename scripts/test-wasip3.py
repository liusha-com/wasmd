"""Run Rust wasm32-wasip3 command and HTTP components with Wasmd."""
import argparse
from contextlib import closing
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


def check_http(port):
    def check(method, path, body, status, header, expected):
        with closing(HTTPConnection("127.0.0.1", port, timeout=60)) as client:
            client.request(method, path, body)
            with client.getresponse() as reply:
                name, value = header
                actual = reply.read()
                if (reply.status, reply.getheader(name), actual) != (status, value, expected):
                    raise RuntimeError(
                        f"{method} {path} returned HTTP {reply.status}, "
                        f"{name}={reply.getheader(name)!r}, {len(actual)} bytes: {actual[:100]!r}"
                    )

    text = ("content-type", "text/plain; charset=utf-8")
    binary = ("content-type", "application/octet-stream")
    for path in ["/health", "/search?q=rust%20wasm&page=2"]:
        check("GET", path, None, 200, text, path.encode())
    payload = bytes(range(256)) * 16
    check("POST", "/echo", payload, 200, binary, payload)
    check("PUT", "/upper", payload, 200, binary, payload.upper())
    check("DELETE", "/echo", None, 405, ("allow", "GET, POST, PUT"), b"")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wasmd", type=Path)
    parser.add_argument("command", type=Path)
    parser.add_argument("http", type=Path)
    args = parser.parse_args()
    binary = args.wasmd.resolve(strict=True)
    command = args.command.resolve(strict=True)
    http = args.http.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wasmd-wasip3-") as folder:
        root = Path(folder)
        data = root / "data"
        data.mkdir()
        env = dict(os.environ, WASMD_CONFIG=str(root / "config"))

        def cli(*argv):
            return subprocess.check_output(
                [binary, *argv], env=env, cwd=root, timeout=90, encoding="utf-8",
            )

        for guest, interface in [(command, "wasi:cli/run"), (http, "wasi:http/handler")]:
            info = json.loads(cli("inspect", guest, "--json"))
            if info["kind"] != "component" or not any(
                entry["kind"] == "instance"
                and re.fullmatch(re.escape(interface) + r"@0\.3\.\d+", entry["name"])
                for entry in info["exports"]
            ):
                raise RuntimeError(f"Expected {guest} to export {interface}@0.3.x")

        denied = subprocess.run(
            [binary, "run", command], env=env, cwd=root, timeout=90,
            capture_output=True, encoding="utf-8",
        )
        if denied.returncode != 1 or "NotFound" not in denied.stderr:
            raise RuntimeError(f"Expected missing /data to return a guest I/O error: {denied!r}")

        output = cli("run", "-v", f"{data}:/data", "-e", "WASMD_TEST=p3", command, "--", "hi")
        if output != "hi p3\n" or (data / "result.txt").read_bytes() != b"hi p3":
            raise RuntimeError(f"Unexpected WASIp3 command output or mounted file: {output!r}")

        instance = cli("run", "-d", "-p", "127.0.0.1:0:8080", "--timeout-ms", "60000", http).strip()
        try:
            row, = json.loads(cli("ps", "--json"))["instances"]
            address = re.fullmatch(r"127\.0\.0\.1:(\d+)->8080/tcp", row["ports"])
            if row["id"] != instance or not address:
                raise RuntimeError(f"Unexpected HTTP service {row}")
            check_http(int(address.group(1)))
        finally:
            cli("rm", "-f", instance)
    print("Rust WASIp3 command and HTTP service passed")


if __name__ == "__main__":
    main()
