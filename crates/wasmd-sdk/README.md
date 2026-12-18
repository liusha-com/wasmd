# Wasmd Rust guest SDK

`wasmd-sdk` exposes the Rust APIs for Wasmd components through a
single Cargo dependency. Use Rust 1.100+ for Preview 3, or Rust 1.88+
for Preview 2. For a project beside a Wasmd
checkout, add the following to the application's `Cargo.toml`.

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
wasmd-sdk = { path = "../wasmd/crates/wasmd-sdk", features = ["mongodb"] }
```

Wasmd 0.5.1 supports both Preview 2 and Preview 3. Once the release tag is
available, pin the SDK in your application's `Cargo.toml`.

```toml
[dependencies]
wasmd-sdk = { git = "https://github.com/liusha-com/wasmd.git", tag = "v0.5.1", features = ["mongodb"] }
```

| Feature | Module | Target | Contents |
| --- | --- | --- | --- |
| `http` (default) | `wasmd_sdk::http` | Native tests, `wasm32-wasip2` and `wasm32-wasip3` | [Request, Response, export!, export_async!](../wasmd-http/) |
| `net` | `wasmd_sdk::net` | `wasm32-wasip2` and `wasm32-wasip3` | [DNS, TCP and TLS guest imports](../wasmd-net/) |
| `mongodb` | `wasmd_sdk::mongodb` | `wasm32-wasip2` and `wasm32-wasip3` | [Bundled MongoDB Rust Driver 2.8.2 WASI port](../wasmd-mongodb/) and `ClientPool` |

For a [Preview 3 HTTP service](../../examples/wasip3-http/), use
`wasip3::http::service::export!` on Rust 1.100 or newer. The standard handler
needs no SDK. For Wasmd-specific DNS, TCP or TLS imports on Preview 3, use
the current checkout with `default-features = false, features = ["net"]` and
grant only the required destinations. To reuse a MongoDB pool across
requests, use the [stateful SDK service](../../examples/mongodb-http/)
with `lifecycle: persistent`. Each instance retains its own Tokio runtime.

The driver pins `bson = "=2.13.0"` to avoid the incompatible `getrandom 0.3`
dependency on Preview 3. Import BSON types from `wasmd_sdk::mongodb::bson`.
If a project requires BSON 2.14+ directly, review that dependency before
upgrading the SDK.

Enable `net` when calling socket APIs directly. The driver already depends on
its own network transport. For a command guest without HTTP, select
`default-features = false`. Native builds omit the WASI transport and driver
even with all features enabled. Guard application code importing those modules
with `#[cfg(all(target_os = "wasi", not(target_env = "p1")))]`.

The SDK provides the
[Wasmd WIT interfaces](../wasmd-meta/guest.wit) for HTTP and network
access alongside the component's standard WASI interfaces. Rebuild the guest
and use a matching Wasmd runtime. For a direct network client,
`stream.descriptor()` is a Wasmd network handle. Keep it within the SDK's
network and readiness functions. Passing it to `std::fs::File` or libc could
operate on an unrelated file in the component's file descriptor table.

## Share one MongoDB client per instance

Use `src/lib.rs` for the HTTP handler. The SDK initializes the client inside
the guest's Tokio runtime on the first database request. The async handler
takes shared state and an owned request.

```rust
use std::rc::Rc;
use wasmd_sdk::{
    http::{self, Request, Response},
    mongodb::{ClientPool, bson::doc, error::Result},
};

#[derive(Default)]
struct State {
    mongo: ClientPool,
}

async fn ping(pool: &ClientPool) -> Result<()> {
    let client = pool.client().await?;
    client.database("jobs").run_command(doc! { "ping": 1 }, None).await?;
    Ok(())
}

async fn handle(state: Rc<State>, request: Request) -> Response {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/ping") => match ping(&state.mongo).await {
            Ok(()) => Response::text(200, "ok"),
            Err(_) => Response::text(503, "database unavailable"),
        },
        _ => Response::text(404, "missing route"),
    }
}

http::export_async!(State, handle);
```

