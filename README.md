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

This guide covers **0.2.0**. If the latest release is older, or you use
Windows or macOS, [build from source](#build-from-source).

To update, run `wasmd upgrade` with write access to the installation directory.
If you installed the GNU archive from v0.1.1, rerun the installer once to
switch to the static build.

<details>
<summary>Pin a version or verify a release</summary>

To pin v0.2.0 after publication, pass its tag to the installer.

```sh
curl -fsSL https://github.com/liusha-com/wasmd/releases/download/v0.2.0/install.sh | bash -s -- v0.2.0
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

`wasmd ps` lists running standalone instances and Compose services across all
projects using the same `WASMD_CONFIG`. `wasmd compose ps` limits the list to
the selected project. Both show the instance ID, name, module, PID, status
and ports. Use `-a` to include stopped and exited instances, `-q` for IDs only,
or `--json` for an `instances` array.

Use `wasmd stop TARGET...` to stop selected instances. Their records stay
visible in `wasmd ps -a`. Use `wasmd rm TARGET...` to remove stopped instances,
or `wasmd rm -f TARGET...` to stop and remove them. Both commands preserve
volumes and accept instance IDs, unique ID prefixes, unique names, or
`project/service` names.

## Deploying with wasmd.yaml

`wasmd compose up` reads `wasmd.yaml` in the current directory, starts
services in dependency order and streams their logs. Press Ctrl+C to stop
the project. Use `wasmd compose up -d` to run it in the background.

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

See the [Compose guide](docs/compose.md) for a complete manifest, service
discovery, port mappings and log streaming. For systemd supervision, readiness
checks and rollback, see [Running Wasmd on Linux](docs/production.md).

## Build from source

From the repository root, use the [pinned Rust toolchain](rust-toolchain.toml)
to install the current checkout into Cargo's binary directory.

```sh
cargo install --locked --path crates/wasmd-cli
wasmd --version
```

Run the same formatting, lint and test commands as the release workflow.
The [Bash script guide](scripts/README.md) covers Linux and WSL setup,
release checks and benchmarks.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

## Runtime and embedding

Wasmd implements WebAssembly Core 3.0 and runs WASI Preview 1 programs
and versioned WASI 0.2 and 0.3 components. The [WASI capability profile](spec/wasi-031-support.json)
describes supported interfaces and limits through WASI 0.3.3.

| Topic | Documentation |
| --- | --- |
| Embed Wasmd | [Rust API](docs/M9_PUBLIC_API_AND_CLI.md#embedding-api) · [C ABI](docs/M25_C_API_AND_BINDINGS.md) · [Python bindings](bindings/python/README.md) |
| Control guest access | [WASI sandbox](docs/M10_WASI_SANDBOX.md) · [HTTP services](docs/compose.md#running-a-wasi-http-service) |
| Explore runtime behavior | [Execution backends](docs/M19_CRANELIFT_BACKEND.md) · [Instance lifecycle](docs/M20_INSTANCE_LIFECYCLE.md) · [Metrics](docs/M24_METRICS_ADAPTER.md) |
| Check compatibility | [Engine and cache](docs/M13_ENGINE_COMPATIBILITY.md) · [WIT sources](crates/wasmd-wasi-02/wit/README.md) · [Specification policy](docs/SPEC_UPGRADE_POLICY.md) |

Licensed under [Apache-2.0](LICENSE).
