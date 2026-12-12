# WASI 0.3.3 world fixtures

These components exercise complete import linkage for the command, service and
experimental filter worlds. Their dummy guest functions trap if called.

To reproduce a fixture with wasm-tools 1.259.0, copy its root package from
[`wit/0.3.3`](../../../crates/wasmd-wasi-02/wit/0.3.3) into an empty WIT
directory and the five other packages into its `deps/` subdirectory. Use
`cli.wit` as the root for command and `http.wit` for service and filter.

```sh
wasm-tools component embed WIT_DIR --world wasi:cli/command@0.3.3 --dummy -o core.wasm
wasm-tools component new core.wasm -o command.wasm

wasm-tools component embed WIT_DIR --world wasi:http/service@0.3.3 --dummy -o core.wasm
wasm-tools component new core.wasm -o service.wasm

wasm-tools component embed WIT_DIR --world wasi:http/filter@0.3.3 --features http-filter --dummy -o core.wasm
wasm-tools component new core.wasm -o filter.wasm
```

## Runtime verification

Run the cooperative-thread command and the Component Model async suite from the
wasmd workspace. `CM` below is a checkout of
[WebAssembly/component-model at the release date](https://github.com/WebAssembly/component-model/tree/79e3205ce5226dbe7dcd0ab9e6279624b9785c8c).

```sh
cargo run --locked -p wasmd-cli -- run examples/component/wasi033-threads.wat --json
cargo run --locked -p wasmd-spec-test --bin wasmd-component-spec-test -- CM/test target/wasi033-async.md interpreter async
```

The suite reads upstream's `test/nyi.txt`. Two assertions in
`cross-abi-calls.wast` expect a successful return with a different canonical memory
option. Wasmd follows the [memory identity requirement](https://github.com/WebAssembly/component-model/blob/79e3205ce5226dbe7dcd0ab9e6279624b9785c8c/design/mvp/CanonicalABI.md#L3961-L3992)
and reports those assertions as disputed.

The earlier M28 async fixtures expect different scheduling in `sync-streams.wast`
and accept out-of-bounds addresses for typed empty buffers in `zero-length.wast`.
Use the revision above to reproduce the 0.3.3 behavior.

The broader Component Model sync suite at this revision also tests changes
outside these WASI worlds. The pinned text parser cannot read its
`version-suffix.wast` syntax. Eight binary validation assertions reject the
legacy `cancellable` immediate and eight map validation assertions forbid handles
in map values. Wasmd's existing validation profile accepts both.
