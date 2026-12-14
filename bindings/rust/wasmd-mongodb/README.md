# MongoDB Rust driver for Wasmd

This standalone path dependency re-exports the public API of the
[MongoDB Rust driver 2.8.2](https://docs.rs/mongodb/2.8.2/mongodb/).
It targets `wasm32-wasip1` and requires the [Wasmd network imports](../../../docs/network.md).
The WASI transport uses [wasmd-net](../wasmd-net/). BSON, the wire protocol,
server selection, authentication, compression and the pool run inside Wasm.

## Prepare once per checkout

From the Wasmd repository root, run

```sh
rustup target add wasm32-wasip1
python3 bindings/rust/wasmd-mongodb/prepare.py
```

Python 3.11+ downloads the official Apache-2.0 source archive, checks its pinned
SHA-256 digest and generates `.generated/mongodb` beneath this directory. To
use an offline copy, pass the path to `mongodb-2.8.2.crate` as the sole argument.
The generated dependency and its upstream license stay local. Rerun the script
after any changes to the adapters. Keep this directory and its sibling
`wasmd-net` together when relocating the package.

## Use in another Rust project

For an application next to the Wasmd repository, add these dependencies to
the application's `Cargo.toml`. Adjust the path relative to that manifest.

```toml
[dependencies]
mongodb = { package = "wasmd-mongodb-driver", path = "../wasmd/bindings/rust/wasmd-mongodb" }
tokio = { version = "1", features = ["rt", "time", "macros"] }
```

```rust
use mongodb::{Client, bson::doc};

#[tokio::main(flavor = "current_thread")]
async fn main() -> mongodb::error::Result<()> {
    let options = mongodb::options_from_env().await?;
    let client = Client::with_options(options)?;
    client.database("demo").run_command(doc! { "ping": 1 }, None).await?;
    client.shutdown().await;
    Ok(())
}
```

Compile with `cargo build --release --target wasm32-wasip1`. For a persistent
HTTP service, retain the current-thread Tokio runtime and a single `Client`
for the lifetime of each instance. Clone the client handle for requests.
Call `shutdown` only when the application has finished using the pool.
Each worker has an independent pool. Include all workers and monitoring
sockets when choosing `maxPoolSize`. The host caps descriptors per context.

`options_from_env()` is optional. It accepts a `MONGO_URI` or the
[individual environment variables](../../../examples/mongodb-official/README.md#connect).
Call `ClientOptions::parse` or use the typed builder directly for custom
configuration. The host must authorize each TCP or TLS endpoint separately.
Use `--inherit-env` to keep credential values out of the command line.

## Client shutdown

In the original 2.8.2 topology worker, a monitor could submit an update while
the connection pools were shutting down. The worker stopped processing updates
and waited for that monitor to finish, while the monitor waited for its update
to be acknowledged. The Wasmd adapter drops the update receiver after the update
loop exits and before it joins the monitors. A guest can therefore call
`Client::shutdown().await` immediately after creating the client, including
when Wasmd denies the initial monitor connections.

To upgrade a vendored driver, copy the revised `prepare.py` from your reviewed
Wasmd revision. If your vendoring script pins the generator checksum, update
that pin after reviewing and merging any local adaptations. Run the generator
again, rebuild the guest with its lockfile, and replace the deployed Wasm
artifact. The official `mongodb-2.8.2.crate` archive and its SHA-256 pin stay
the same. Applications can keep an outer shutdown deadline for other pending
resources such as cursors and sessions.

For a checkout using the shared binding, run the following from the Wasmd
repository root, substituting the application's Cargo manifest and build
flags. Rebuild each binary or library that links the driver, including any
separately deployed worker. Update any pinned guest digest in `wasmd.yaml`.

```sh
python3 bindings/rust/wasmd-mongodb/prepare.py
cargo build --locked --release --target wasm32-wasip1 --manifest-path ../app/Cargo.toml
```

Replacing the Wasmd executable alone leaves the old driver inside existing
Wasm files.

The following regression builds a locked `wasm32-wasip1` guest and runs it
with a temporary Wasmd configuration and no network grants. It creates four
clients in succession, immediately shuts each one down, and checks that both
seed monitors reported denied connections and that shutdown completed within
five seconds each time. From the Wasmd repository root, run

```sh
python3 examples/mongodb-official/test-shutdown.py /path/to/wasmd
```

## Socket timeouts and idle workers

Set `socketTimeoutMS` in the MongoDB URI to limit how long a pending read
or write can go without progress. For example, the following URI allows 15
seconds of inactivity in each direction.

```text
mongodb://localhost:27017/demo?directConnection=true&socketTimeoutMS=15000
```

This WASI port connects the URI option parsed by 2.8.2 to the application
sockets, including the MongoDB handshake and authentication exchanges. Omit
it or set it to `0` for unlimited waits. Read and write timers are independent.
Each successful transfer resets its timer. A stalled transfer returns an
I/O timeout to the driver so it can discard the failed connection and apply
its normal retry rules. Idle pooled sockets have no pending transfer timer.
Topology monitors retain their own heartbeat deadlines.

Choose an interval longer than the longest expected gap between responses,
including slow queries and change stream waits. Use `connectTimeoutMS` for
TCP/TLS connection setup and `serverSelectionTimeoutMS` for server selection.
Allow extra time for authentication and retries in the Wasmd request deadline.
An I/O timeout cannot tell you whether the server applied a write.

Persistent worker runtimes pause between requests. When a worker resumes,
its pool skips missed maintenance ticks. The first request after a long idle
period can still encounter a stale connection and require reconnection.

## zlib negotiation

The package builds the driver's `zlib-compression` feature with the pure Rust
`flate2` backend. Enable negotiation in one of three ways.

- Add `compressors=zlib&zlibCompressionLevel=4` to a MongoDB URI.
- Set `MONGO_ZLIB=true` when calling `options_from_env()`. A URI's level is
  preserved. `MONGO_ZLIB=false` disables negotiation even for a URI.
- Assign `options.compressors = Some(vec![mongodb::options::Compressor::Zlib { level: None }]);`.

The server must also advertise zlib. The driver negotiates compression per
connection and only compresses eligible wire messages. DNS SRV/TXT support
uses a separate seed grant. See the [runnable example and limitations](../../../examples/mongodb-official/).

## Test guest options and socket timing

With a release build of Wasmd on your PATH, run in this directory

```sh
cargo test --target wasm32-wasip1 --release --lib --no-run
wasmd run target/wasm32-wasip1/release/deps/wasmd_mongodb_driver-*.wasm -- --test-threads=1
```

If the directory contains multiple test binaries, pass the exact executable
path printed by Cargo. The timer tests use a paused Tokio clock to simulate
an hour of inactivity, stalled transfers, and independent read/write progress.
These tests need no network access.
