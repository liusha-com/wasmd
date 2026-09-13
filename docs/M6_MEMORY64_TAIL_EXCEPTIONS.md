# M6 Multi-memory, memory64, Tail Calls, and Exceptions Design

M6 extends Wasmd's address model and nonlocal control flow while preserving three constraints: validation before execution, no `unsafe`, and explicit resource limits.

## Multi-memory and memory64

- The low six bits of the Core 3.0 memarg store the alignment exponent; bit 6 signals an explicit memory index, otherwise memory 0 is used. Offsets use full `u64` LEB128.
- Each scalar and SIMD memory instruction uses `i32` or `i64` addresses according to the target `MemoryType::index_type`. `memory.size`, `memory.grow`, and `memory.fill` also use the target memory's address width.
- `memory.copy` uses each memory's address width for destination and source. Length is `i64` only when both memories are memory64, otherwise `i32`. Data offset/length for `memory.init` remain `i32`.
- Specification-level memory64 limits allow up to `2^48` pages; actual allocation remains constrained by `RuntimeConfig::max_memory_pages`, host `usize`, and the allocator. An unsupported minimum capacity produces an instantiation resource error; dynamic out-of-bounds access produces `MemoryOutOfBounds`.

## Tail calls

- The AST and binary layers cover `return_call`, `return_call_indirect`, and `return_call_ref`.
- The validator requires callee results to match the current function's results and marks the current control stack unreachable after a tail call.
- The interpreter returns the target and arguments through `Flow::TailCall`. The outer invocation trampoline creates the next function's locals/operand stack in place without calling `Store::enter_call`, keeping tail recursion at constant activation depth.
- M7 tightened `return_call_ref` to require a concrete typed function reference while retaining defensive runtime signature checks.

## Exceptions

- Tags describe payloads using parameter-only `FunctionType` values with no results. `TagHandle` uses reference identity to distinguish tags with identical signatures but different origins and supports linker imports/exports.
- `ExceptionReference` stores tag identity and an immutable payload; `Value::ExnRef` supports nullable exnref, catch_ref/catch_all_ref, and throw_ref.
- `try_table` matches ordered catch clauses outside the protected block. A matching tag handler sends the payload, plus an optional exnref, as branch values to the target label. Unmatched exceptions continue unwinding; ordinary traps are not caught.
- Exceptions escaping the public call boundary are represented as `Trap::UncaughtException`, remaining distinguishable from execution traps.

## Test boundaries

Current tests cover M6 encodings, tag sections/exports, memory64 type checks, multi-memory reads/writes, all three tail-call forms, constant-depth tail recursion, tag payload catches, catch-all exception references, and rethrowing. The full official `.wast` suite depends on the M8 text frontend and WAST harness.
