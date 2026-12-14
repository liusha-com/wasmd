"""Prepare the checksum-pinned MongoDB 2.8.2 source tree for wasm32-wasip1."""
import hashlib
import io
from pathlib import Path, PurePosixPath
import sys
import tarfile
import urllib.request

ROOT = Path(__file__).resolve().parent
OUT = ROOT / ".generated"
DRIVER = OUT / "mongodb"
VERSION = "mongodb-2.8.2"
DIGEST = "ef206acb1b72389b49bc9985efe7eb1f8a9bb18e5680d262fac26c07f44025f1"


def sources():
    OUT.mkdir(exist_ok=True)
    archive = OUT / (VERSION + ".crate")
    if len(sys.argv) > 1:
        data = Path(sys.argv[1]).read_bytes()
    elif archive.exists():
        data = archive.read_bytes()
    else:
        with urllib.request.urlopen(
            f"https://static.crates.io/crates/mongodb/{VERSION}.crate", timeout=60
        ) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != DIGEST:
        raise ValueError("mongodb crate checksum mismatch")
    if not archive.exists():
        archive.write_bytes(data)
    files = {}
    with tarfile.open(fileobj=io.BytesIO(data)) as package:
        for item in package:
            name = PurePosixPath(item.name).relative_to(VERSION)
            if ".." in name.parts:
                raise ValueError("unexpected driver archive path")
            if item.isfile() and (name.parts[0] == "src" or name.name in (
                "Cargo.toml.orig", "LICENSE", "README.md"
            )):
                files[name.as_posix()] = package.extractfile(item).read()
    return files


