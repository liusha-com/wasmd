[![Yesaas rating](https://yesaas.com/badge/github/liusha-com/wasmd.svg?style=readme)](https://yesaas.com/github/liusha-com/wasmd/?utm_medium=yesaas_widget&utm_source=Badge)

# Wasmd — Work in Progress (WIP)

Wasmd is a WebAssembly runtime written in Rust. Run a single Wasm module,
serve a WASI HTTP component, or start several services together from
[`wasmd.yaml`](#deploying-with-wasmdyaml).

[Website](https://wasmd.com) · [Releases](https://github.com/liusha-com/wasmd/releases) · [CLI reference](docs/M9_PUBLIC_API_AND_CLI.md#cli) · [Compose guide](docs/compose.md) · [Changelog](CHANGELOG.md)

## Install on Linux

Official builds support **amd64** (x86_64) and **arm64** (aarch64).
Each architecture has one static build for both glibc and musl distributions.
The installer requires Bash, curl, tar, gzip and sha256sum.

```sh
curl -fsSL https://github.com/liusha-com/wasmd/releases/latest/download/install.sh | bash
wasmd --version
```

The [installer](scripts/install.sh) selects the latest stable release, checks
`SHA256SUMS` and installs `/usr/local/bin/wasmd`. It uses `sudo` if needed.
For a user-local installation, replace `| bash` with `| WASMD_INSTALL="$HOME/.local" bash`.

This guide covers **0.5.1**. If the latest release is older, or you use
Windows or macOS, [build from source](#build-from-source).

To update, run `wasmd upgrade` with write access to the installation directory.
Wasmd shows download progress, verification and installation on stderr.
Use `wasmd upgrade --json` to suppress progress and get a structured result.
If you installed the GNU archive from v0.1.1, rerun the installer once to
switch to the static build.

<details>
<summary>Pin a version or verify a release</summary>

To pin v0.5.1 after publication, pass its tag to the installer.

```sh
curl -fsSL https://github.com/liusha-com/wasmd/releases/download/v0.5.1/install.sh | bash -s -- v0.5.1
```

For manual downloads, pick the archive for your machine.

| Linux architecture | Archive |
| --- | --- |
| amd64 | `wasmd-x86_64-unknown-linux-musl.tar.gz` |
| arm64 | `wasmd-aarch64-unknown-linux-musl.tar.gz` |

To verify build provenance and the software bill of materials, use
[`scripts/verify-release.sh`](scripts/verify-release.sh) with the release
directory, trusted repository, tag ref and commit. See [Security](SECURITY.md).

</details>

## Run your first module

Create a WebAssembly text file and call its exported `add` function.

```sh
cat > add.wat <<'WAT'
(module
  (func (export "add") (param i32 i32) (result i32)
    local.get 0 local.get 1 i32.add))
WAT

wasmd run add.wat --invoke add --arg i32:19 --arg i32:23
# i32:42
```

Wasmd also runs compiled `.wasm` files. From a checkout of this repository,
try the included Rust command or the WASI 0.3.3 example.

```sh
wasmd run examples/hello.wasm
# Hello, world from Rust on Wasmd!
wasmd run examples/component/wasi033-threads.wat --json
```

Run the standalone [HTTP example](examples/server.wat) with
`wasmd run examples/server.wasm`. Open <http://localhost:8080/> for the
welcome page or <http://localhost:8080/health> for a JSON health check.
The server runs in the foreground by default. Press Ctrl+C to stop it.

Use `-d` or `--detach` to run an HTTP service in the background. The command
prints the instance ID once the server is listening.

```sh
id=$(wasmd run -d examples/server.wasm)
wasmd ps
wasmd stop "$id"
```

`wasmd run [OPTIONS] MODULE [OPTIONS] [-- PROGRAM_ARGS...]` runs commands
and automatically serves WASI HTTP components on `0.0.0.0:8080`. Use `-p` to
publish a port explicitly, or `--invoke NAME` to call an export as a command.
See `wasmd run --help` for common options and `wasmd run --help-all` for
advanced options. Use `wasmd validate FILE` to check a module and
`wasmd inspect FILE` to see its imports and exports.

### Publish local Wasm versions

With a build from this checkout, give a binary an immutable name and version.
Try the following from the repository root.

```sh
wasmd module publish hello:1.0.0 examples/hello.wasm
wasmd module list hello
wasmd module inspect hello:1.0.0 --json
wasmd run hello:1.0.0
```

Wasmd validates and snapshots the binary under `WASMD_CONFIG/registry`
(by default `~/.wasmd/registry`). Editing or deleting the original file
leaves the published version available. Publish a different version for
changed bytes. Running the old reference again uses its original SHA-256.
The same reference works with `validate`, `inspect` and
[Compose services](docs/compose.md#using-a-local-module-version).
For standalone HTTP services the default data volume is specific to the
reference. Mount a named volume explicitly to share data across versions.

To copy an existing local version to a Wubernetes cluster, run
`w8s module publish hello:1.0.0` in the same environment. The client reads
the local version with `wasmd module inspect` and verifies the binary before
upload. The cluster then keeps its own copy. See the
[module command reference](docs/M9_PUBLIC_API_AND_CLI.md#local-module-versions).

### Build a Rust service

For a standard HTTP service, use Rust 1.100 or newer with
[`wasm32-wasip3`](https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip3.html).
The [Preview 3 example](examples/wasip3-http/) exports an async handler
using the [`wasip3` crate](https://docs.rs/wasip3/latest/wasip3/) alone.
Wasmd detects the command or HTTP interface when it loads the component.

```sh
cd examples/wasip3-http
rustup target add wasm32-wasip3 --toolchain stable
wasmd compose up -d --build
curl 'http://127.0.0.1:8080/search?q=rust'
wasmd compose down
```

`wasmd build` and Compose builds default to `wasm32-wasip3`. To keep
Preview 2, set `target: wasm32-wasip2` under the service's `build` key
or use `wasmd build --target wasm32-wasip2`.
For direct TCP, TLS or DNS access, the SDK's optional `net` feature works
with both targets.

Use the [Wasmd Rust SDK](crates/wasmd-sdk/) on either target for
stateful HTTP handlers and MongoDB connection pools.
The `http` feature provides request and response types and handler
macros. Enable `mongodb` for the
WASI port of MongoDB Rust Driver 2.8.2. Cargo builds the adapted driver
directly from the checkout.

For services with a [build configuration](docs/build.md), run
`wasmd build` in the directory containing `wasmd.yaml`. To select a
different manifest and build only the `api` service, use
`wasmd build -f path/to/wasmd.yaml api`. Run `wasmd compose up -d --build`
to build and start services in the background. Build steps, live Cargo
diagnostics and timings go to stderr. Add `--json` to suppress progress.

### Connect to MongoDB from Rust in Wasm

For an HTTP service, build the [Rust jobs API](examples/mongodb-http/) and
start it from the repository root. The sample expects a local MongoDB on
`localhost:27017` and binds HTTP to loopback.

```sh
rustup target add wasm32-wasip3 --toolchain stable
wasmd compose -f examples/mongodb-http/wasmd.yaml up -d --build
curl -f http://127.0.0.1:8080/ping
wasmd compose -f examples/mongodb-http/wasmd.yaml down
```

The sample uses the [Rust HTTP API](crates/wasmd-http/) and the
[WASI port of MongoDB Rust Driver 2.8.2](crates/wasmd-mongodb/).
With [`lifecycle: persistent`](docs/compose.md#persistent-http-workers),
each worker retains one Wasm instance, Tokio runtime and MongoDB client
across requests. The first authenticated connection can take tens of
seconds. See the [HTTP and database measurements](docs/mongodb-http-benchmark.md)
for cold starts, connection reuse and negotiated zlib compression.

#### Share a MongoDB client across concurrent requests

Build the example with `--features async-http` to use the cooperative
[`export_async!` handler](crates/wasmd-http/#interleave-requests-in-one-instance).
A single persistent instance can serve another request while a database
operation is pending. The same Compose manifest works with both builds.

```sh
cargo +stable build --release --locked --target wasm32-wasip3 --features async-http \
  --manifest-path examples/mongodb-http/Cargo.toml
```

Restart the service to load the rebuilt Wasm. Existing `export!` handlers
keep their serial, per-worker execution model. See the
[scheduling and cancellation contract](docs/M20_INSTANCE_LIFECYCLE.md#asynchronous-core-http-workers).

#### Run a one-shot command

The [MongoDB example](examples/mongodb-official/) compiles a WASI port of
MongoDB's Rust driver into the guest. The driver runs queries, authenticates
and manages connections inside Wasm. Wasmd supplies DNS, TCP and verified TLS.

```sh
rustup target add wasm32-wasip3 --toolchain stable
cargo +stable build --manifest-path examples/mongodb-official/Cargo.toml --target wasm32-wasip3 --locked --release
wasmd run --async --allow-tls localhost:27017 --tls-ca ca.pem \
  --inherit-env MONGO_USERNAME --inherit-env MONGO_PASSWORD \
  examples/mongodb-official/target/wasm32-wasip3/release/wasmd-mongodb-official.wasm
```

This example expects a TLS server with a certificate for `localhost`.
Use `--allow-tcp localhost:27017 -e MONGO_TLS=false` for a local plaintext
database. Omit both credential options for a database without authentication.
See [network permissions](docs/network.md) for DNS discovery, embedding,
async execution and connection limits.

`wasmd ps` lists running standalone instances and Compose services across all
projects using the same `WASMD_CONFIG`. Its table shows Compose services as
`project/service`. `wasmd compose ps` lists only services from the selected
`wasmd.yaml` and shows their short names. Both show the instance ID, module, PID, status
and ports. Use `-a` to include stopped and exited instances, `-q` for IDs only,
or `--json` for an `instances` array.

Read logs from any directory, including output from stopped instances still
listed by `wasmd ps -a`. Each line identifies its instance and service.

```sh
wasmd logs                         # All recorded instances
wasmd logs --tail 20               # Last 20 lines per instance
wasmd logs -f shop/api shop/worker # Follow two services until they exit
wasmd logs --tail 0 -f --json      # Stream only new lines as JSON
```

Use the same IDs and names as `wasmd stop`. Ctrl+C stops the viewer.
Standalone logs are kept until `wasmd rm`. After `wasmd compose down`, use
`wasmd compose logs` for retained service history.

Use `wasmd stop TARGET...` to stop selected instances. Their records stay
visible in `wasmd ps -a`. Use `wasmd rm TARGET...` to remove stopped instances,
or `wasmd rm -f TARGET...` to stop and remove them. Both commands preserve
volumes and accept instance IDs, unique ID prefixes, unique names, or
`project/service` names. For example, `wasmd stop shop/api` stops just the
`api` service in `shop`. Follow with `wasmd rm shop/api` to remove its record.

`wasmd run -d`, `wasmd compose up -d`, `wasmd stop`, `wasmd rm` and
`wasmd compose down` print one instance ID per line on stdout. Foreground
HTTP servers show their ID on stderr and keep stdout available for guest output.

## Control workloads from a node agent

`wasmd daemon` exposes a [local HTTP/JSON API](docs/runtime-api.md) for
schedulers such as Wubernetes (w8s). A node agent can create an immutable
execution attempt, start it, inspect status and logs, then stop and delete it.
Retrying a start with the same ID preserves the running process or the
completed result. Use the [OpenAPI contract](docs/runtime-api.openapi.yaml)
to generate a client.

On Linux, run `wasmd daemon -d --module-dir examples/compose` to serve the
API in the background on a private Unix socket. On Windows, use a loopback
listener with a Bearer token file. `wasmd daemon status --json` reports the
listening address, PID and status. See the [examples for both platforms](docs/runtime-api.md).

## Start services at boot

Run `wasmd autostart enable` **before** starting the services you want restored.
Use the same account and `WASMD_CONFIG` for all commands.

```sh
wasmd autostart enable
wasmd run -d -p 127.0.0.1:8081:8080 examples/server.wasm
wasmd compose -f examples/compose/wasmd.yaml up -d
wasmd autostart status
```

At boot, systemd on Linux or Task Scheduler on Windows runs
`wasmd autostart restore`. You can run it manually to retry missing services.
It skips live instances. Detached HTTP services and a daemon started with
`wasmd daemon -d` after enabling autostart can join the list. The daemon
registers once its listener is ready. The node agent decides which API
workloads to start after a reboot.
`wasmd stop`, `wasmd rm` and `wasmd compose down` remove their targets.
`wasmd daemon stop` stops the daemon and removes its boot entry while
keeping running guests alive.
`wasmd autostart disable` clears the list and removes the boot hook while
leaving current services running.

Standalone arguments, including literal `-e` values, are saved locally.
Use a protected Compose `env_file` for credentials. See the
[boot setup guide](docs/autostart.md) for account requirements and examples.

## Deploying with wasmd.yaml

`wasmd compose up` reads `wasmd.yaml` in the current directory, starts
services in dependency order and streams their logs. Press Ctrl+C to stop
the project. Use `wasmd compose up -d` to run it in the background.
After editing `wasmd.yaml` or its environment files, run `wasmd compose up -d`
again. Wasmd recreates affected services and keeps named volumes. If the
effective configuration is unchanged, the running instances keep their IDs.

The [two-service example](examples/compose/wasmd.yaml) runs locally with the included Wasm files.

```sh
cd examples/compose
wasmd compose config
wasmd compose up -d
wasmd compose ps
```

Open <http://localhost:8080/> in a browser and send a message. The page posts to
`/echo` on the same origin. The gateway forwards the request to `catalog:8137`.
The backend echoes the body and records only `POST /echo` requests.
You can send the same request from a terminal.

```sh
curl --data 'hello' http://localhost:8080/echo
wasmd compose logs --tail 5 backend
wasmd compose down
wasmd volume inspect echo-demo_history
```

- **Sources** can mix [public GitHub Release assets and private files](examples/deployment/wasmd.yaml) on the same host.
- **Configuration** reads `.env` beside the manifest. Use `environment` or `env_file` to pass values to guests.
- **Volumes** keep data across project restarts. Use `wasmd compose down --remove` for unused volumes the project created and owns. To preview cleanup across projects, run `wasmd volume prune --dry-run`.
- **Networks** let WASI HTTP services reach peers by name or alias on shared networks.
- **Failure isolation** keeps healthy services running when a worker with [`on_failure: isolate`](docs/compose.md#service-failures) fails. Check `wasmd compose ps -a` before retrying with `wasmd compose up -d`.
- **Outbound access** uses per-service [`allow_tcp`, `allow_tls`, `allow_dns` and `tls_ca`](docs/compose.md#outbound-network-permissions) settings.

### Optional service limits

Wasmd schedules HTTP requests automatically. By default it sets no CPU
or memory quota. You can set either limit independently. This example
allows the service two CPUs and 512 MiB of memory.

```yaml
services:
  web:
    source: ./web.wasm
    ports: ["127.0.0.1:8080:8080"]
    cpus: 2
    mem_limit: 512m
```

The equivalent CLI options are `wasmd run --cpus 2 --memory 512m -p 127.0.0.1:8080:8080 web.wasm`.
Both limits apply to the entire service process. See
[service limits](docs/compose.md#service-limits) for platform requirements.

Commands and HTTP requests have no execution deadline by default. Set
`timeout_ms` in Compose or `--timeout-ms` on the command line to limit each
execution. For example, `timeout_ms: 5000` allows five seconds per request.

See the [Compose guide](docs/compose.md) for a complete manifest, service
discovery, port mappings and log streaming. For systemd supervision, readiness
checks and rollback, see [Running Wasmd on Linux](docs/production.md).

## Build from source

The host workspace requires Rust 1.88 or later. From the repository root,
use the [pinned toolchain](rust-toolchain.toml) to install the current
checkout into Cargo's binary directory.

```sh
cargo install --locked --path crates/wasmd-cli
wasmd --version
```

Run the same formatting, lint and test commands as the release workflow.
The [Bash script guide](scripts/README.md) covers Linux and WSL setup,
release checks and benchmarks.

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

## Runtime and embedding

Wasmd implements [WebAssembly Core 3.0](https://webassembly.github.io/spec/core/)
and runs WASI Preview 1 programs
and versioned WASI 0.2 and 0.3 components. The [WASI capability profile](spec/wasi-031-support.json)
describes supported interfaces and limits through WASI 0.3.3.

Rust applications can interrupt a guest through a Store cancellation handle
or an epoch deadline. When upgrading, rebuild saved caches from the original Wasm.

The [Core conformance matrix](docs/COMPLIANCE_MATRIX.md) records the exact
upstream revision and how to run all 260 WAST files on both execution backends.

| Topic | Documentation |
| --- | --- |
| Embed Wasmd | [Rust API](docs/M9_PUBLIC_API_AND_CLI.md#embedding-api) |
| Control guest access | [WASI sandbox](docs/M10_WASI_SANDBOX.md) · [HTTP services](docs/compose.md#running-a-wasi-http-service) |
| Explore runtime behavior | [Execution backends](docs/M19_CRANELIFT_BACKEND.md) · [Instance lifecycle](docs/M20_INSTANCE_LIFECYCLE.md) · [Metrics](docs/M24_METRICS_ADAPTER.md) |
| Check compatibility | [Engine and cache](docs/M13_ENGINE_COMPATIBILITY.md) · [WIT sources](crates/wasmd-wasi-02/wit/README.md) · [Specification policy](docs/SPEC_UPGRADE_POLICY.md) |

Licensed under [Apache-2.0](LICENSE).

## Comments

[![Review highlights for liusha-com/wasmd on Yesaas](https://yesaas.com/highlights/github/liusha-com/wasmd.svg?layout=horizontal)](https://yesaas.com/github/liusha-com/wasmd/#experiences)