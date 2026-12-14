# Persistent HTTP and MongoDB benchmark

The [runner](../scripts/bench-mongodb-http.py) starts the
[MongoDB HTTP guest](../examples/mongodb-http/) through `wasmd compose`.
It creates a separate MongoDB 8 container, test certificates, a temporary
Compose manifest and isolated Wasmd state. Both published ports use random
ports on IPv4 loopback. The guest connects with verified TLS, SCRAM-SHA-256
and zlib. The URI sets `socketTimeoutMS=15000` to bound stalls during
application socket I/O. The test application user has read/write access to `wasmd_demo`.
Only the test harness reads administrative statistics. The runner takes no
external database URI. It stops the deployment and container on exit.

## Run locally

Use a release build, Python 3.11+, OpenSSL and Docker with Linux containers.
From the repository root, run

```sh
rustup target add wasm32-wasip2
cargo build --release --locked -p wasmd-cli
cargo build --release --locked --target wasm32-wasip2 --manifest-path examples/mongodb-http/Cargo.toml
guest=examples/mongodb-http/target/wasm32-wasip2/release/wasmd_mongodb_http.wasm

python3 scripts/bench-mongodb-http.py target/release/wasmd "$guest" \
  --workers 1 --concurrency 4 --requests 20 --output target/mongodb-http.json
```

The runner writes a JSON report to stdout and sends progress to stderr.
`--output` also writes the report to the specified path. To measure the
effect of adding workers, repeat with `--workers 2`, leaving the clients,
request count, host binary and guest binary unchanged. Each worker has
its own Wasm instance, Tokio runtime and driver client. Authentication and
connection setup can take tens of seconds per worker in the interpreter.

To exercise overload handling, reduce the queue and increase concurrency.

```sh
python3 scripts/bench-mongodb-http.py target/release/wasmd "$guest" \
  --workers 1 --concurrency 16 --requests 100 --queue-capacity 1 --allow-busy
```

By default queue capacity equals client concurrency and any failure fails the
run. `--allow-busy` permits only HTTP 503 responses carrying
`WASMD_SERVE_BUSY`. They still appear under `errors.queue_full` and do not
increase the successful request count. A database error returning HTTP 503
still fails the run. Each phase must have at least one successful response.

## Windows sample from 2026-12-13

We ran the release binaries on Windows with a temporary local Docker
`mongo:8.0` server, TLS, SCRAM-SHA-256 and zlib. Both runs used four clients,
a queue capacity of four and two documents. Only the host had build overrides.
The original WASI Preview 1 guest used `opt-level="s"` and `strip=true`. To measure the
current WASI Preview 2 component with the same settings, install the target
above and run these PowerShell commands.

```powershell
cargo build --release --locked -p wasmd-cli `
  --config profile.release.lto=false --config profile.release.codegen-units=16 --config profile.release.opt-level=2
cargo build --release --locked --target wasm32-wasip2 --manifest-path examples/mongodb-http/Cargo.toml
$guest = "examples/mongodb-http/target/wasm32-wasip2/release/wasmd_mongodb_http.wasm"
python scripts/bench-mongodb-http.py target/release/wasmd.exe $guest `
  --workers 2 --requests 100 --concurrency 4 --output target/mongodb-http2-final.json
python scripts/bench-mongodb-http.py target/release/wasmd.exe $guest `
  --workers 1 --requests 100 --concurrency 4 --output target/mongodb-http1-final.json
```

Both runs retained one client per worker. The server reported the same
connection IDs before and after each load phase, including monitoring
sockets. SCRAM runs inside the Wasm interpreter, so the first authenticated
request has a separate startup cost. The runner warms workers sequentially.

| Workers | Warm-up | Retained connections | zlib bytes into MongoDB | zlib bytes out |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 45.57 s | 3/3 | 29,600 | 28,900 |
| 2 | 90.69 s | 6/6 | 29,800 | 28,900 |

| Route | Workers | Successful calls | Requests/s | p50 (ms) | p95 (ms) | p99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `/health` | 1 | 100/100 | 173.27 | 21.890 | 39.387 | 43.907 |
| `/health` | 2 | 100/100 | 181.43 | 14.781 | 34.968 | 39.684 |
| `/jobs?page=1&limit=20` | 1 | 100/100 | 6.14 | 653.745 | 717.383 | 743.232 |
| `/jobs?page=1&limit=20` | 2 | 100/100 | 12.23 | 322.808 | 379.587 | 402.601 |

These are single runs on a development machine with other tests running.
The small fixture and short phases limit what the results can predict about
sustained production traffic.

## What the runner checks

1. Call `/health`, then warm all worker clients with `/ping`. Report the
   elapsed time for the ping loop separately as `warmup_ms`.
2. Create and check the category index. Insert two jobs, fetch and update
   each one, then verify pagination, counts, distinct categories and aggregate
   results. A separate `mongosh` query checks the index and document count.
3. Measure `GET /health` as `http` and `GET /jobs?page=1&limit=20` as
   `mongodb_http`. The second route performs a sorted query and a count.
   The runner checks every response against the expected records.
4. Check unique request sequence numbers for each instance and one stable
   client identifier for each worker. Compare connection IDs for the test
   application in [MongoDB's `$currentOp`](https://www.mongodb.com/docs/v8.0/reference/operator/aggregation/currentop/)
   before and after the database phase. The two sets of connection IDs must
   match and contain at least as many IDs as workers. These IDs include
   driver monitoring sockets. The snapshots do not observe additional
   connections opened and closed entirely within the measured phase.
5. Check that both directions of the
   [serverStatus zlib counters](https://www.mongodb.com/docs/v8.0/reference/command/serverstatus/)
   increased during the same phase. `zlib_bytes_in` is the change in the
   server decompressor's input bytes. `zlib_bytes_out` is the change in the
   server compressor's output bytes.

Each client issues one request at a time with no retries and a fresh
loopback HTTP connection. `--requests` sets the total per phase across
clients. `success_rps` divides completed successful calls by wall-clock
time for the phase. `latency_ms` uses nearest-rank p50, p95 and p99 over
successful requests, including client connection setup and reply validation.
Cold initialization, fixture setup and driver checks are outside timed load.
The two-document dataset exercises the request path and connection lifetime.
Use a representative dataset and traffic mix for production sizing.

Run the report and validation tests without Docker using
`python3 scripts/test_mongodb_http_bench.py`.
