# wasmd-tiny-http: Wasmd-maintained transport fork

Package identity: **`wasmd-tiny-http 0.12.0-wasmd.1`**. The library/CLI dependency
alias stays `tiny_http` for API compatibility. This is a maintained fork, not an
upstream tiny_http release. It has not been published by this work.

Source: crates.io `tiny_http` **0.12.0**, copied from the locked Cargo source. Original
MIT/Apache-2.0 licenses, manifest and README are retained. Only the library sources
are required; upstream examples, benches and external integration fixtures are not vendored.

One runtime change in `src/util/task_pool.rs`: `TaskPool::spawn` compares reported
idle workers with the **already queued** task count instead of only testing zero.
A notified worker still counts as waiting until it reacquires the queue mutex.
Previously, a burst could queue more connections than available workers, and
keep-alive connections could leave later connections waiting indefinitely. This
was reproduced by the M20.5 real HTTP concurrency test (15/16 requests completed,
zero live instance reservations, final client timed out before entering the service).

The deterministic `queued_connection_reserves_the_reported_waiter` test models
that scheduling state. Because this file only uses `std`, run it without resolving
the upstream dev-dependencies:

```powershell
rustc --edition 2018 --test vendor/tiny_http/src/util/task_pool.rs -o target/m20-5-task-pool-tests.exe
.\target\m20-5-task-pool-tests.exe
cargo test --locked -j 1 -p wasmd-cli --test serve_lifecycle
```

The CLI has an explicit exact-version dependency on this package. It no longer
relies on a root `[patch.crates-io]` entry. This is not a claim of an upstream
fix or submission. Reassess/removal requires reproducing the regression against
an upstream replacement. The transport's connection threads and pre-parsed request
queue are still not a bounded ingress resource policy; use a front proxy for that.

Three warning-only cleanups accompany the fix: Unix-gate `PathBuf`, remove an
unused private `SequentialWriter` re-export, and annotate the intentional compile-time
`Send + Sync` assertion trait. No protocol behavior changes in those cleanups.

## Distribution contract

- Source builds resolve `wasmd-tiny-http` from this directory. Cargo normalizes
  path dependencies when packaging, retaining the renamed package and the exact
  `=0.12.0-wasmd.1` requirement. A packaged CLI cannot silently resolve upstream
  `tiny_http 0.12.0` instead.
- Binary release archives carry this fork's MIT and Apache-2.0 licenses plus this
  notice under `licenses/tiny-http/`. The SBOM identifies the maintained package.
- `scripts/check-http-transport.ps1` checks dependency identity, Cargo's package
  inventory, source/license inclusion and the deterministic scheduling regression.
  It does not publish, reserve a crate name or claim registry ownership.

Before a crates.io CLI release, an authorized maintainer must verify control of
the intended crate name, review and publish **this exact fork first**, then publish
the Wasmd workspace dependencies and CLI in dependency order. Suggested explicit
maintainer commands (not executed by this work):

```powershell
cargo publish --manifest-path vendor/tiny_http/Cargo.toml --dry-run
cargo publish --manifest-path vendor/tiny_http/Cargo.toml
# After all required workspace crates are available in the registry:
cargo publish -p wasmd-cli --dry-run
```

If the name is unavailable, choose a controlled name and update the manifest,
dependency pin and contract test together. The publication must fail closed when
the maintained version is unavailable; never substitute an unpatched upstream
dependency. Actual registry publication and downstream installation remain
separate, authorization-required release operations.
