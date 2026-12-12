# Rust HTTP handlers for Wasmd

Use this crate in a `wasm32-wasip1` library. The host provides HTTP parsing,
the listener and request limits. The guest handles one request at a time on
each worker and returns one response. Each worker keeps a Tokio current-thread
runtime and a separate value of your state type between calls under
`--lifecycle persistent`.

## A counter service

For a crate in `examples/counter`, use this `Cargo.toml`.

```toml
[package]
name = "counter"
version = "0.1.0"
edition = "2024"

[workspace]

[lib]
crate-type = ["cdylib"]

[dependencies]
wasmd-http = { path = "../../bindings/rust/wasmd-http" }
```

Put the following in `src/lib.rs`.

```rust
use wasmd_http::{Request, Response};

#[derive(Default)]
struct App {
    calls: u64,
}

async fn handle(app: &mut App, request: Request) -> Response {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/count") => {
            app.calls += 1;
            Response::json(200, &app.calls)
        }
        ("POST", "/echo") => Response::new(200, request.body)
            .header("content-type", "application/octet-stream"),
        _ => Response::text(404, "missing route"),
    }
}

wasmd_http::export!(App, handle);
```

From the project directory, build the guest and serve it with a Wasmd CLI
that includes the `wasmd_http_v1` imports.

```sh
rustup target add wasm32-wasip1
cargo build --release --target wasm32-wasip1
wasmd run target/wasm32-wasip1/release/counter.wasm \
  -p 127.0.0.1:8080:8080 --lifecycle persistent --workers 1
```

Call `curl http://127.0.0.1:8080/count` twice to see the counter advance.
Use `cargo test` with `Worker::new(App::default())` and
`worker.call(request, handle)` to exercise the same stateful dispatch on a
native target.

## State and concurrency

Initialize long-lived clients lazily inside the async handler so their tasks
are attached to the worker runtime. Tokio makes progress while requests run.
Background tasks do not execute during idle intervals. Different workers are
isolated, and replacement or restart loses local state. Use a database for
durable data. Never store request secrets across calls. See the
[MongoDB service](../../../examples/mongodb-http/) for a complete example.

## ABI

The `export!` macro exports `wasmd_http_handle() -> ()`. It requires an app
state implementing `Default` and an async function taking `&mut App` and an
owned `Request`. Input and output use separate UTF-8 JSON metadata and raw
body bytes in the guest's exported memory. All import arguments and return
values are i32 in module `wasmd_http_v1`.

| Import | Result |
| --- | --- |
| `request_head(ptr, capacity)` | Required metadata size in bytes. Copies when the buffer fits. |
| `request_body(ptr, capacity)` | Same operation for the binary body. |
| `respond(head_ptr, head_len, body_ptr, body_len)` | Copies both buffers. Returns zero on success. |

Pass zero capacity to get the size before allocating the buffer. When capacity
is too small the host leaves the buffer unchanged. Invalid memory access or
an import called outside the handler traps. Request metadata has `method`, `path`, `query`
and `headers`. Response metadata has `status` and `headers`. Header maps use
string keys and values. `Request::json()` decodes the body using Serde.
`Response::json()` returns HTTP 500 if encoding fails.

Send exactly one response with status 200 through 599. Use ASCII header
values and leave framing and connection management to the host. In
particular, sending `Content-Length`, `Transfer-Encoding` or `Connection`
causes a trap. The host commits the staged response only after the handler
returns successfully. See [worker lifetimes and failure handling](../../../docs/M20_INSTANCE_LIFECYCLE.md#persistent-core-http-workers).
