# M25.3: Header Generation, ABI Guards, and Native Library Distribution Foundations

> ABI remains 1.1 with 18 entry points; M25.2 execution, default permissions, and ownership are unchanged.
> Implementation/local acceptance and three-platform acceptance are separate; CI configuration is not execution evidence.

## Generation and compatibility baseline

New independent `wasmd-c-api-tools` reads Rust ASTs using pinned `syn 2.0.119`. `syn` and `sha2` are developer-tool dependencies only, outside the C runtime library graph. Sources are Status/CValue in `src/api.rs`, 18 exports, HostCallback, and version returns in `src/ffi.rs`; public buffer contracts, aliases, and fixed tags come from `abi/contract.h.in`.

```powershell
cargo run -p wasmd-c-api-tools --locked -j 1 -- check
cargo run -p wasmd-c-api-tools --locked -j 1 -- generate
cargo run -p wasmd-c-api-tools --locked -j 1 -- inventory
cargo test -p wasmd-c-api-tools --locked -j 1
```

`check` compares Rust-derived normalized types, status values, callbacks, and ABI versions with independently committed `abi/v1.1.txt`, then compares generated headers exactly, normalizing only CRLF. `generate` checks the baseline first and writes only `include/wasmd.h`, never resetting the baseline automatically. The baseline includes public contract templates and layout assertions; changes require explicit review and cannot bypass compatibility by updating generated files. `inventory` prints current inferred results only; intentional extensions require version/baseline diff review.

Unsupported export types, references, unknown generics, non-C calling conventions, variadics, and conditional export attributes fail explicitly rather than guessing mappings. Parameters use equivalent fixed-width C integers, not types inferred from Rust parameter names. This is not a general Rust-to-C tool or formal proof of behavior, callback lifetimes, or arbitrary macro expansion. Static and dynamic tests must both remain maintained.

Rust integration tests and generated C11/C++17 static assertions verify 64-bit hosts, CValue size=16/align=8, and tag/reserved/bits offsets=0/4/8. Rust also checks 4-byte Status and 8-byte nullable callbacks. 32-bit support is outside this phase; the header rejects it rather than silently adapting.

## Native dynamic/static linking

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-linkage.ps1
```

```sh
cargo build -p wasmd-c-api --locked -j 1
bash scripts/check-c-api-linkage.sh target/debug target/c-api-linkage
```

Build interpreter and `--features cranelift` libraries separately. Each runs 2 examples × C11/C++17 × dynamic/static linking, totaling 8 process checks. Native examples select interpreter; Rust C API all-features tests cover both backends. dumpbin/readelf/otool inspect actual consumer dependencies as well as return values, confirming static consumers do not depend on Wasmd DLL/SO/dylib files. Static embedding does not imply static OS/CRT linking. Shared-library `wasmd_*` exports must match the independent 18-symbol baseline.

Windows uses MSVC x64, `/MD`, and Rust-reported system libraries. Pinned `windows_x86_64_msvc 0.52.6` import libraries are found through platform-filtered Cargo metadata and copied to build output for SDK candidates without modifying Cargo registry or hardcoding machine-specific cache paths. Linux GNU ld consumers omit debug sections to reduce large debug-link costs on mounts; tested shared-library exports are not stripped. macOS gates explicitly set test-process dylib search paths; configuration alone does not establish execution.

## SDK candidates

Complete ABI/native gates for the same build configuration before packaging, using a new output directory:

```powershell
cargo run -p wasmd-c-api-tools --locked -j 1 -- bundle target/debug target/c-api-sdk cranelift
cargo run -p wasmd-c-api-tools --locked -j 1 -- verify-bundle target/c-api-sdk
```

`interpreter|cranelift` is caller-declared and must match the preceding build. Packages include generated headers, ABI baselines, two C examples, root LICENSE, usage instructions, and dynamic/static libraries; Windows also includes DLL and windows-targets import libraries. BUILD.txt records packaging host/toolchain and declared features, not proof of binary provenance/build configuration. Streaming SHA-256 creates per-file inventories; verification rejects corruption, missing/duplicate entries, unsafe relative names, and nonregular files. Existing directories are never overwritten; partial failures remain for diagnostics. Only native outputs are supported, without inferred cross-targets.

These are **unsigned development SDK candidates**, without automatic uploads/publication. Checksums cannot prevent simultaneous manifest replacement. Formal distribution still needs exact-build third-party licenses/NOTICE, SBOM, signatures, and provenance review; root LICENSE cannot replace dependency licenses. Candidate directories are not release packages with completed distribution compliance.

## CI and exit status

`.github/workflows/c-api.yml` configures six Windows/Ubuntu/macOS × interpreter/Cranelift jobs: generated-file checks, negatives, C ABI tests, both native linking modes, candidate packaging/verification, and log/artifact uploads. No commits, pushes, or manual workflow runs occurred. Three-platform exit criteria require actual runner results.

Windows full-workspace/dual-backend gates use `scripts/check-m25-3.ps1`; Linux containers separately verify C API/tools/native consumers, not full Linux workspace or minimum Rust compatibility. See [M25.3 acceptance](M25_3_ACCEPTANCE.md) for final results and pending platforms.
