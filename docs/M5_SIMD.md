# M5 SIMD and Relaxed SIMD Design

M5 integrates Core 3.0 `v128`, SIMD, and Relaxed SIMD across Wasmd types, binary decoding, validation, instantiation, and execution. The implementation is a portable scalar reference backend in safe Rust, with no dependency on host SIMD instruction sets and no `unsafe`.

## Instructions and immediates

- `Instruction::Vector` stores the unsigned opcode following `0xfd` and a strongly typed `VectorImmediate`.
- Immediates have six categories: none, 16-byte constants, 16-lane shuffle, lane, memory argument, and memory+lane.
- The decoder accepts the valid baseline opcode set within `0x00..0x113` and rejects all reserved holes; memory indices at this stage remain the Core single-memory index zero.
- The validator checks operand/result stacks, lane bounds, shuffle lanes `< 32`, natural alignment, memory presence, and 32-bit memory offsets.
- `v128.const` is supported in globals and other type-compatible constant-expression positions, excluding element/data offsets, and preserves the exact 128-bit pattern.

## Scalar reference backend

- `Value::V128([u8; 16])` stores exact bits in specification memory order. All 16/32/64-bit lanes are explicitly assembled and disassembled as little-endian, so host endianness does not affect semantics.
- Coverage includes vector load/store, extending/splat/zero loads, lane load/store, shuffle/swizzle, splat, extract/replace, comparisons, bitselect, saturating and widening integer operations, floating-point operations, and conversions.
- Floating-point `abs`/`neg` directly modify the sign bit; min/max preserve WebAssembly NaN and signed-zero rules. Other floating-point results are checked against the specification's allowed NaN sets.
- Relaxed SIMD currently selects deterministic, specification-permitted results: ordinary swizzle, unfused madd/nmadd, bitwise lane select, WebAssembly min/max for relaxed min/max, and saturating results for relaxed truncation.
- Profiling in M11 led to the decision to omit architecture-specific backends from 1.0. The scalar backend remains permanently available as a cross-platform reference implementation and differential-test baseline for future optimized backends.

## Test boundaries

M5 tests decode and execute every valid opcode, reject every reserved encoding, and cover invalid immediates, lanes, alignment, `v128.const`, memory, shuffle, integer, floating-point, and representative Relaxed SIMD results. Running the full official `.wast` suite depends on the M8 text frontend and WAST harness, which will run the locked Core 3.0 baseline with no skipped tests.
