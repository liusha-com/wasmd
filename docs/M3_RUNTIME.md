# M3 MVP Runtime Design

M3 provides the `wasmd-runtime` reference interpreter. Instantiation accepts only `ValidatedModule`, keeping decoding, validation, and execution state separate at the type level.

## Public model

- `Store` holds resource policies, cancellation state, and the current call depth.
- `Linker` resolves function, table, memory, and global imports by `(module, name)` and validates external type compatibility.
- `Instance` allocates definitions, initializes active element/data segments, runs start, and then exposes exports and function invocation.
- `Value` uses integers or raw IEEE 754 bits to preserve NaN payloads and signed zero across API boundaries.
- `Trap` distinguishes specification traps, resource exhaustion, and host errors; `InstantiationError` distinguishes linking, resource, initialization, and start failures.

## Execution and resource boundaries

The interpreter directly executes validated MVP ASTs, including structured labels, function frames, the operand stack, direct/indirect calls, and all Core 1.0 scalar numeric and memory instructions. The interpreter checks for cancellation and epoch deadlines at function entry and before instructions. `RuntimeConfig` limits call depth, per-frame value stack size, memory pages, and table elements.

Host functions receive type-checked immutable argument slices and return result values. Callbacks do not receive a mutable borrow of the current `Store`, so they cannot reenter that Store; nested execution must explicitly use another Store. Host panics are caught at the boundary and converted to `Trap::Host`.

## Beyond M3

M3 is limited to Core 1.0. Bulk memory, multi-value, and reference-type instructions belong to M4; WAT/WAST and the official specification test harness belong to M8; WASI follows in M10.
