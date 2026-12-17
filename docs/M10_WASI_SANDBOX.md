# M10: WASI and the Security Sandbox

M10 adds a capability-oriented WASI Snapshot Preview 1 host layer. `Engine` does not automatically enable WASI: embedders must create `WasiCtx` and explicitly call `add_wasi_to_linker`. At this stage, the CLI links it only when `--wasi` or a WASI capability option is supplied.

## Default security boundaries

`WasiCtx::builder()` starts without inherited host arguments, environment variables, directories, stdin or network access. Grant arguments through `arg`, environment through `env`, and directories through `preopened_dir`, individually. Embedders can use `preopened_dir_read_only` for read-only mounts, or `preopened_dir_with_permissions` with `WasiDirPerms`/`WasiFilePerms` to separately restrict directory operations and inherited file permissions. `inherit_args` and `inherit_env` are deliberately explicit names for privileged operations.

The four Preview 1 `sock_*` ABIs are always linkable. Supply host-created descriptors through `preopened_tcp_listener` or `preopened_tcp_stream`, or grant [specific outbound capabilities](network.md) through `allow_tcp`, `allow_tls` and `allow_dns`. The runtime provides no ambient socket creation, bind or connect.

Preopened directories retain open `cap_std::fs::Dir` capability handles rather than host absolute paths to resolve later. Guest paths must be nonempty relative paths containing only normal components; absolute paths, `.`, `..`, and platform prefixes are rejected. Open, create, metadata, rename, and delete operations are always relative to the handle, preventing traversal, symlinks outside the root, or replacement directories after host renames from redirecting an existing capability.

## Preview 1 interfaces

Registered `wasi_snapshot_preview1` calls include:

- `args_get`, `args_sizes_get`, `environ_get`, `environ_sizes_get`;
- `clock_res_get`, `clock_time_get`, `random_get`;
- `fd_read`, `fd_write`, `fd_pread`, `fd_pwrite`, `fd_close`, `fd_renumber`, `fd_seek`, `fd_tell`, `fd_sync`, `fd_datasync`, `fd_advise`, `fd_allocate`;
- `fd_fdstat_get`, `fd_fdstat_set_flags`, `fd_fdstat_set_rights`, `fd_filestat_get`, `fd_filestat_set_size`, `fd_filestat_set_times`, `fd_readdir`, `fd_prestat_get`, `fd_prestat_dir_name`;
- Descriptor permissions can only decrease. All supported fd/path operations check corresponding Preview 1 rights and reject excess access with `ENOTCAPABLE`;
- `path_open`, `path_create_directory`, `path_remove_directory`, `path_unlink_file`, `path_rename`, `path_link`, `path_symlink`, `path_readlink`, `path_filestat_get`, `path_filestat_set_times`;
- `poll_oneoff`, `sched_yield`, `proc_exit`, `proc_raise`.

stdout/stderr are retained in `WasiCtx` for the embedder to read. `proc_exit` maps to `Trap::ProcessExit`. `proc_raise` succeeds for ignored signals and maps terminating/stopping signals to `Trap::ProcessSignal`; it never sends native signals to the host process. `poll_oneoff` supports realtime/monotonic clocks, regular-file/standard-stream readiness, mixed subscriptions, and per-subscription error events. It is a bounded synchronous wait, not an asynchronous reactor.

Deterministic mode fixes the wall clock and uses a seeded pseudorandom stream for test replay. Default-mode random bytes come from the OS CSPRNG. Deterministic randomness must not be used for keys, tokens, or other security purposes.

## Budgets, deadlines, and cancellation

`WasiLimits` defaults to 128 open descriptors, 16 MiB per I/O operation, 4 KiB guest paths, 4096 retained audit events, and a 60-second limit per blocking `poll_oneoff`. The Core runtime continues to limit decoded size, call depth, value stacks, memory pages, table elements, and GC objects. Use a Store epoch deadline or a cancellation handle to interrupt long-running guest code.

Each `Engine` holds a shared monotonic epoch. Callers set an absolute deadline with `Store::set_epoch_deadline` and call `Engine::increment_epoch` from a timer thread; the interpreter returns `Trap::EpochDeadlineReached` at the next instruction boundary. `CancellationHandle` likewise produces `Trap::Cancelled` once its thread-safe flag is observed. Both are cooperative interruptions and do not terminate host threads.

## Threat model and auditing

Untrusted assets include Wasm binaries, all pointers/lengths in linear memory, arguments, environment values, and guest paths. The trusted computing base includes Wasmd, the Rust standard library/OS interfaces, embedder configuration, and host-side owners of preopened directories. Wasm cannot obtain native pointers directly; Caller exposes only bounds-checked memory handles.

Key protections:

- All guest pointers, lengths, iovecs, and integer arithmetic are checked for bounds/overflow; errors become WASI errno values. Host panics are still caught as traps at the runtime boundary.
- Preopens and subdirectories retain open `cap_std::fs::Dir` capability handles. File opens, metadata, and directory mutations do not resolve host absolute paths again, so host renames cannot redirect guest capabilities to replacement directories.
- Paths use deny-by-default capability resolution; escaping paths, symlinks outside the root, and non-preopened descriptors are rejected.
- Environment, arguments, filesystem, and networking are never implicitly inherited. Every CLI grant is visible on the command line.
- Resource limits, epochs, and cancellation reduce memory, descriptor, I/O, and CPU denial-of-service risk.
- Audit events record only stable operation names, guest-visible paths, and errno values, excluding file contents, random bytes, environment values, and host absolute paths. Storage stops growing at the limit.

Escape/fuzz audit regressions in this phase cover directory `..`, out-of-bounds linear memory, oversized paths, empty socket capabilities, socket rights, resource errno values, deterministic clock/random, stdio, and `proc_exit`. The implementation uses `forbid(unsafe_code)` throughout. Deployers must still restrict preopened directory/socket permissions and configure epoch deadlines or arrange cancellation for untrusted tenants. No execution deadline applies by default.

## Usage

```rust
use std::sync::Arc;
use wasmd::{Engine, Linker, WasiCtx, add_wasi_to_linker};

let engine = Engine::default();
let mut linker = Linker::new();
let wasi = Arc::new(
    WasiCtx::builder()
        .arg("app")
        .env("MODE", "batch")
        .preopened_dir_read_only("./data", "/data")
        .build()?,
);
add_wasi_to_linker(&mut linker, &wasi);
# Ok::<(), Box<dyn std::error::Error>>(())
```

CLI example:

```powershell
cargo run -p wasmd-cli -- run app.wasm --wasi --wasi-arg app --env MODE=batch -v ./data:/data --timeout-ms 5000
cargo run -p wasmd-cli -- run app.wasm --wasi --deterministic 7:123456
```

Preview 2 and the Component Model are not emulated in the Preview 1 compatibility layer; they proceed as separate subprojects.

See [M14 WASI Preview 1](M14_WASI_PREVIEW1.md) for the complete ABI inventory, descriptor-rights model,
directory-handle hardening plan, and current known TOCTOU boundaries.

## Acceptance results

Locked acceptance results at M10 completion:

- `cargo fmt --all -- --check`: passed;
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`: passed;
- `cargo test --workspace --all-features --locked`: 100 passed, zero failed;
- Core 3.0 baseline `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`: 258 `.wast` files and 65,294 directives passed, zero failures/skips; report: `target/m10-core-conformance.md`.
