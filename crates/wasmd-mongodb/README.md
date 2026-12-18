# MongoDB Rust driver for Wasmd

This package re-exports the public API of the
[MongoDB Rust driver 2.8.2](https://docs.rs/mongodb/2.8.2/mongodb/).
It supports `wasm32-wasip3` and `wasm32-wasip2` and requires the [Wasmd network imports](../../docs/network.md).
The WASI transport uses [wasmd-net](../wasmd-net/). BSON, the wire protocol,
server selection, authentication, compression and the pool run inside Wasm.

## Use in another Rust project

For Preview 3 use Rust 1.100+ and install the target with
`rustup target add wasm32-wasip3 --toolchain stable`. The Wasmd
repository includes the [adapted driver](driver/) and its [Apache-2.0
license](driver/LICENSE). Cargo builds these sources directly. Python and a
separate MongoDB source download are unnecessary for application builds.

The bundled driver pins BSON 2.13.0 for a compatible WASI randomness
backend. Use its `mongodb::bson` re-export to keep document types aligned.
The driver package version remains `2.8.2`. Once the Wasmd 0.5.1 tag is
available, use the same Git dependency for both Preview 2 and Preview 3.

```toml
[dependencies]
mongodb = { package = "wasmd-mongodb-driver", git = "https://github.com/liusha-com/wasmd.git", tag = "v0.5.1" }
tokio = { version = "1", features = ["rt", "time", "macros"] }
```

For a local checkout next to the application, replace just the `mongodb`
line. Keep the Wasmd workspace intact so Cargo can resolve the shared settings.

```toml
mongodb = { package = "wasmd-mongodb-driver", path = "../wasmd/crates/wasmd-mongodb" }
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

Compile with `cargo +stable build --release --target wasm32-wasip3`. For a persistent
HTTP service, retain the current-thread Tokio runtime and a single `Client`
for the lifetime of each instance. Clone the client handle for requests.
Call `shutdown` only when the application has finished using the pool.
Each worker has an independent pool. Include all workers and monitoring
sockets when choosing `maxPoolSize`. The host caps descriptors per context.

`options_from_env()` is optional. It accepts a `MONGO_URI` or the
[individual environment variables](../../examples/mongodb-official/README.md#connect).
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

To upgrade, update the Git tag or local checkout, refresh the application's
lockfile and rebuild each guest that links the driver, including separately
deployed workers. Update any pinned guest digest in `wasmd.yaml`. Applications
can keep an outer shutdown deadline for other pending resources such as
cursors and sessions. From the application directory, run

```sh
cargo +stable build --locked --release --target wasm32-wasip3
```

Replacing the Wasmd executable alone leaves the old driver inside existing
Wasm files.

The following regression builds a locked `wasm32-wasip3` guest and runs it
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
uses a separate seed grant. See the [runnable example and limitations](../../examples/mongodb-official/).

## Test guest options and socket timing

With a release build of Wasmd on your PATH, run from the workspace root

```sh
CARGO_TARGET_WASM32_WASIP3_RUNNER="wasmd run --timeout-ms 60000" \
  cargo +stable test -p wasmd-mongodb-driver --locked --target wasm32-wasip3 --release --lib -- -- --test-threads=1
```

The timer tests use a paused Tokio clock to simulate
an hour of inactivity, stalled transfers, and independent read/write progress.
These tests need no network access.

## Verify or regenerate the bundled sources

Maintainers can reproduce `driver/` with Python 3.11+ from this directory.
The generator verifies the SHA-256 of the official `mongodb-2.8.2.crate`
archive before applying the WASI adaptations and copying the files in
[`adapter/`](adapter/). The port also adjusts BSON document serialization,
the topology diff lifetime, optional encryption code and zlib matching.

```sh
python3 prepare.py --check /path/to/mongodb-2.8.2.crate
python3 prepare.py /path/to/mongodb-2.8.2.crate
```

The first command compares the complete driver tree without writing it.
The second regenerates the sources after adapter or generator changes.
Omitting the archive path reuses an existing archive in `.generated/` or
fetches it from crates.io. Review the resulting diff and keep `driver/`
in sync with the generator, including the original license.