For a local test MongoDB without authentication, set `MONGO_URI` in the
parent environment and grant access only to the loopback endpoint.
Replace `my_api.wasm` with your compiled library's name.

```sh
rustup target add wasm32-wasip3 --toolchain stable
cargo +stable build --release --target wasm32-wasip3
export MONGO_URI='mongodb://localhost:27017/jobs?directConnection=true&maxPoolSize=2&minPoolSize=0&connectTimeoutMS=10000&serverSelectionTimeoutMS=15000&socketTimeoutMS=15000&compressors=zlib'
wasmd run target/wasm32-wasip3/release/my_api.wasm \
  -p 127.0.0.1:8080:8080 --lifecycle persistent \
  --allow-tcp localhost:27017 --inherit-env MONGO_URI \
  --timeout-ms 180000
```

Call `curl -f http://127.0.0.1:8080/ping` twice. For a remote deployment
enable TLS in the URI and grant each allowed endpoint with `--allow-tls`.
See the [network guide](../../docs/network.md) for private CAs and
DNS seed discovery. A successful ping checks database reachability. Check
the intended collection explicitly to verify application permissions.

## Configure the pool

Keep a `ClientPool` in state for the lifetime of each instance. The driver
owns the physical connections. `pool.client().await?` returns a clone of the
shared handle, so each request can drop its own copy. Only one initialization
attempt runs at a time. If loading settings or creating the client fails,
a later call can retry. No outer `OnceCell` or global static is needed.

| Constructor | Configuration source |
| --- | --- |
| `ClientPool::new()` or `Default::default()` | [options_from_env()](../wasmd-mongodb/) reads `MONGO_URI` or individual guest settings |
| `ClientPool::from_uri(uri)` | Parse the supplied connection string lazily and redact parser errors |
| `ClientPool::with_options(options)` | A prepared `mongodb::options::ClientOptions` |
| `ClientPool::with_options_fn(load)` | A retryable async function or closure returning `mongodb::error::Result<ClientOptions>` |

For application-specific defaults, preserve settings explicitly supplied in
the URI. A custom loader can also normalize the URI or use a different
environment variable. Avoid logging raw connection strings and parser errors.

```rust
use std::time::Duration;
use wasmd_sdk::mongodb::{self, ClientPool, options::ClientOptions};

async fn settings() -> mongodb::error::Result<ClientOptions> {
    let mut options = mongodb::options_from_env().await?;
    options.max_pool_size.get_or_insert(2);
    options.connect_timeout.get_or_insert(Duration::from_secs(10));
    options.server_selection_timeout.get_or_insert(Duration::from_secs(15));
    Ok(options)
}

fn custom_pool() -> ClientPool {
    ClientPool::with_options_fn(settings)
}
```

`pool.get()` returns `Option<&Client>` without starting initialization.
`pool.credentials_configured()` returns `None` before initialization and
`Some(bool)` afterward. It reports the presence of credentials only.
To get the database name from the URI, use
`client.default_database().map(|db| db.name().to_owned())`.

Each worker has an independent pool. Size `maxPoolSize` per server and worker
and allow for monitoring sockets. A worker restart loses the client and its
connections. For serial handlers, use `http::export!` with `&mut State`
and select the persistent lifecycle for reuse. For a command with an
explicit end of life, call `pool.shutdown().await` after requests and cursors
have finished. Closing a shared client during a request invalidates the
other handles.

## Verify the SDK

Run these commands from the workspace root. The native tests exercise both HTTP
handlers. The guest tests exercise client initialization without granting
database access.

```sh
cargo test -p wasmd-sdk --locked
cargo +stable check -p wasmd-sdk --target wasm32-wasip3 --all-features --locked
CARGO_TARGET_WASM32_WASIP3_RUNNER="wasmd run --timeout-ms 60000" \
  cargo +stable test -p wasmd-sdk --target wasm32-wasip3 --release --locked --all-features --test client_pool -- -- --test-threads=1
```
