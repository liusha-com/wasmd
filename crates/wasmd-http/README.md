# Rust HTTP handlers for Wasmd

Use this crate in a `wasm32-wasip3` or `wasm32-wasip2` library. The host provides HTTP parsing,
the listener and request limits. Choose one macro per component. Both macros
include the WIT metadata Rust needs when linking the component.

| Macro | Handler arguments | Concurrency in one instance |
| --- | --- | --- |
| `export!` | `&mut State, Request` | One request at a time |
| `export_async!` | `Rc<State>, Request` | Multiple requests can wait independently |

Each persistent instance keeps one Tokio current-thread runtime and its own
application state. Preview 3 gives each exported call a new task context.
The SDK therefore keeps the worker in the instance's private linear memory
so suspended requests and connections survive the next poll. Use the
standard single-threaded target without shared memory.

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
wasmd-http = { path = "../../crates/wasmd-http" }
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
that provides the `wasmd:guest/http-v1@1.0.0` interface.

```sh
rustup target add wasm32-wasip3 --toolchain stable
cargo +stable build --release --target wasm32-wasip3
wasmd run target/wasm32-wasip3/release/counter.wasm \
  -p 127.0.0.1:8080:8080 --lifecycle persistent
```

Call `curl http://127.0.0.1:8080/count` twice to see the counter advance.
Use `cargo test` with `Worker::new(App::default())` and
`worker.call(request, handle)` to exercise the same stateful dispatch on a
native target.

## Interleave requests in one instance

The [async counter](examples/async_counter.rs) assigns a sequence number on
entry. The slow route suspends for a second and lets other requests proceed.
From the repository root, run

```sh
cargo +stable build -p wasmd-http --locked --release --target wasm32-wasip3 --example async_counter
wasmd run target/wasm32-wasip3/release/examples/async_counter.wasm \
  -p 127.0.0.1:8080:8080 --lifecycle persistent
```

Use a second terminal to send overlapping requests to a fresh instance.

```sh
base=http://127.0.0.1:8080
curl -fsS "$base/slow" -w ' slow\n' &
slow=$!
sleep 0.1
curl -fsS "$base/fast" -w ' fast\n'
wait "$slow"
```

Expect `2 fast` before `1 slow`. To check concurrency without relying on a
one-second delay, `/wait` holds its response until another request increments
the counter or 30 seconds pass. `/count` reads the counter without changing it.
The async export selects persistent mode
automatically. For native tests, `AsyncWorker::start` returns
`Poll::Ready(response)` or `Poll::Pending`. Use `resume(id)` to poll a pending
handler again or `cancel(id)` to drop its future.

## Shared state and I/O

Use `Cell` for small counters, or a Tokio `OnceCell` for a client that takes
time to initialize. Release `RefCell` borrows before awaiting. A blocking
call or CPU-intensive loop keeps other requests on that instance waiting
until the handler yields.

A nonblocking Wasmd stream can report `WouldBlock`. For explicit one-shot
registration and suspension, call
`wasmd_http::wait_io(stream.descriptor() as u32, false).await?` for a read or pass `true` for a
write. Retry the socket operation on resumption. Readiness is a hint and
the host can also wake a request on a timer. Call this helper directly in
the handler future, since the host associates readiness with the request
currently being polled.

Each async turn gives Tokio timers and background tasks a chance to progress
before polling the selected handler. The SDK schedules a fallback turn after
1 to 16 milliseconds for futures that rely on Tokio wakeups. Cancelling a
suspended request drops its future. Shared state changes and detached
`tokio::spawn` tasks can survive cancellation.

Initialize long-lived clients lazily inside the async handler so their tasks
are attached to the worker runtime. Tokio makes progress while requests run.
Background tasks do not execute during idle intervals. Different workers are
isolated, and replacement or restart loses local state. Use a database for
durable data. Never store request secrets across calls. See the
[MongoDB service](../../examples/mongodb-http/) for a complete example.

## ABI

See the [WIT definitions](../wasmd-meta/guest.wit) for the complete
interface. The `export_async!` macro exports `wasmd-http-poll(id, op) -> s32` and
accepts a `Default` state. The host supplies a distinct ID for every active
request. Operation 0 starts a handler, 1 resumes it and 2 cancels it. A
positive result asks for another poll after that many milliseconds. Zero
signals a completed response or cancellation. Negative values indicate a
protocol error. The optional `wait-io(fd, write)` function on `wasmd:guest/http-v2@1.0.0`
registers a one-shot socket wakeup. Both macros use the same request and
response imports below.

The `export!` macro exports `wasmd-http-handle()`. It requires an app
state implementing `Default` and an async function taking `&mut App` and an
owned `Request`. Input and output use separate UTF-8 JSON metadata and raw
body bytes in the guest's linear memory. The `wasmd:guest/http-v1@1.0.0`
interface takes `u32` pointers and sizes, and returns `s32` values.

| Import | Result |
| --- | --- |
| `request-head(ptr, capacity)` | Required metadata size in bytes. Copies when the buffer fits. |
| `request-body(ptr, capacity)` | Same operation for the binary body. |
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
returns successfully. See [worker lifetimes and failure handling](../../docs/M20_INSTANCE_LIFECYCLE.md#persistent-core-http-workers).
