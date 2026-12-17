# Building Rust services with Wasmd

The default target is `wasm32-wasip3`. Use Rust 1.100 or newer in the guest
package. Wasmd invokes Cargo directly, so build only trusted projects.
Cargo can execute native build scripts and procedural macros. Runtime
network grants and filesystem mounts do not sandbox the compiler.

```sh
rustup target add wasm32-wasip3
wasmd build
wasmd compose up -d
```

From a directory containing a single Rust package and no `wasmd.yaml`,
`wasmd build` compiles the release target and copies the only Wasm artifact
to `dist/`. For an HTTP library, set `crate-type = ["cdylib"]` in
`[lib]`. See the [Rust SDK](../crates/wasmd-sdk/README.md) for
HTTP, MongoDB and TCP/TLS examples.

## Component output

Both Rust targets produce components. Keep Rust's default linker and run
`wasmd inspect FILE --json` to check that `kind` is `component`.
Commands export `wasi:cli/run`. Start them with `wasmd run FILE`.

### WASI Preview 3

The [Rust Preview 3 target](https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip3.html)
supports async components. For a standalone package, select the target on the
command line. Cargo uses the toolchain active in the package directory.

```sh
rustup target add wasm32-wasip3 --toolchain stable
wasmd build --target wasm32-wasip3
```

For Compose, put the target in the service's build mapping. From
[`examples/wasip3-http`](../examples/wasip3-http/), run
`wasmd compose up -d --build` to try this configuration.

```yaml
services:
  echo:
    source: ./dist/wasip3_http.wasm
    build: {target: wasm32-wasip3, lib: true, locked: true}
    ports: ["127.0.0.1:8080:8080"]
```

The example selects stable Rust in its own `rust-toolchain.toml`. It uses
`wasip3::http::service::export!` to export `wasi:http/handler@0.3.x`.
Each request runs in a fresh instance. The guest can read and write body
streams asynchronously. Wasmd buffers bounded HTTP bodies at the host boundary.
Inbound HTTP requires no SDK or outbound network grants. To send HTTP
requests from a service, use `wasip3::http::client::send` and start the
service with `wasmd run -p 8080:8080 --allow-http HOST:PORT FILE`. The
SDK's optional `net` feature provides lower-level operations such as
TLS connections and MongoDB SRV and TXT lookups.

### Stateful services and WASI Preview 2 compatibility

Both targets support the SDK's persistent HTTP workers and MongoDB client pools.
See the [MongoDB service](../examples/mongodb-http/) for a complete build.
SDK services export `wasmd-http-handle` or `wasmd-http-poll`. The SDK uses
Wasmd's [versioned WIT interfaces](../crates/wasmd-meta/guest.wit)
alongside standard WASI imports. These services require a runtime that
provides the Wasmd extensions.

To keep a guest on [Preview 2](https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip2.html),
use Rust 1.88 or newer and set `target: wasm32-wasip2` under `build`.
For a standalone package run `wasmd build --target wasm32-wasip2`.
When switching to Preview 3, update any hard-coded Cargo paths such as
`target/wasm32-wasip2/release/` and rebuild the guest. Existing prebuilt
components still run with their original interfaces.

## Building multiple services

Specify a local output in `source` and add a `build` mapping to the
services that Cargo should compile. This example builds a library and a
command from the same Cargo package with different feature sets.

```yaml
services:
  web:
    source: ./dist/web.wasm
    build:
      lib: true
      features: [web]
      locked: true
    ports: ["127.0.0.1:8080:8080"]
  worker:
    source: ./dist/worker.wasm
    build:
      bin: jobs-worker
      default_features: false
      features: [worker]
      locked: true
```

| Setting | Meaning |
| --- | --- |
| `context` | Directory containing the package's Cargo.toml, relative to the YAML file. Defaults to the manifest directory. For a Cargo workspace, point to the member package. |
| `target` | Rust target for this service. Accepts `wasm32-wasip3` (default) or `wasm32-wasip2`. |
| `lib` | Select the library target. It must produce a Wasm file. |
| `bin` | Select a named command. Omit both `bin` and `lib` if Cargo emits exactly one Wasm artifact for the package. |
| `features` | List of Cargo features to enable. |
| `default_features` | Set to `false` to pass `--no-default-features`. |
| `locked` | Pass `--locked` when true. By default Wasmd uses it when the context contains Cargo.lock. |

Each service builds in release mode. Pass `--target` to `wasmd build` or
`wasmd compose build` to override the target for selected services for one
build. `wasmd compose up --build` uses each service's configured target.
Wasmd reads Cargo's
artifact messages, so renamed libraries and a custom `CARGO_TARGET_DIR`
work. Cargo runs in the package directory with the invoking environment.
Service `environment` and `env_file` values are not injected into Cargo.
A standalone build requires only the variables used in build inputs,
including `source` and any `sha256` pin.

```sh
wasmd build web
wasmd build -f deploy/wasmd.yaml worker --json
wasmd compose build
wasmd compose up -d --build
```

`wasmd build` and `wasmd compose build` build all configured services by
default. Each service has a compilation step and a validation and staging
step. A final step publishes the artifacts. The CLI streams Cargo diagnostics
to stderr as they arrive, alongside step numbers, status and elapsed time.
`wasmd compose up -d --build` shows the same progress and prints the resulting
instance IDs on stdout.

Use `--json` to suppress progress. A build failure includes Cargo diagnostics
in the JSON error on stderr. A successful JSON result contains an `artifacts`
list with the service name, output path and SHA-256 digest. Each selected build needs a distinct
local `.wasm` path within the project. Wasmd stages the results and checks
all builds and digest pins before replacing the output files. It replaces
each file atomically. A pin is never rewritten automatically.

## Deploying

`wasmd compose up -d --build` builds configured services before applying
the project. Services without a build section keep using their prebuilt
artifacts. A compiler failure leaves a running project alone. For services
that declare a build, the supervisor compares the module digest as well as
the runtime settings and retains a snapshot for recovery. Rebuilding
identical bytes leaves the running instance in place.

To deploy without Cargo, ship the YAML file, Wasm outputs and required
assets. Run `wasmd compose up -d` without `--build`. Boot recovery also
uses existing files. MongoDB driver changes take effect after rebuilding
each affected guest and applying the deployment. Changing the host alone
cannot update the driver inside an existing Wasm file.
