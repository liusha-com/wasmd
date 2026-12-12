# MongoDB Rust driver inside a WASI guest

[prepare.py](prepare.py) invokes the [reusable WASI driver package](../../bindings/rust/wasmd-mongodb/).
It verifies the SHA-256 digest of the [official mongodb 2.8.2 source](https://crates.io/crates/mongodb/2.8.2)
and prepares the Apache-2.0 driver under `bindings/rust/wasmd-mongodb/.generated/mongodb`.
The guest links that driver and [wasmd-net](../../bindings/rust/wasmd-net/).
The host never receives a MongoDB command through a database-specific import.
BSON, the wire protocol, authentication, driver pool and server selection run
in Wasm. The executable uses Tokio's single-thread runtime.

## Build

Run these commands from the repository root with Rust 1.85.1, Python 3.11+
and Cargo installed. The generated directory stays outside source control.
You can pass a local copy of `mongodb-2.8.2.crate` to the script for offline use.
The digest check still applies.

```sh
rustup target add wasm32-wasip1
python3 examples/mongodb-official/prepare.py
cargo build --locked --release --target wasm32-wasip1 --manifest-path examples/mongodb-official/Cargo.toml
cargo build --locked --release -p wasmd-cli
guest=examples/mongodb-official/target/wasm32-wasip1/release/wasmd-mongodb-official.wasm
target/release/wasmd validate "$guest"
```

## Connect

For a TLS server, set `MONGO_USERNAME` and `MONGO_PASSWORD` in the parent
environment. Grant only the endpoint the driver uses. Omit `--tls-ca` to use
system roots. The guest cannot turn off certificate or hostname verification.

```sh
target/release/wasmd run --async --allow-tls db.example.org:27017 \
  --tls-ca ca.pem -e MONGO_HOST=db.example.org \
  --inherit-env MONGO_USERNAME --inherit-env MONGO_PASSWORD "$guest"
```

For a local development server without authentication or TLS, run

```sh
target/release/wasmd run --allow-tcp localhost:27017 -e MONGO_TLS=false "$guest"
```

The default operation is `ping`. Add `-e MONGO_INSERT=1` to insert a document
with a fresh ObjectId, fetch it by ID and check the returned value. This leaves
one document in `wasmd_demo.wasmd_probe` on each successful run.

| Guest variable | Default and meaning |
| --- | --- |
| `MONGO_HOST`, `MONGO_PORT` | `localhost`, `27017` for the single-server builder |
| `MONGO_TLS` | `true`. Set to `false` only for a plaintext server |
| `MONGO_ZLIB` | Set to `true` to request zlib or `false` to turn it off. By default the URI controls compression |
| `MONGO_USERNAME`, `MONGO_PASSWORD` | Omit both for anonymous access |
| `MONGO_AUTH_DB` | `admin` |
| `MONGO_DATABASE` | URI database, falling back to `wasmd_demo` |
| `MONGO_URI` | If supplied, replaces the builder, including credentials and TLS settings |

For a replica set or DNS seed list, pass the connection string via
`--inherit-env MONGO_URI`. Use `tls=true` with a standard `mongodb://` URI
when the server requires TLS. A `mongodb+srv://cluster.example.org/` URI
needs a DNS grant for its seed name and separate connection grants for
every node it may use. For example, given two advertised TLS nodes, run

```sh
target/release/wasmd run --async --inherit-env MONGO_URI \
  --allow-dns cluster.example.org \
  --allow-tls node1.example.org:27017 --allow-tls node2.example.org:27017 "$guest"
```

The driver checks the parent domain of SRV answers and parses TXT options.
A DNS change cannot enlarge the endpoint grants. Refresh grants if the server
list changes. See [network permissions](../../docs/network.md).

## Port scope

The generated crate keeps upstream driver code and replaces the native
transport, trust configuration and resolver calls. Its [stream adapter](../../bindings/rust/wasmd-mongodb/adapter/stream.rs)
implements Tokio AsyncRead and AsyncWrite on nonblocking WASI descriptors.
When a socket would block, each pending direction reuses a Tokio timer with
a bounded retry interval of 1 to 32 ms.
Connection establishment and DNS suspend the guest until the host responds.
The adapter accepts the default verified TLS settings. Configure private
roots on the host. The driver can negotiate zlib using a pure Rust codec.
Client certificates, Unix sockets, custom resolver providers, optional cloud
authentication, client-side encryption, Snappy and Zstandard are
outside this port. Treat this pinned source port as experimental. Recheck
upstream changes and regenerate the source before upgrading.

## Isolated integration test

With Docker and OpenSSL available, run

```sh
python3 scripts/test-mongodb.py target/release/wasmd "$guest"
```

To check the [Compose permissions](../../docs/compose.md#outbound-network-permissions)
through a temporary `wasmd.yaml`, run

```sh
python3 scripts/test-mongodb.py --compose target/release/wasmd "$guest"
```

The test binds a temporary MongoDB 8 instance to a random loopback port,
creates an ephemeral user restricted to the test database, rejects an
untrusted certificate and an incorrect hostname, then checks authenticated
inserts and reads over TLS and TCP. It counts documents with mongosh and
removes the container and test certificates on exit. SCRAM password derivation
in the interpreter can take tens of seconds. Use a release build of Wasmd.
