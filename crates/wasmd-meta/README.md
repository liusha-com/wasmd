# Wasmd component interfaces

[guest.wit](guest.wit) declares the Wasmd extensions used by the Rust
HTTP and network crates for `wasm32-wasip2` and `wasm32-wasip3`. Rust's
component linker reads a `component-type` custom section for each interface
used by a guest. Either HTTP export macro contributes just the section for
its own entry point.
Command guests can use the network crate independently.

The HTTP and network crates ship the four small encoded type sections as
`src/*.wit.bin`. Building an application requires only Cargo and the selected
Rust WASI target. The generator in this directory is for maintainers
changing the WIT. To regenerate and check the files, run from the workspace root

```sh
cargo run -p wasmd-meta --locked
cargo run -p wasmd-meta --locked -- --check
```

Keep the WIT and the corresponding host implementation in sync. The Wasmd
interfaces use 32-bit offsets and lengths in the calling guest's memory.
Network handles are maintained by the Wasmd host. The `wasi` dependency in
`wasmd-net` provides the in-memory layouts for events, subscriptions, vectors
and error numbers. Reads, writes, closes and polling on network handles
all use `wasmd:guest/net-v1@1.0.0`. Rust's standard library uses the WASI
interfaces supplied by its own toolchain.
