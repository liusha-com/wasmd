# M8: Text Format and Official WAST Harness

M8 completes the WebAssembly Core 3.0 text entry point and official specification test executor. `wasmd-text` uses a pinned Rust `wast` frontend for WAT lexing, parsing, abbreviation expansion, name resolution, and exact numeric encoding. The generated Wasm binaries are still handled by Wasmd's own decoder, validator, linker, and interpreter.

## Scope

- `wasmd-text` provides `encode` and `parse_module`, supporting comments, identifiers, folded instructions, inline imports/exports, type uses, text abbreviations, UTF-8 names, and integer/floating-point/SIMD literals.
- `wasmd-spec-test` recursively discovers `.wast` files and supports module definitions/instances, register, invoke, get, and malformed, invalid, unlinkable, trap, exhaustion, exception, and return assertions.
- The harness has no skip state: every directive must pass or fail. Reports summarize by file, feature directory, and directive type, with source line numbers and failure stages.
- Specification-suite work completed recursive-group canonical type identity, cross-module function/global/tag type matching, observable side effects of failed instantiation, legacy element encodings, table64/memory64 imports, and reference/GC validation boundaries.

## Locked baseline results

- Specification root: `D:\code\spec\test\core`
- Baseline commit: `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`
- Files: 258
- Passed directives: 65,294
- Failed directives: 0
- Skipped directives: 0

Reproduction command:

```powershell
cargo run --locked -p wasmd-spec-test --bin wasmd-spec-test -- `
  D:\code\spec\test\core target\m8-core-conformance.md
```

The command returns a nonzero exit code on failure and writes the complete Markdown report to the specified path.

## Quality gates

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

M8 exit criteria have been met. M9 can add a stable `test-spec` CLI and machine-readable errors on top of this harness without changing specification execution semantics.
