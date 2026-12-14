# MongoDB HTTP service in a Wasm worker

This example enables the `http` and `mongodb` features of the
[Wasmd Rust SDK](../../bindings/rust/wasmd-sdk/). Cargo links the
[WASI port of MongoDB Rust Driver 2.8.2](../../bindings/rust/wasmd-mongodb/)
into the WASI Preview 2 component. Each persistent instance keeps a
`wasmd_sdk::mongodb::ClientPool` in its application state.

## Run locally

Use a dedicated test database. The included [wasmd.yaml](wasmd.yaml)
publishes the API on loopback. It allows raw TCP to a local MongoDB server
on port 27017. The example has no HTTP authentication and permits writes.
Keep it on a trusted development machine.

With Rust 1.88 or newer, run these commands from the repository root.

```sh
rustup target add wasm32-wasip2
cargo build --locked --release -p wasmd-cli
target/release/wasmd compose -f examples/mongodb-http/wasmd.yaml up -d --build
```

The manifest selects the library target and requires the Cargo lockfile.
The [build command](../../docs/build.md) also works separately. Either
command below builds the same file at
`examples/mongodb-http/target/wasm32-wasip2/release/wasmd_mongodb_http.wasm`.

```sh
target/release/wasmd build -f examples/mongodb-http/wasmd.yaml api
# Alternatively, use Cargo directly.
cargo build --locked --release --target wasm32-wasip2 --manifest-path examples/mongodb-http/Cargo.toml
```

Use `up -d` without `--build` to start a prebuilt component. To stop the deployment, run
`target/release/wasmd compose -f examples/mongodb-http/wasmd.yaml down`.
For a different HTTP port set `HTTP_PORT` before launch.

The default connection string is
`mongodb://localhost:27017/?directConnection=true&compressors=zlib`.
Set `MONGO_URI` in the parent environment or a local `.env` beside
`wasmd.yaml`. Include `compressors=zlib` on custom URIs to request zlib when
the server supports it. The manifest sets `MONGO_DATABASE` to `wasmd_demo`
by default. Without that variable, the guest uses the URI database or
falls back to `wasmd_demo`. The example only writes to `wasmd_http_jobs`. For a remote
server, request TLS in the URI and replace `allow_tcp` with the exact
`allow_tls` endpoints. See [network permissions](../../docs/network.md)
for private CAs and DNS seed lists.

