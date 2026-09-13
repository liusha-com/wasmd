# M25.4 Local Acceptance: Python Binding and Language Integration Contracts

> Date: 2026-09-07. **M25.4 local scope complete**; next: M25.5; parent M25 incomplete.
> User required no commits, pushes, or GitHub Actions; no PyPI/NuGet/Go packages were published.
> M25.3 macOS acceptance remains pending; this is not three-platform completion.
> Follow-up loading diagnostics and real spawn/fork probes: [M25.4 follow-up acceptance](M25_4_FOLLOWUP_ACCEPTANCE.md).
> Original 26 tests and wheel/archive hashes are retained rather than overwritten with later data.

## Deliverables

- Python developer package `wasmd 0.1.0`: Library, Engine, Module, Store, Instance, numeric/error types. Versioned separately from native runtime; checks ABI major=1/minor>=1 and binds 18 explicit prototypes.
- Explicit trusted native-library paths, no default search/downloads, 64-bit ctypes layout checks.
- Deterministic `with` release and idempotent close; thread/process/Engine checks, no copy/pickle/post-fork reuse. GC finalizers never delete handles; forgotten close retains resources as documented.
- Multiple numeric results/raw bits, pure signatures, Store-owned synchronous callbacks, memory copy/growth. Strong callback roots last until successful native Store deletion. BaseException becomes chained TRAP/start LINK; Python rejects creation/release/execution reentry.
- Offline wheels/installations, local Windows/Unix gates, Hello/embedding examples, Go/.NET integration designs.

Rust runtime, C API execution, ABI baselines, and Cargo dependencies are unchanged. Go/.NET deliver concrete integration/acceptance constraints, **not installable SDK implementations**. See the [Python README](../bindings/python/README.md) and [language contract](M25_4_LANGUAGE_BINDINGS.md).

## Final results

| Item | Windows x86_64 | Linux x86_64 |
|---|---|---|
| Python | CPython 3.12.14 / MSVC 1944 | CPython 3.11.2 / GCC 12.2.0 |
| Native library | Built this round with Rust 1.85.1, MSVC | M25.3-accepted interpreter/Cranelift SOs |
| Interpreter library / interpreter backend | **20 × 26 passed** | **20 × 26 passed** |
| Cranelift library / interpreter backend | **20 × 26 passed** | **20 × 26 passed** |
| Cranelift library / Cranelift backend | **20 × 26 passed** | **20 × 26 passed** |
| Two examples × three configurations | **6 passed** | **6 passed** |

Both platforms total **120 rounds / 3,120 Python test executions, 0 failures, 0 skips**: repetitions of 26 tests, not 3,120 distinct cases. Each round also runs 300 Module/Store/Instance create-call-close cycles to check release, including Store/callback roots on exceptional `with` exit.

The 26 tests cover ABI major/minor, 18 prototypes/status/layout/callback declarations against independent baselines, four numeric types and raw NaN/negative-zero bits, ranges/type errors, pure void queries/single invocation, default host denial and opt-in/start, duplicate/excess registration, callback GC survival/post-close release, roots retained on failed close, BaseException/invalid-result traps, reentry, nonpartial out-of-bounds writes/zeroed growth, parent closure, cross-Engine/thread rejection and independent threads, process identity, copy/pickle rejection, fuel/compile/trap/unsupported errors, missing libraries/no fallback, UTF-8 export names, and lifecycle loops. Process identity simulates PID changes, not real fork stress.

Windows additionally passed:

- `cargo test -p wasmd-c-api`: **19 tests** per feature configuration (17 unit + 1 ABI + 1 corpus).
- `wasmd-c-api-tools`: **6 tests**, generated-header/independent-inventory checks.
- C API/tools all-targets/all-features Clippy with `-D warnings`.
- `cargo fmt --all -- --check`, `git diff --check`.
- Offline wheel build/install into fresh targets and installed import-path assertions.
- Wheel contents: Python files, metadata, full Apache-2.0 LICENSE, no DLL/SO/dylib/PYD.

This is targeted regression for the new Python boundary, not a new full workspace/Core/Threads run. Latest complete Windows 647 passed / 2 ignored and dual-backend results belong to [M25.3](M25_3_ACCEPTANCE.md), not tests rerun this round.

## Environment, package, and reproduction

Final Windows gate:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-4.ps1 -PythonExecutable C:\path\to\python.exe
```

Requires installed Python/pip/setuptools >= 77; local setuptools was 84.0.0. Scripts use `--no-index --no-deps --no-build-isolation` without fetching dependencies. Cargo runs serially with `--locked -j 1`. Fresh directories preserve prior candidates/logs. Final directory: `target/m25-4-28181333621749b3a8548e86420b056d`.

Final wheel: `wheels/wasmd-0.1.0-py3-none-any.whl`, SHA-256:
`08dea8fdaf5ec0e129d2267db76d0e94834318f8097cc3ac57c39ae4e0e29150`.
Pure-Python `py3-none-any` does not make native libraries architecture-independent; matching 64-bit libraries remain required. Unsigned/unpublished; checksums record integrity, not trusted provenance.

Linux uses existing `wasmd-fuzz-tool:latest`; image/native-SO nightly details are in M25.3. Libraries were not rebuilt, so this is not Linux Rust MSRV acceptance. Repository mounts read-only at `/workspace`; `target/m25-4-linux-final` mounts writable at `/results`. The image lacks pip, so it reuses the first Windows installed pure-Python directory, without claiming Linux pip installation. All three modules in both Windows installs match final-source SHA-256 hashes in `installed-source-hashes.log`; final tests use the same updated test file.

```sh
bash scripts/check-python-bindings.sh \
  /workspace/target/m25-3-linux/sdk-interpreter/libwasmd_c_api.so \
  /workspace/target/m25-3-linux/sdk-cranelift/libwasmd_c_api.so \
  /workspace/target/m25-4-7b3018c93ca64fb785ac9fd25de63f4f/site \
  /results
```

Successful examples print the following in all three configurations on both platforms:

```text
wasmd Python: answer=42
wasmd Python: host=42 memory=ok
```

## Persistent evidence and remaining boundaries

[Local evidence](acceptance/m25-4-windows-linux-x86_64.zip) contains **154 files**: 153 logs/hash records and one wheel, excluding large native libraries/executables.
Archive SHA-256: `6f71be80b98a527910759e1ec853e45b727ac1d68db7ac02e0b6427416965971`.
Logs include both Windows DLL/Linux SO hashes and source/installed content hashes.

macOS, Python 3.10, 32-bit, free-threaded Python, and subinterpreters remain untested. Live unload, async callbacks, Caller memory, and WASI/Component Python bindings are unsupported. Forced interruption, interpreter shutdown, abort/OOM are outside exception guarantees. Host Python is trusted and not fuel-limited. Extended fuzz/ASan/Miri, platform CI, and release call costs were not run; final ABI freeze is not claimed. Next: **M25.5 freeze audit, lifecycle/extended fuzz/cost, and parent final acceptance**. Other-platform/toolchain requirements remain separate, not replaced by local passes.
