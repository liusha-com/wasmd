# wasmd-c-api-tools

Development-only Rust AST header generator and unsigned SDK candidate assembler.
It is a separate workspace package, not a dependency of the C runtime library.

From the repository root:

```text
cargo run -p wasmd-c-api-tools --locked -j 1 -- check
cargo run -p wasmd-c-api-tools --locked -j 1 -- generate
cargo run -p wasmd-c-api-tools --locked -j 1 -- inventory
cargo run -p wasmd-c-api-tools --locked -j 1 -- symbols
cargo test -p wasmd-c-api-tools --locked -j 1
```

The first four modes optionally take the directory containing the workspace crates.
`check` and `generate` both reject changes against the reviewed ABI baseline.
Unsupported syntax fails instead of guessing C types. This is a restricted schema
reader, not a general Rust macro expander or a proof of runtime behavior.

After checking/building/testing the native C API libraries:

```text
cargo run -p wasmd-c-api-tools --locked -j 1 -- bundle target/debug target/new-sdk interpreter
cargo run -p wasmd-c-api-tools --locked -j 1 -- verify-bundle target/new-sdk
```

The output must not exist. `cranelift` is the alternate caller-declared build mode.
Windows linkage preparation also copies the locked windows-targets import library
into the build output. Bundles are for native-host builds, not automatic cross-target
packaging. Checksums provide corruption detection, not authenticity. Third-party
notices, exact-build provenance and release compliance remain a publishing step.