To bound stalled reads and writes, include `socketTimeoutMS=15000` in
the URI. The [driver adapter](../../bindings/rust/wasmd-mongodb/#socket-timeouts-and-idle-workers)
applies this limit to application sockets. Choose a value that accommodates
your slowest expected database operation.

## Warm up the service

In another terminal, check HTTP liveness with `/health`. Use `/ping` to
initialize the driver and verify a round trip to MongoDB. SCRAM authentication
runs inside Wasm and can take tens of seconds on the first connection.

```sh
base=http://127.0.0.1:8080
curl -fi "$base/health"
curl -fi -w '\n%{time_total} seconds\n' "$base/ping"
curl -fi -w '\n%{time_total} seconds\n' "$base/ping"
```

One successful ping only warms the worker that handled it. To warm a fixed
pool, set `workers` explicitly, issue concurrent pings and check for one
distinct `x-mongodb-client` value per worker before measuring steady-state latency.

## Exercise the API

```sh
curl -X POST "$base/indexes"
curl -H 'Content-Type: application/json' -d '{"title":"Engineer","category":"Tech"}' "$base/jobs"
curl "$base/jobs?page=1&limit=20"
curl "$base/stats"
curl "$base/categories"
```

Use the `id` returned by the insert in place of `JOB_ID`.

```sh
curl "$base/jobs/JOB_ID"
curl -X PATCH -H 'Content-Type: application/json' -d '{"title":"Senior Engineer"}' "$base/jobs/JOB_ID"
```

| Route | Behavior |
| --- | --- |
| `GET /health` | HTTP liveness without connecting to the database |
| `GET /ping` | MongoDB ping |
| `POST /indexes` | Create the category index idempotently |
| `POST /jobs` | Insert a document with title and category, return HTTP 201 |
| `GET /jobs/{id}` | Find one job by ObjectId |
| `PATCH /jobs/{id}` | Change only the title and return the updated document |
| `GET /jobs` | List jobs by descending ID with a separate total count. Page defaults to 1, limit to 20. |
| `GET /categories` | List distinct category strings |
| `GET /stats` | Aggregate counts grouped by category |

The service accepts bodies up to 8192 bytes, titles up to 200 UTF-8 bytes,
categories up to 64 bytes, page numbers up to 10000 and limits up to 100.
The request parser accepts explicit fields and rejects arbitrary filter or
update expressions. Database failures produce a generic HTTP 503.

## Check reuse and concurrency

The default build uses `wasmd_sdk::http::export!`. Each persistent worker runs
one handler at a time on its own current-thread Tokio runtime.
[`ClientPool::with_options_fn`](src/app.rs) loads the URI and pool settings
on the first database request. Calling `pool.client().await` returns a
handle to the shared client. The `/health` route skips this step.
By default Wasmd adds workers on demand and retires extra
workers after 30 seconds idle. Concurrent workers create independent client
pools. The default pool size is one connection per server and worker.
An explicit `maxPoolSize` or a larger `minPoolSize` in the URI takes precedence. The driver
may open additional monitoring sockets. Set [`workers` and `queue_capacity`](../../docs/compose.md#service-limits)
to bound the number of pools and waiting requests.

With `workers: 1`, `x-wasmd-instance` stays constant and `x-wasmd-requests`
increments. Successful database requests include `x-mongodb-client`, which
stays constant for a retained driver client. These headers identify guest
objects. Use the [benchmark](../../docs/mongodb-http-benchmark.md) to check
physical connection reuse with MongoDB's server-side connection metrics.

The demo sets a 180-second guest deadline and a fuel budget of 20 billion
per request. A guest trap, timeout or fuel exhaustion discards the instance
and its pool. The next request to that worker starts a new instance. Measure
both cold and warm requests before choosing service limits.
The Tokio runtime advances when the worker handles a request. Idle workers
do not continuously run topology-monitoring tasks.

## Try cooperative HTTP scheduling

To overlap requests in a single Wasm instance, build with the optional `async-http` feature. This build uses
[`export_async!`](../../bindings/rust/wasmd-http/#interleave-requests-in-one-instance).

```sh
cargo build --locked --release --target wasm32-wasip2 --features async-http \
  --manifest-path examples/mongodb-http/Cargo.toml
wasmd run examples/mongodb-http/target/wasm32-wasip2/release/wasmd_mongodb_http.wasm \
  -p 127.0.0.1:8081:8080 --lifecycle persistent --workers 1 \
  --allow-tcp localhost:27017 --timeout-ms 180000 --fuel 20000000000
```

The command uses the default local MongoDB URI. To use Compose, add
`features: [async-http]` to the service's `build` mapping and run
`target/release/wasmd compose -f examples/mongodb-http/wasmd.yaml up -d --build`.

The async build shares one lazily initialized client across all requests on
an instance. Its pool defaults to two application connections per server.
The URI can override that limit with `maxPoolSize`. A `Cell` reserves
`x-wasmd-requests` on entry, so the value identifies request order even if
responses finish out of order.

Use concurrent `/ping` and `/health` requests to check isolation. Both
responses should have the same `x-wasmd-instance` and different sequence
numbers. `/health` can finish while `/ping` waits for MongoDB. The existing
driver uses timed nonblocking socket retries. Synchronous connection setup
and CPU-heavy authentication can still occupy a guest poll. Cancelling a
suspended handler releases its future while preserving the shared client.
