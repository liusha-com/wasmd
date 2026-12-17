"""Run a compiled MongoDB guest against a loopback OP_MSG test server."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
import re
import socket
import struct
import subprocess
import tempfile


# Standard message header, flags and one kind-0 BSON section.
HEADER = struct.Struct("<iiiiiB")
OP_MSG = 2013


def document(fields):
    return struct.pack("<i", len(fields) + 5) + fields + b"\0"


def serve(listener):
    conn, _ = listener.accept()
    conn.settimeout(30)
    with conn, conn.makefile("rb") as stream:
        for command in (b"hello", b"ping", b"insert", b"find"):
            header = HEADER.unpack(stream.read(HEADER.size))
            size, request_id, response_to, opcode, flags, kind = header
            if (response_to, opcode, flags, kind) != (0, OP_MSG, 0, 0) or not 26 <= size <= 65536:
                raise ValueError(f"Invalid OP_MSG header {header}")
            body = stream.read(size - HEADER.size)
            if len(body) != size - HEADER.size or body[5:].partition(b"\0")[0] != command:
                raise ValueError(f"Expected MongoDB command {command!r}")

            fields = b"\x10ok\0" + struct.pack("<i", 1)
            if command == b"hello":
                fields += b"\x10maxWireVersion\0" + struct.pack("<i", 13)
            elif command == b"insert":
                # Echo the inserted BSON array as firstBatch without decoding each field.
                documents = body.split(b"\x04documents\0", 1)[1]
                batch = documents[:struct.unpack_from("<i", documents)[0]]
                probe = re.search(rb"\x02_id\x00.{4}([A-Za-z0-9+/=]+)\x00", batch, re.DOTALL)
                if not probe:
                    raise ValueError("Expected a generated probe ID")
                fields += b"\x10n\0" + struct.pack("<i", 1)
            elif command == b"find":
                if probe.group() not in body:
                    raise ValueError("The find query did not use the inserted ID")
                fields += b"\x03cursor\0" + document(b"\x04firstBatch\0" + batch)
            reply = document(fields)
            conn.sendall(HEADER.pack(HEADER.size + len(reply), 100, request_id, OP_MSG, 0, 0) + reply)
    return probe.group(1).decode("ascii")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wasmd")
    parser.add_argument("guest")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wasmd-probe-") as config, \
            socket.create_server(("127.0.0.1", 0)) as listener, ThreadPoolExecutor(1) as pool:
        listener.settimeout(30)
        port = listener.getsockname()[1]
        server = pool.submit(serve, listener)
        result = subprocess.run([
            args.wasmd, "run", "--async", "--timeout-ms", "60000",
            "--allow-tcp", f"127.0.0.1:{port}", "-e", "MONGO_HOST=127.0.0.1",
            "-e", f"MONGO_PORT={port}", "-e", "MONGO_TLS=false", "-e", "MONGO_INSERT=1",
            args.guest,
        ], env=dict(os.environ, WASMD_CONFIG=config), stdout=subprocess.PIPE, text=True, timeout=90)
        probe_id = server.result()
        result.check_returncode()
        if "MongoDB ping succeeded" not in result.stdout or f"_id={probe_id}" not in result.stdout:
            raise RuntimeError(f"Unexpected guest output {result.stdout!r}")
    print("MongoDB guest completed hello, ping, insert and find over TCP")


if __name__ == "__main__":
    main()
