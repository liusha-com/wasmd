# wasmd-c-api

Versioned Core C embedding for wasmd (ABI 1.1). This is a host API, not a
new guest ABI or an implementation of the wasm-c-api standard.

From the repository root:

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1
```

The native gate compiles `examples/hello.c` as C11 and C++17, links the actual
Windows x64 DLL and checks `wasmd C ABI v1: answer=42`. It also builds
`examples/embedding.c` in both languages and checks
`wasmd C ABI v1.1: host=42 memory=ok`. Use
`--features cranelift` to include the optional backend. The default is interpreter
only; an unavailable backend is rejected, never silently substituted.

Read [the header](include/wasmd.h) before calling. Handles are integer IDs owned
by their creating OS thread and library load. Release them with
`wasmd_v1_handle_delete`, never `free`. All buffers are caller-owned; pointers
must be valid, aligned, correctly sized, disjoint and free of concurrent access.
The library cannot validate arbitrary memory addresses or contain invalid-pointer
faults. A caught Rust unwind quarantines the thread; cleanup remains available.

Binary Core modules and numeric exports are exposed. The legacy instance constructor
uses an empty linker. ABI 1.1 adds explicit Store-owned numeric host callbacks,
an opt-in linked constructor, signature queries, tighter engine limits and bounded
memory copy/grow APIs. No implicit WASI permissions, Component C bindings or borrowed
linear-memory pointers. All stores use finite fuel (host work is not fuel-bounded).

ABI version: `0x00010001` (major/minor), independent of runtime package version.
Existing ABI 1.0 symbols/values remain compatible; check major and minimum minor.
The v1 subset is still growing; final ABI freeze remains a later M25 stage.
M25.4 provides a [Python development binding](../../bindings/python/README.md)
and Go/.NET integration contracts (not Go/.NET SDKs). M25.3 adds source-driven headers, an independent ABI inventory, native
dynamic/static linkage gates and unsigned SDK candidates. See the acceptance record
for platforms actually tested; a configured CI matrix is not a completed test run.

```text
cargo run -p wasmd-c-api-tools --locked -j 1 -- check
cargo run -p wasmd-c-api-tools --locked -j 1 -- generate
```

Do not edit include/wasmd.h manually. Generation refuses ABI drift and never updates
abi/v1.1.txt automatically. Common header contracts live in abi/contract.h.in.
Use scripts/check-c-api-linkage.ps1 on Windows or check-c-api-linkage.sh on Unix for
C11/C++17 shared/static consumers. Full Windows gate: scripts/check-m25-3.ps1.
SDK creation/verification and release limitations are documented in
[M25.3](../../docs/M25_3_ABI_AND_DISTRIBUTION.md).

See [the plan](../../docs/M25_C_API_AND_BINDINGS.md),
[callback/memory contracts](../../docs/M25_2_CONTROLLED_EMBEDDING.md) and
[local acceptance](../../docs/M25_2_ACCEPTANCE.md). Run the full local gate with
`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-2.ps1`.
