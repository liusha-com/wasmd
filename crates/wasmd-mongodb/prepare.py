"""Regenerate or verify the checked-in WASI port of MongoDB 2.8.2."""
import argparse
import hashlib
import io
from pathlib import Path, PurePosixPath
import tarfile
import urllib.request

ROOT = Path(__file__).resolve().parent
DRIVER = ROOT / "driver"
VERSION = "mongodb-2.8.2"
DIGEST = "ef206acb1b72389b49bc9985efe7eb1f8a9bb18e5680d262fac26c07f44025f1"


def sources(archive):
    # Reuse an older checkout's cached archive without changing its contents.
    cached = ROOT / ".generated" / (VERSION + ".crate")
    if archive is not None or cached.exists():
        data = (archive or cached).read_bytes()
    else:
        with urllib.request.urlopen(
            f"https://static.crates.io/crates/mongodb/{VERSION}.crate", timeout=60
        ) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != DIGEST:
        raise ValueError("mongodb crate checksum mismatch")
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


def prepare(archive):
    files = sources(archive)

    def replace(file, start, end, replacement=""):
        key = "src/" + file
        source = files[key].decode()
        left = source.index(start)
        right = source.index(end, left + len(start)) if end else len(source)
        files[key] = (source[:left] + replacement + source[right:]).encode()

    # Retain the upstream non-optional dependencies except native networking
    # and BSON, whose WASI-compatible release is selected below.
    original = files["Cargo.toml.orig"].decode()
    deps = original.split("[dependencies]\n")[1].split("[dependencies.async-std]")[0]
    excluded = {"bson", "rustls-pemfile", "socket2", "trust-dns-proto", "trust-dns-resolver", "webpki-roots"}
    selected = [line for line in deps.splitlines()
                if "optional = true" not in line and line.split(" ")[0] not in excluded]
    manifest = original.split("[features]")[0] + """
[features]
default = ["tokio-runtime"]
tokio-runtime = ["tokio/rt", "tokio/time", "serde_bytes"]
zlib-compression = ["dep:flate2"]

[dependencies]
wasmd-net = { path = "../../wasmd-net", version = "0.1.0" }
# BSON 2.14+ uses rand 0.9 and getrandom 0.3, which rejects wasm32-wasip3.
# 2.13 uses the same WASI-backed rand 0.8 as this driver.
bson = "=2.13.0"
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

    # Keep this port compatible with the pinned Rust and BSON versions.
    replace("sdam/description/topology.rs", "Option<TopologyDescriptionDiff>", " {",
            "Option<TopologyDescriptionDiff<'a>>")
    # The update loop has stopped. Drop queued acknowledgments before waiting
    # for monitors, including updates sent while the pools were shutting down.
    replace("sdam/topology.rs", "            // indicate to the topology watchers", "\n",
            "            // Release monitors waiting for an acknowledgment before joining them.\n"
            "            drop(self.update_receiver);\n"
            "            // indicate to the topology watchers that the topology is no longer alive")
    # BSON's document serializer is human-readable by default. The raw path is not.
    replace("serde_util.rs", "use bson::SerializerOptions;", "use serde::{")
    replace("serde_util.rs", "let doc = bson::to_document_with_options(", "        RawDocumentBuf",
            "let doc = bson::to_document(doc)?;\n")
    # RawOutput is only used by the optional encryption state machine.
    replace("operation.rs", "mod raw_output;", "\n",
            '#[cfg(feature = "in-use-encryption-unstable")]\nmod raw_output;')
    # The WASI manifest only exposes zlib. Keep the existing feature guard.
    replace("compression.rs", "        if let Compressor::Zlib {", "    }\n\n    pub(crate) fn parse_str",
            "        {\n"
            "            let Compressor::Zlib { level: zlib_level } = self;\n"
            "            *zlib_level = if level == -1 { None } else { Some(level) };\n"
            "        }\n")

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

    # Normalize trailing whitespace in Rust sources only. Preserve the license verbatim.
    for name, data in files.items():
        if name.endswith(".rs"):
            files[name] = b"\n".join(line.rstrip() for line in data.rstrip().splitlines()) + b"\n"
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, nargs="?", help="local mongodb-2.8.2.crate")
    parser.add_argument("--check", action="store_true", help="verify driver/ without writing files")
    args = parser.parse_args()
    files = prepare(args.archive)
    changed = []
    for name, data in files.items():
        path = DRIVER / name
        if path.is_file() and path.read_bytes().replace(b"\r\n", b"\n") == data:
            continue
        if args.check:
            changed.append(name)
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    if args.check:
        for path in DRIVER.rglob("*"):
            name = path.relative_to(DRIVER).as_posix()
            if name == "Cargo.lock" or name.startswith("target/"):
                continue
            if path.is_file() and name not in files:
                changed.append(name)
        if changed:
            raise SystemExit("Driver differs from the pinned sources: " + ", ".join(sorted(changed)))


if __name__ == "__main__":
    main()
