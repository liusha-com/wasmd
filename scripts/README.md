# Wasmd development scripts

Run the commands below from the repository root, in Bash on Linux or WSL.
On Windows, open the checkout inside WSL and use its Linux tools. Use LF line
endings and call scripts with `bash` so the checkout's executable bits do not matter.

## Requirements

- Bash 4.4 or newer, GNU coreutils, Git, tar, gzip and a C/C++ build toolchain.
- The Rust toolchain pinned in [rust-toolchain.toml](../rust-toolchain.toml).
- Python 3.11 or newer for JSON, benchmark statistics and the interop tools.
  The release scripts use only the Python standard library.
- The [Linux installer](install.sh) has separate requirements and needs neither
  Rust nor Python.

For example, on Ubuntu with Rustup installed, prepare the Linux build tools with

```bash
sudo apt-get update
sudo apt-get install -y build-essential cmake musl-tools curl git python3
cargo fetch --locked
```

## Quick checks

```bash
find scripts -name '*.sh' -print0 | xargs -0 -n1 bash -n
bash scripts/test-installer.sh
bash scripts/test-release-verifier.sh
bash scripts/check-http-transport.sh
python3 -m unittest discover -s scripts -p 'test_*.py'
```

To verify the Rust component bindings and asynchronous request scheduling,
run the SDK smoke test from the repository root.

```bash
rustup target add wasm32-wasip3 --toolchain stable
cargo build --locked -p wasmd-cli
cargo run -p wasmd-meta --locked -- --check
cargo +stable build -p wasmd-http --locked --release --target wasm32-wasip3 --example async_counter
python3 scripts/test-async-counter.py target/debug/wasmd target/wasm32-wasip3/release/examples/async_counter.wasm
```

The test starts a persistent async service on a temporary loopback port.
The first request waits until another handler increments the same counter.
The test checks the returned sequence numbers and removes the service on exit.

The installer and verifier tests simulate downloads and signature verification
locally. Pass a native Linux executable and its matching archive to
`test-installer.sh` to install and compare the packaged executable.
`verify-release.sh` uses the GitHub CLI for actual attestations.

Run `bash scripts/test-release-runtime.sh /path/to/wasmd` on each native Linux
builder. It checks static linkage with `readelf`, runs a command, starts a
Compose HTTP service on a temporary loopback port and verifies data retention
across a restart. All instances and volumes use a temporary `WASMD_CONFIG`.

## Release and dependencies

The [release workflow](../.github/workflows/release.yml) runs Bash on Linux
amd64 and arm64. Each native musl binary also runs the pinned Core tests
before signing. This catches differences in floating-point operations between
host libraries. When updating the Core revision, update both the workflow and
[baseline](../spec/baseline.json).

Before pushing a release tag, review new files as well as tracked changes.
The tag must point to the reviewed commit. To check the local v0.5.1 tag
against that commit on a clean branch without changing Git state, run

```bash
git status --short --untracked-files=all
git log --oneline --left-right HEAD...refs/tags/v0.5.1
git rev-parse HEAD 'refs/tags/v0.5.1^{commit}'
```

The first two commands should print nothing and the last should print the
same commit twice. If the tag differs, inspect its history before proceeding.

To reproduce the SPDX inventory for a target, run

```bash
bash scripts/generate-sbom.sh --target x86_64-unknown-linux-musl \
  --package wasmd-cli --output target/wasmd.spdx.json
```

Use `aarch64-unknown-linux-musl` for arm64. Omitting `--package` includes the
whole workspace. With no options, the script updates `sbom/wasmd.spdx.json`.

| Command | Purpose |
| --- | --- |
| `bash scripts/reproducible-build.sh` | Compare two clean locked builds and fixed-metadata ZIPs. This local check is separate from the Linux release tarballs. |
| `bash scripts/supply-chain.sh` | Run cargo-audit and cargo-deny, then regenerate the workspace SBOM. Missing tools are installed using nightly. |
| `bash scripts/check-spec.sh --spec-root ../spec` | Check the pinned Core checkout, file list and contents against [baseline.json](../spec/baseline.json). |

## Benchmarks and integration checks

`bash scripts/benchmark-serve.sh --module ./api.wasm --concurrency 1,4`
measures HTTP lifecycle policies with one and four simultaneous clients.
The [MongoDB HTTP benchmark](../docs/mongodb-http-benchmark.md) also accepts
`--concurrency` to set the client load. Wasmd manages server scheduling.
Set service resource limits with [CPU and memory](../docs/compose.md).

```bash
bash scripts/benchmark.sh --output target/current.md --json-output target/current.json
bash scripts/check-benchmark.sh --baseline target/baseline.json --candidate target/current.json
bash scripts/check-m26.sh --output target/m26-local
bash scripts/check-m27.sh --output target/m27-local
```

Supply a previously measured baseline for the comparison. The SDK tests and
MongoDB examples support `wasm32-wasip3` (Rust 1.100+) and `wasm32-wasip2`.
The Core diagnostics suite uses `wasm32-unknown-unknown` for its `no_std`
DWARF fixture, which has no WASI imports. Install the required targets before running the suites.

```bash
rustup target add wasm32-wasip2 wasm32-unknown-unknown
rustup target add wasm32-wasip3 --toolchain stable
```

Individual suites have additional requirements, such as a locked specification
checkout, Wasmtime, wasm-tools or a nightly Rust toolchain. See the
[Core and threads](../spec/THREADS_BASELINE.md)
and [WASI interoperability](../examples/interop/m28-6/README.md) guides.
Use `--help` on a milestone script to see its inputs. Historical acceptance
reports retain the results from their original hosts. Their example commands
now use the Bash entry points.