def prepare():
    files = sources()

    def replace(file, start, end, replacement=""):
        key = "src/" + file
        source = files[key].decode()
        left = source.index(start)
        right = source.index(end, left + len(start)) if end else len(source)
        files[key] = (source[:left] + replacement + source[right:]).encode()

    # Retain the upstream non-optional dependencies except native networking.
    original = files["Cargo.toml.orig"].decode()
    deps = original.split("[dependencies]\n")[1].split("[dependencies.async-std]")[0]
    native = {"rustls-pemfile", "socket2", "trust-dns-proto", "trust-dns-resolver", "webpki-roots"}
    selected = [line for line in deps.splitlines()
                if "optional = true" not in line and line.split(" ")[0] not in native]
    manifest = original.split("[features]")[0] + """
[features]
default = ["tokio-runtime"]
tokio-runtime = ["tokio/rt", "tokio/time", "serde_bytes"]
zlib-compression = ["dep:flate2"]

[dependencies]
wasmd-net = { path = "../../../wasmd-net" }
flate2 = { version = "1.0", default-features = false, features = ["rust_backend"], optional = true }
""" + "\n".join(selected) + "\n"
    for dep in ("pbkdf2", "serde", "serde_bytes", "tokio", "tokio-util", "uuid"):
        heading = f"[dependencies.{dep}]"
        manifest += heading + original.split(heading)[1].split("\n\n")[0] + "\n"
    # Keep upstream cfg names for the optional features excluded from this port.
    manifest += """
[lints.rust]
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(feature, values(any()))', 'cfg(mongodb_internal_tracking_arc)'] }
"""
    files["Cargo.toml"] = manifest.encode()
    # The topology has finished processing updates. Release their pending
    # acknowledgments before waiting for the monitors that sent them.
    closing = "            // indicate to the topology watchers that the topology is no longer alive"
    replace("sdam/topology.rs", closing, "\n",
            "            drop(self.update_receiver);\n" + closing)
    replace("runtime.rs", "mod resolver;", "pub(crate) mod stream;", "mod timing;\n")
    replace("runtime.rs", "    resolver::AsyncResolver,", "    stream::AsyncStream,")
    replace("runtime.rs", "net::SocketAddr, ", "time::Duration")
    replace("runtime.rs", "use crate::{error::Result, options::ServerAddress};",
            "#[cfg", "use crate::error::Result;\n")
    replace("runtime.rs", "pub(crate) async fn resolve_address(", None)
    # The pool runs only while a persistent guest is in block_on. Skip missed
    # maintenance ticks instead of replaying the entire idle period.
    replace("runtime.rs", "tokio::time::interval(duration)", "\n",
            "timing::maintenance_interval(duration)")
    replace("error.rs", "    pub(crate) fn from_resolve_error(", "    pub(crate) fn is_non_timeout")

    # 2.8.2 already parses socketTimeoutMS. Forward it only to pool connections.
    # The topology monitor has its own timeout for long, awaitable hello calls.
    establish = "cmap/establish.rs"
    replace("client/options.rs", "`socketTimeoutMS`: unsupported", "\n",
            "`socketTimeoutMS`: WASI application socket I/O inactivity timeout")
    replace(establish, "connect_timeout: Duration,", "\n",
            "connect_timeout: Duration,\n    socket_timeout: Option<Duration>,")
    replace(establish, "connect_timeout: Option<Duration>,", "\n",
            "connect_timeout: Option<Duration>,\n    socket_timeout: Option<Duration>,")
    replace(establish, "connect_timeout: opts.connect_timeout,", "\n",
            "connect_timeout: opts.connect_timeout,\n            socket_timeout: opts.socket_timeout,")
    replace(establish, "            connect_timeout,", "\n",
            "            connect_timeout,\n            socket_timeout: options.socket_timeout,")
    replace(establish, "async fn make_stream(", " -> Result<AsyncStream>",
            "async fn make_stream(&self, address: ServerAddress, socket_timeout: Option<Duration>)")
    replace(establish, ".make_stream(address)", "\n", ".make_stream(address, self.socket_timeout)")
    replace(establish, ".make_stream(address.clone())", ".await", ".make_stream(address.clone(), None)")
    replace(establish, "AsyncStream::connect(address,", "\n",
            "AsyncStream::connect(address, self.tls_config.as_ref(), self.connect_timeout, socket_timeout),")
    replace("client/options/resolver_config.rs", "use trust_dns_resolver", None,
            "/// The host chooses the system resolver on WASI.\n"
            "#[derive(Clone, Debug, PartialEq)]\npub struct ResolverConfig { pub(crate) inner: () }\n")
    # Keep the driver's parent-domain validation, TTL and TXT option parsing.
    replace("srv.rs", "use trust_dns_proto", "#[derive(Debug)]", """
use crate::{error::{ErrorKind, Result}, options::ServerAddress};
pub(crate) struct SrvResolver;
""")
    replace("srv.rs", "pub(crate) async fn new(", "    pub(crate) async fn resolve_client_options",
            "pub(crate) async fn new(_: Option<()>) -> Result<Self> { Ok(Self) }\n\n")
    replace("srv.rs", "let lookup_hostname", "let mut srv_addresses",
            "let srv_lookup = wasmd_net::mongodb_srv(original_hostname)?;\n        ")
    replace("srv.rs", "for record in srv_lookup", "let mut address", """
        for record in srv_lookup {
            let hostname = record.target;
            let port = Some(record.port);
            """)
    replace("srv.rs", "record.ttl()", ");", "record.ttl")
    replace("srv.rs", "let txt_records_response =", "let mut txt_records =",
            "let txt_records_response = wasmd_net::dns_txt(original_hostname)?;\n        ")
    replace("srv.rs", "let txt_data:", "for option_pair",
            "let txt_string = String::from_utf8_lossy(txt_record);\n\n        ")
    for name in ("stream.rs", "timing.rs", "tls_rustls.rs"):
        files["src/runtime/" + name] = (ROOT / "adapter" / name).read_text(encoding="utf-8").encode()

    # Do not invalidate cached driver builds when another guest prepares the same port.
    for name, data in files.items():
        path = DRIVER / name
        if path.is_file() and path.read_bytes() == data:
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)


if __name__ == "__main__":
    prepare()
