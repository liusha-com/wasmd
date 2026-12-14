"""Check that a second request can resume a pending handler in one Rust component."""
import argparse
from contextlib import closing
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time


def response(connection):
    with connection.getresponse() as reply:
        body = reply.read()
        if reply.status != 200:
            raise RuntimeError(f"HTTP {reply.status}: {body!r}")
        return json.loads(body)


def check_counter(port):
    def connect():
        return HTTPConnection("127.0.0.1", port, timeout=60)

    def get(path):
        with closing(connect()) as client:
            client.request("GET", path)
            return response(client)

    if get("/count") != 0:
        raise RuntimeError("Expected a fresh counter")
    with closing(connect()) as pending:
        # /wait increments on entry and cannot finish until another handler
        # increments the same counter. /count observes state without changing it.
        pending.request("GET", "/wait")
        deadline = time.monotonic() + 30
        while (count := get("/count")) == 0:
            if time.monotonic() >= deadline:
                raise RuntimeError("The pending request never entered the handler")
            time.sleep(0.02)
        observed = [count, get("/fast"), response(pending), get("/count"), get("/fast")]
    if observed != [1, 2, 1, 2, 3]:
        raise RuntimeError(f"Unexpected concurrent counter values {observed}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wasmd", type=Path)
    parser.add_argument("guest", type=Path)
    args = parser.parse_args()
    binary = args.wasmd.resolve(strict=True)
    guest = args.guest.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="wasmd-counter-") as config:
        def cli(*argv):
            return subprocess.check_output(
                [binary, *argv], env=dict(os.environ, WASMD_CONFIG=config),
                timeout=90, encoding="utf-8",
            ).strip()

        info = json.loads(cli("inspect", guest, "--json"))
        if info["kind"] != "component" or not any(
            export["name"] == "wasmd-http-poll" for export in info["exports"]
        ):
            raise RuntimeError("Expected a WASI Preview 2 component with wasmd-http-poll")
        instance = cli("run", "-d", "-p", "127.0.0.1:0:8080", "--workers", "1",
                       "--lifecycle", "persistent", "--timeout-ms", "60000", guest)
        try:
            row, = json.loads(cli("ps", "--json"))["instances"]
            address = re.fullmatch(r"127\.0\.0\.1:(\d+)->8080/tcp", row["ports"])
            if row["id"] != instance or not address:
                raise RuntimeError(f"Unexpected service {row}")
            check_counter(int(address.group(1)))
        finally:
            cli("rm", "-f", instance)
    print("WASI Preview 2 async counter passed concurrent requests and state reuse")


if __name__ == "__main__":
    main()
