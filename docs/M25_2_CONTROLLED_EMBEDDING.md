# M25.2: Controlled C Embedding Interfaces

> ABI 1.1 (`0x00010001`), 8 added symbols, 18 total; runtime package remains 1.0.0.
> Extends Core host embedding without a new Wasm guest ABI or default WASI access.
> Local acceptance completed 2026-09-07; next: M25.3.

## New capabilities

| New entry point | Semantics |
|---|---|
| `wasmd_v1_engine_new_limits` | Create immutable Engine with explicitly tighter memory-page, call-depth, and value-stack budgets |
| `wasmd_v1_instance_signature` | Query numeric parameter/result tags without guest execution; supports capacity probing for two arrays |
| `wasmd_v1_store_define_host` | Explicitly register Store-owned synchronous numeric host imports |
| `wasmd_v1_instance_new_linked` | Instantiate using only that Store's registered imports; callbacks may run during start |
| `wasmd_v1_memory_size` | Query memory pages by export name |
| `wasmd_v1_memory_read` | Copy to caller buffers without returning memory pointers |
| `wasmd_v1_memory_write` | Copy from caller buffers without partial writes on bounds failure |
| `wasmd_v1_memory_grow` | Grow within original Store/module limits and return old page count |

Existing 10 symbols, statuses, numeric layouts, and ownership remain unchanged. `WASMD_ABI_V1` still denotes
the 1.0 minimum; new `WASMD_ABI_CURRENT` identifies the header version. Clients check matching major and a
sufficient minor for used entry points, not full-integer equality that rejects compatible minor updates.

## Default permissions and explicit configuration

`engine_new` retains defaults. `engine_new_limits(backend,pages,depth,stack,out)` only tightens limits:
pages 0–256, depth 1–128, stack 1–65536; invalid settings return ARGUMENT. Decoder/table/GC/input budgets
are unchanged. Stores inherit Engine policy and always enable finite fuel. A zero-page budget can reject modules
requiring initial memory; instantiation failures return LINK. These are local limits, not process RSS, peak
compilation memory, or callback wall-clock budgets.

Registering imports **does not change** `instance_new`, which still uses an empty Linker. Only explicit
`instance_new_linked` uses that Store's registry. WASI, environment, filesystem, networking, and process functions
are not autodiscovered. Standard Core linking validates import names/types. M25.1 default-deny tests remain.

## Callback and context lifetimes

See header `wasmd_host_callback_t`: callbacks receive `uint64_t context`, read-only numeric arguments, writable
numeric results, and exact lengths. Parameters/results are limited to 256 i32/i64/f32/f64 values; names are
explicit-length UTF-8, at most 4096 bytes each. Each Store permits 64 registrations; duplicates return ARGUMENT,
without replacement/unregistration. Capacity, Store identity, and duplicates are checked before constructing host functions.

- Registration copies names/types. After success, callback/context obligations last until **successful Store
  deletion**. Failed registration acquires no lifetime obligation; failed instantiation does not undo registration.
- Context is a caller-managed integer ID that Wasmd neither dereferences, allocates, nor frees; no implicit
  finalizer exists. Applications can maintain a mapping and release its resources after Store deletion.
- Callbacks must remain callable on the same OS thread and their code library must stay loaded. They may run
  in `instance_new_linked` start functions; validity only until the first invoke is insufficient.
- Engine/Module handles may be released early; Store retains ownership. After Store deletion, remaining Instance
  calls return HANDLE and cannot invoke invalid callback/context state.
- Callbacks run synchronously; only return 0 means success, with every result initialized to its exact type.
  Nonzero returns, wrong tags, nonzero reserved fields, or invalid high bits become host traps: TRAP for calls, LINK for start failures.
- Callback arrays are temporary scratch storage: never retain addresses, overrun, access concurrently, or hand
  them to async tasks. Handle C++ exceptions, Rust unwinds, and `longjmp` internally; none may cross the callback ABI.
- Ordinary C API reentry, including deletion, calls, registration, and memory access, returns BUSY. ABI/last-error
  queries remain available; the outer operation's final status replaces temporary callback errors. This phase
  provides numeric callbacks only, without Caller memory or reentrant calls.

Rust unwind capture and thread quarantine remain, but C/C++ exceptions and invalid addresses are not recoverable
inputs. External host code is trusted and outside the guest sandbox. Guest fuel does not bound its I/O, allocation,
duration, or infinite loops; this phase provides no async callbacks or host timeouts.

## Signature queries and memory copies

Signature queries return two tag arrays. If either capacity is insufficient, BUFFER reports both required
lengths and leaves both arrays unchanged. Unsupported types return UNSUPPORTED. Queries never execute guests,
including `() -> ()`, unlike legacy `instance_call`, where zero capacity may invoke a zero-result function.

Memory operations resolve `instance + store + export name` each time and verify the Store is live and owns
the Instance. They create no extra handles and expose no addresses. Size/growth uses 64 KiB pages; copy offsets
are `uint64_t` bytes. Unrepresentable offsets return ARGUMENT; out-of-bounds ranges return TRAP. Copies are
limited to 16 MiB. Empty buffers may use NULL, but zero-length ranges must still be valid, including memory end.
Failed checks never partially write guest memory; reads stage data first and preserve caller output on failure.
Growth beyond policy, module max, arithmetic, or allocation limits returns LIMIT without growth; success returns
old pages and zeroes new memory. Host memory operations consume no guest fuel and are outside guest instruction metering.

All raw pointers must be valid, aligned, accurately sized, with initialized inputs, writable outputs, no overlap,
and no concurrent access. Null/alignment checks do not prove address accessibility. Memory copies are not a shared-memory
transaction protocol; callers must provide synchronization/application protocols.

## Examples and reproduction

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1 -OutputDirectory target/m25-2-native
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-2.ps1
```

`examples/hello.c` verifies legacy functionality; `examples/embedding.c` verifies configuration, explicit imports,
callbacks/reentry, signatures, memory copies/growth. Both compile as C11/C++17 with `/W4 /WX` and link real Windows x64 DLLs:

```text
wasmd C ABI v1: answer=42
wasmd C ABI v1.1: host=42 memory=ok
```

Local gates cover default/all-features DLLs; native examples select the interpreter, while Rust C API tests
cover both backends. Added fuzz memory seeds and valid-buffer replay check in-bounds/out-of-bounds copies without
fabricated pointers. Extended libFuzzer, ASan/Miri, Linux/macOS, and static linking are not claimed as accepted.
See [M25.2 acceptance](M25_2_ACCEPTANCE.md).

Next: M25.3 generated headers, ABI inventory/guards, and platform library acceptance. This phase does not deliver
Component/WASI C bindings, callback Caller memory, async callbacks, context finalizers, or independent memory
borrows. Parent M25 has not reached final freeze.
