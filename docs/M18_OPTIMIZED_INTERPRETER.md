# M18 compact bytecode and optimized interpreter

M18 replaces production Core execution over the nested specification AST with a validated,
portable Wasmd bytecode. The specification AST remains available through `Module::core` for
inspection, while instantiated functions execute only the lowered representation. The interpreter
backend compatibility version is now `2`; caches produced for backend version `1` are rejected and
must be regenerated from the original Wasm bytes.

## Representation and lowering

Each function is lowered immediately after binary validation into `CompiledFunction`:

- the dispatch stream contains fixed eight-byte `Bytecode` cells (`opcode`, `u32 operand`);
- variable-size WebAssembly instructions live in an immutable side table and are referenced by
  index, so the hot loop no longer clones an `Instruction` for every step;
- nested block, loop, if and try-table trees become flat code ranges;
- primary/alternate arm boundaries, loop headers, catch tables and block parameter/result arities
  are pre-resolved once rather than reconstructed during every invocation;
- every fixed-width conversion is checked and returns a typed preparation error instead of
  truncating or panicking.

`PreparedModule` owns the validated module and lowered functions through immutable `Arc` storage.
Cloning a compiled `Module` and instantiating it therefore shares both the specification tree and
bytecode rather than cloning every function body. Runtime unit tests retain an AST body only for
the reference interpreter; production builds do not.

## Execution semantics and safety

The explicit M17 continuation stack now stores direct bytecode PCs and range ends. Branching to a
loop resets the PC to its precomputed header; branching out of a block restores the recorded value
height and arity. Exception unwinding uses the same pre-lowered catch metadata. Direct, indirect,
reference and tail calls preserve the existing explicit activation stack.

Fuel is still charged exactly once before every guest instruction. Cancellation, epoch and fuel
checking share that checkpoint; the former duplicate interrupt read in the continuation loop was
removed, while suspended host continuations retain an explicit interrupt check before every poll.
No unsafe code, executable memory or native-code cache is introduced. `Value` remains an unboxed
tagged value on the reusable operand stack.

## Differential and performance gates

The runtime compares compact bytecode with the retained AST reference implementation over 256
deterministic pseudo-random arithmetic inputs. Results, traps and remaining fuel must match exactly.
Dedicated vectors cover divide-by-zero, nested blocks, branches, loops, indirect/reference/tail
calls, exceptions, memory, SIMD and GC; the locked Core suite remains the authoritative broad
compatibility gate.

The release benchmark adds a 193-instruction long-basic-block workload. The accepted Windows
sample recorded 33 ns per interpreted guest instruction (about 30.0 million instructions/second).
Against the pre-M18 same-host baseline, preparation moved work from instantiation into compilation:
instantiation improved by about 27.0%, compile+validation increased by about 21.5%, and the tiny
two-instruction invoke changed by about 6.6%. All M18-owned metrics pass a 25% regression budget.
Async dispatch remains recorded but is excluded from this milestone-specific comparison because
M18 does not modify the M17 worker executor and Windows scheduling noise dominates that metric.

Reproduce the measurement and comparison:

```bash
bash scripts/benchmark.sh --output target/m18-benchmark.md --json-output target/m18-benchmark.json
bash scripts/check-benchmark.sh --baseline target/m11-benchmark.json \
  --candidate target/m18-benchmark.json --max-regression-percent 25 \
  --exclude-metrics async_dispatch_ns_per_op
```

## Acceptance checklist

1. `[x]` Validated functions lower into a flat fixed-width dispatch stream with pre-resolved
   control ranges, catch metadata and block arities.
2. `[x]` Production continuation execution uses compact bytecode without per-step instruction
   cloning or AST path reconstruction.
3. `[x]` Fuel/trap/cancellation/epoch semantics remain exact; host suspension stays interruptible.
4. `[x]` AST/bytecode randomized differential tests match values, traps and remaining fuel.
5. `[x]` Backend/cache compatibility is advanced to interpreter version 2.
6. `[x]` Same-host release performance stays within the M18 regression budget and records
   long-basic-block interpreter throughput.
7. `[x]` Workspace tests, locked Core/Component conformance, strict Clippy, formatting and patch
   integrity pass on the same tree.
