# M25.4 Follow-up Acceptance: Loading Failures and Real Process Isolation

> [Archived M25 report](M25_C_API_AND_BINDINGS.md). Paths and commands apply to the historical test build.

> Date: 2026-09-07. Continues local M25.4 strengthening without entering M25.5.
> [Initial M25.4 acceptance](M25_4_ACCEPTANCE.md) and archive remain; these results supplement rather than overwrite evidence.
> No commits, pushes, publication, or GitHub Actions; macOS pending.

## Changes in this round

1. Missing `wasmd_v1_abi_version` or required symbols now produces `ImportError` naming the symbol instead of ctypes `AttributeError`. Compatibility is checked before binding other entry points.
2. Startup checks add size_t width, all tag/reserved/bits offsets, and callback width, rejecting nonconforming 64-bit layouts before loading.
3. Six loader tests cover missing version/ordinary symbols, incompatible-version check order, compatible minors/all prototypes, free-threaded rejection, and invalid layouts. Controlled fake libraries avoid guessed addresses; mocks are not native execution tests.
4. Independent `process_probe.py` loads the library and executes answer=42 in a real spawned child. Linux also rejects post-fork loading, fuel updates, and Store closure. Fork intentionally holds the loader mutex to prove rejection precedes inherited-lock acquisition. Parent instances still work afterward.
5. Windows/Unix gates include these local probes, with timeouts and cleanup of their own children.

Public APIs, Python preview 0.1.0, C ABI 1.1, and Rust runtime are unchanged. This wheel differs from the first and has a separate digest; unpublished version numbers are not unique build identities.

## Acceptance scope

Each group has **26 existing + 6 loader = 32 tests**. Windows CPython 3.12.14 and Linux CPython 3.11.2 each verify:

| Native library | Actual backend | Rounds per platform |
|---|---|---|
| interpreter | interpreter | 20 × 32 |
| Cranelift | interpreter | 20 × 32 |
| Cranelift | Cranelift | 20 × 32 |

60 rounds per platform, **120 rounds / 3,840 executions** total; repeats are not distinct cases. All final rounds passed without failures/skips. Both native examples passed all configurations/platforms. Each configuration adds one probe: 3 actual spawn children per platform and 3 additional Linux fork children. Probes are excluded from the 32-test counts and are not extended multiprocess stress.

Actual Linux probe output:

```text
spawn: independent child answer=42
fork: inherited handles and library rejected before loader lock
parent: original instance remains usable
```

Windows prints only spawn/parent lines; no Windows fork test is claimed. Fork remains unsupported for execution: tests verify rejection, not post-fork Wasm support. Free-threaded Python remains unsupported; its negative simulates environment checking rather than native acceptance.

## Build and reproduction

```bash
bash scripts/check-m25-4.sh --python-executable python3
```

Windows rebuilt/installed an offline wheel into a fresh directory, checked imports, ran Rust C API tests for both libraries (19 each), 6 tool tests, inventory/header checks, fmt, and diff. Full specifications were not rerun and no Rust core functionality was added.

Windows logs/install: `target/m25-4-737c5c3f085c4a2294a4d90c634a7800`.
SHA-256 of `wheels/wasmd-0.1.0-py3-none-any.whl`:
`87de8ced43d83a8878509b30c571816c174da5de3fb396e78543dc4f0ecb4491`.

Linux uses the same container and M25.3-accepted SOs as the first round, reusing the **new installation directory** above, not old sources/packages. All three installed modules match source hashes in `installed-source-hashes.log`. Native libraries were not rebuilt; Linux pip installation/MSRV acceptance are not claimed.

```sh
bash scripts/check-python-bindings.sh \
  /workspace/target/m25-3-linux/sdk-interpreter/libwasmd_c_api.so \
  /workspace/target/m25-3-linux/sdk-cranelift/libwasmd_c_api.so \
  /workspace/target/m25-4-737c5c3f085c4a2294a4d90c634a7800/site \
  /results
```

Repository mounts read-only at `/workspace`; `target/m25-4-followup-linux` mounts writable at `/results`. Environment/library provenance and capability boundaries follow initial acceptance. macOS, Python 3.10, extended fuzzing, and costs retain separate requirements.

## Persistent evidence

[Follow-up evidence](acceptance/m25-4-followup-windows-linux-x86_64.zip) contains 157 files: 156 logs/hash records and this wheel, excluding large libraries.
Archive SHA-256: `e24be4078abf9e374b5b24389e68e3d7a5e2484981f6523acfb48baf93a6d273`.
Initial M25.3/M25.4 Markdown/ZIP records are retained, without changes to historical test counts.
