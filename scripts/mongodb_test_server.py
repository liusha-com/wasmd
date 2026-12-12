"""Loopback-only MongoDB 8 fixture shared by WASI guest tests and benchmarks."""

from contextlib import contextmanager
from dataclasses import dataclass, field
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import time


def run(*args, **kwargs):
    return subprocess.run(args, check=True, encoding="utf-8", errors="replace", **kwargs)


def certificates(folder):
    openssl = shutil.which("openssl") or r"C:\Program Files\Git\usr\bin\openssl.exe"

    def generate(*args):
        run(openssl, *args, cwd=folder, capture_output=True)

    generate("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
             "-subj", "/CN=Wasmd test CA", "-addext", "basicConstraints=critical,CA:TRUE",
             "-keyout", "ca.key", "-out", "ca.pem")
    generate("req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost",
             "-keyout", "server.key", "-out", "server.csr")
    (folder / "extensions").write_text(
        "subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n", encoding="ascii")
    generate("x509", "-req", "-in", "server.csr", "-extfile", "extensions",
             "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
             "-days", "1", "-out", "server.crt")
    public = folder / "mount"
    public.mkdir()
    (public / "server.pem").write_bytes(
        (folder / "server.crt").read_bytes() + (folder / "server.key").read_bytes())
    shutil.copyfile(folder / "ca.pem", public / "ca.pem")
    return public


@dataclass(frozen=True)
class MongoServer:
    name: str
    port: str
    certs: Path
    password: str = field(repr=False)

    def shell(self, js):
        # The container already has both credentials. Keep them out of argv.
        return run("docker", "exec", self.name, "mongosh", "--quiet", "--eval", js,
                   capture_output=True, timeout=30).stdout.strip()


@contextmanager
def mongodb(folder):
    certs = certificates(folder)
    name = "wasmd-test-" + secrets.token_hex(6)
    env = dict(os.environ, MONGO_USERNAME="probe", MONGO_PASSWORD=secrets.token_hex(16),
               MONGO_INITDB_ROOT_USERNAME="bootstrap", MONGO_INITDB_ROOT_PASSWORD=secrets.token_hex(16))
    (certs / "init.js").write_text(
        "db.getSiblingDB('admin').createUser({user:'probe',pwd:process.env.MONGO_PASSWORD,"
        "roles:[{role:'readWrite', db:'wasmd_demo'}], mechanisms:['SCRAM-SHA-256']})",
        encoding="ascii")

    run("docker", "run", "--rm", "-d", "--name", name,
        "--publish", "127.0.0.1::27017", "--mount", f"type=bind,source={certs},target=/certs,readonly",
        "--mount", f"type=bind,source={certs / 'init.js'},target=/docker-entrypoint-initdb.d/init.js,readonly",
        "-e", "MONGO_INITDB_ROOT_USERNAME", "-e", "MONGO_INITDB_ROOT_PASSWORD", "-e", "MONGO_PASSWORD",
        "mongo:8.0", "--networkMessageCompressors", "zlib", "--tlsMode", "allowTLS", "--tlsCertificateKeyFile",
        "/certs/server.pem", "--tlsCAFile", "/certs/ca.pem", "--tlsAllowConnectionsWithoutCertificates", env=env,
        capture_output=True)
    try:
        port = run("docker", "port", name, "27017/tcp", capture_output=True).stdout.strip().split(":")[-1]
        server = MongoServer(name, port, certs, env["MONGO_PASSWORD"])
        for _ in range(30):
            try:
                server.shell("db.getSiblingDB('admin').auth('probe', process.env.MONGO_PASSWORD);"
                             "if (!db.adminCommand({connectionStatus:1})"
                             ".authInfo.authenticatedUsers.length) quit(1)")
                break
            except subprocess.CalledProcessError:
                time.sleep(0.5)
        else:
            raise RuntimeError("MongoDB did not start")

        yield server
    finally:
        run("docker", "stop", "--timeout", "3", name, capture_output=True)
