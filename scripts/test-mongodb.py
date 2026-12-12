"""Exercise Wasm guests against an isolated MongoDB 8 with TLS and SCRAM.

Pass a wasmd binary and one or more built guest paths. Requires Docker and OpenSSL.
No existing database is used. All files and the database are temporary.
"""
import argparse
import os
from pathlib import Path
import tempfile

from mongodb_test_server import mongodb, run


def run_compose(wasmd, guest, folder, env, port, tls):
    manifest = folder / "wasmd.yaml"
    grant = ("allow_tls: ['localhost:${MONGO_PORT}']\n    tls_ca: mount/ca.pem"
             if tls else "allow_tcp: ['localhost:${MONGO_PORT}']")
    manifest.write_text("""services:
  probe:
    source: '${GUEST_PATH}'
    timeout_ms: 120000
    allow_dns: [localhost]
    """ + grant + """
    environment:
      MONGO_USERNAME: '${MONGO_USERNAME}'
      MONGO_PASSWORD: '${MONGO_PASSWORD}'
      MONGO_PORT: '${MONGO_PORT}'
      MONGO_TLS: '${MONGO_TLS}'
      MONGO_INSERT: '1'
""", encoding="utf-8")
    child_env = dict(env, WASMD_CONFIG=str(folder / "config"), GUEST_PATH=str(Path(guest).resolve()),
                     MONGO_PORT=port, MONGO_TLS=str(tls).lower())
    run(wasmd, "compose", "-f", manifest, "up", env=child_env, timeout=145)


def test(wasmd, guests, folder, compose):
    with mongodb(folder) as server:
        certs, port = server.certs, server.port
        env = dict(os.environ, MONGO_USERNAME="probe", MONGO_PASSWORD=server.password)

        # Only the DNS name is listed in the certificate. Connecting by IP must fail.
        probe = folder / "verify.wat"
        probe.write_text(f"""(module
            (import "wasmd_net_v1" "tls_connect" (func $tls (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "127.0.0.1localhost")
            (func (export "verify") (param i32)
              (if (i32.eqz (call $tls (local.get 0) (i32.const 9) (i32.const {port})
                (i32.const 3000) (i32.const 32))) (then unreachable))))""", encoding="ascii")
        ca = ["--tls-ca", str(certs / "ca.pem")]
        run(wasmd, "run", probe, "--invoke", "verify", "--arg", "i32:0",
            "--allow-tls", f"127.0.0.1:{port}", *ca)
        run(wasmd, "run", probe, "--invoke", "verify", "--arg", "i32:9",
            "--allow-tls", f"localhost:{port}")
        for guest in guests:
            for tls in (True, False):
                print(f"Running {guest} with TLS={tls}", flush=True)
                if compose:
                    run_compose(wasmd, guest, folder, env, port, tls)
                    continue
                # Exercise URI parsing as well as the typed ClientOptions builder.
                auth = ["--inherit-env", "MONGO_USERNAME", "--inherit-env", "MONGO_PASSWORD"]
                if not tls and Path(guest).name == "wasmd-mongodb-official.wasm":
                    env["MONGO_URI"] = (f"mongodb://probe:{env['MONGO_PASSWORD']}@localhost:{port}/"
                                        "wasmd_demo?authSource=admin&directConnection=true")
                    auth = ["--inherit-env", "MONGO_URI"]
                run(wasmd, "run", "--async", "--timeout-ms", "120000",
                    "--allow-tls" if tls else "--allow-tcp", f"localhost:{port}",
                    *(ca if tls else []), "-e", f"MONGO_PORT={port}",
                    "-e", f"MONGO_TLS={str(tls).lower()}", "-e", "MONGO_INSERT=1",
                    *auth,
                    guest, env=env, timeout=145)
        print(server.shell("db.getSiblingDB('admin').auth('probe', process.env.MONGO_PASSWORD);"
                           "const n=db.getSiblingDB('wasmd_demo').wasmd_probe.countDocuments({});"
                           f"if(n !== {2 * len(guests)}) quit(1); print('Verified '+n+' MongoDB documents')"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compose", action="store_true", help="launch guests from a temporary wasmd.yaml")
    parser.add_argument("wasmd")
    parser.add_argument("guests", nargs="+")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as temp:
        test(args.wasmd, args.guests, Path(temp), args.compose)
