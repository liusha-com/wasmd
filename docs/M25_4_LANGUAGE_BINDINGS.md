# M25.4: Python Binding and Go/.NET Integration Contracts

> 2026-09-07. Python developer preview 0.1.0, based on native C ABI 1.1; not a final ABI freeze.
> User confirmed no commits, pushes, or GitHub Actions. M25.3 macOS acceptance remains pending without blocking this phase.

## Deliverables and layers

`bindings/python` is an independent pure-Python package supporting offline build/install without third-party runtime dependencies. `_abi.py` declares 18 entry points and cdecl callbacks, checking ABI major=1/minor>=1 and numeric layouts. `_values.py` handles copied buffers and explicit conversion. Public APIs wrap Library, Engine, Module, Store, Instance, ValType/Value, and Status/WasmdError/UsageError. Rust runtime, C ABI implementation, Cargo dependencies, and ABI inventory are unchanged.

Callers provide explicit trusted native-library paths, without PATH/cwd guessing, downloads, or wheel bundling. One normalized path reuses a resident library object; unloading and cross-library handles are unavailable. The binding uses standard-library ctypes. See [official ctypes documentation](https://docs.python.org/3/library/ctypes.html) for cdecl and strong callback references. ABI thread/Store lifetime requirements are stricter than general ctypes rules.

See the [Python README](../bindings/python/README.md) for installation, two complete examples, and APIs. `scripts/check-m25-4.ps1` builds/installs offline wheels into fresh directories, imports installed packages, and serially builds/tests interpreter/Cranelift DLLs. Unix scripts accept two previously verified native libraries and an install directory. No PyPI package was published; public-index name availability/publication review remains pending.

## Key semantics

- `with` calls `close()` on normal/exceptional scope exit; explicit close is idempotent on the creating thread. No `__del__` or weakref finalizer performs native release, avoiding wrong-thread GC deletion. **Dropping an unclosed wrapper does not release resources**; applications manage deterministic scopes.
- Creation thread objects/process IDs are recorded. Cross-thread use, post-fork reuse, copying, and pickle reject; independent threads may create independent objects. Children retain Python parents. Closing Engine/Module leaves existing instances usable; closing Store prevents execution.
- Native-library objects strongly root callbacks until native Store deletion succeeds. Failed close retains handles/callbacks. Callback/Store cycles still require close, not GC.
- `signature()` is pure. Calls obtain types, validate arguments, allocate exact result arrays, then execute once; no zero-capacity probing that might execute void functions twice.
- Ordinary i32/i64 arguments require signed ranges, rejecting bool and silent overflow. `Value`/`call_values` support raw bits. Ordinary float conversion does not promise every NaN payload.
- Host callbacks require explicit `linked=True`, supporting start, multiple numeric results, and zero results. Arguments copy to Python values; tuple/list results are all encoded/validated before output arrays are written.
- Python `BaseException` is caught in callbacks and returned as host failure; the outer call raises chained `WasmdError` (TRAP/start LINK). Temporary exception slots clear when native execution ends. Python rejects reentry including creation/closure.
- Memory reads/writes copy at most 16 MiB each; growth retains ABI budgets. Finite fuel does not constrain Python callbacks, and no implicit WASI/Component/network/file permissions are added.

Recovery is not guaranteed for forced async interruption, interpreter shutdown, OOM/abort, or invalid native code. Private wrapper attributes are not a security boundary against malicious Python hosts.

## Go integration contract (design deliverable, not a published binding)

Goroutines may move between OS threads. The proposed binding uses a dedicated goroutine calling `runtime.LockOSThread()` before its first handle and unlocking only after all handles close. Other goroutines submit operations through bounded queues, never raw handles. Locking/unlocking around each C call separately is insufficient. This design follows [official Go runtime documentation](https://pkg.go.dev/runtime#LockOSThread) and Wasmd's thread-affinity contract.

- Connect generated `wasmd.h` through cgo/C trampolines. Use uint64/uint32 for handles/statuses and C.size_t, not Go int width assumptions. Check 64-bit hosts and CValue size/align/offsets 16/8/0,4,8 at startup.
- Byte/tag/value slices provide valid nonoverlapping buffers only during synchronous calls; native code retains no pointers. Do not store Go object addresses in `uint64_t context`; use integer `runtime/cgo.Handle` tokens and C trampolines to look them up in Go. Delete tokens only after successful Store deletion; see [cgo.Handle documentation](https://pkg.go.dev/runtime/cgo#Handle).
- Schedule `Close` on the owner and zero state after success; retain it on native failure. Never call C ABI from Go finalizers. Module/Store preserve Engine identity; Instance preserves Store; reject cross-owner use.
- Callback Go entry points use same-stack `defer/recover` to convert panics to nonzero status. Never unwind across C, call Goexit, block on the owner's queue, or reenter Wasmd.
- On native failure, immediately copy last-error on the owner thread before returning a stable-status Go error. Retain no scratch pointers and never automatically retry potentially effectful guest calls.
- Before claiming a Go SDK, test migration rejection, callback GC/token lifetimes, panic, repeated Close, start, numeric bits, memory bounds, and ownership stress.

## .NET integration contract (design deliverable, not a published NuGet binding)

The proposed implementation uses a dedicated `Thread` for every handle operation, never direct use from async continuations/thread pools. `Dispose` runs on the owner; other threads use bounded request queues. Callbacks must not synchronously wait on that queue, which could deadlock. Locks do not replace OS-thread affinity.

- P/Invoke/cdecl mappings: `uint64_t -> ulong`, `uint32_t -> uint`, `size_t -> nuint`; 64-bit only. Value uses explicit or asserted sequential layout: size=16, align=8, tag/reserved/bits offsets=0/4/8. Convert strings to UTF-8 byte[] and pass byte lengths, not UTF-16 character counts.
- Callback delegates use `[UnmanagedFunctionPointer(CallingConvention.Cdecl)]`. Store owns strong roots/GCHandles established before registration and released only after successful native Store deletion. `GC.KeepAlive` only during registration cannot preserve later callbacks. See [official callback documentation](https://learn.microsoft.com/en-us/dotnet/standard/native-interop/marshalling-a-delegate-as-a-callback-method).
- Ordinary `SafeHandle.ReleaseHandle` finalizers violate owner-thread requirements. Do not directly call handle_delete from finalizers. Use owner-scheduled IDisposable and deterministic closure; lost objects only diagnose/enqueue, without claiming release when the owner has stopped. See [SafeHandle documentation](https://learn.microsoft.com/en-us/dotnet/api/system.runtime.interopservices.safehandle).
- Catch recoverable managed Exceptions at callback boundaries and return nonzero; never cross native boundaries with managed exceptions. StackOverflow/process corruption is not guaranteed recoverable. Avoid async void callbacks.
- Pin/copy input/result arrays only for synchronous calls; never retain scratch pointers across await. Immediately copy thread-local errors on nonzero status before throwing; failed release retains delegate roots.
- Future NuGet implementations must test forced GC, owner exit, repeated/failed Dispose, synchronous callback exceptions, memory bounds, cross-library misuse, and numeric layouts. This contract is not implementation completion.

## Phase boundaries

M25.4 delivers the first Python binding and Go/.NET designs, excluding installable Go/.NET packages, WASI/Component C bindings, async host callbacks, 32-bit, and free-threaded Python. macOS remains pending under M25.3; no silent platform pass or CI run is added. See [M25.4 acceptance](M25_4_ACCEPTANCE.md) for actual local counts, environments, packages, and logs. M25.5 handles freeze audits, extended fuzz/lifecycle stress, and call costs; parent M25 remains incomplete.
