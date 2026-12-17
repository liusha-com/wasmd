# Rust HTTP service with WASI Preview 3

This [echo service](src/lib.rs) uses the [`wasip3` crate](https://docs.rs/wasip3/latest/wasip3/)
directly. [Cargo.toml](Cargo.toml) enables `async-spawn` and the lockfile
pins `0.12.0+wasi-0.3.2`. Wasmd detects the exported `wasi:http/handler@0.3.2` interface
automatically. The guest needs no `wasmd-sdk` dependency.

## Build and run

Use Rust 1.100 or newer for the native [`wasm32-wasip3` target](https://doc.rust-lang.org/rustc/platform-support/wasm32-wasip3.html).
This directory selects the stable toolchain. With Wasmd on your PATH,
run these commands from the repository root.

```sh
cd examples/wasip3-http
rustup target add wasm32-wasip3 --toolchain stable
wasmd compose up -d --build
wasmd compose ps
```

To build separately, run `wasmd build` in this directory. The
[manifest](wasmd.yaml) selects the library, uses the default `wasm32-wasip3`
target and writes the component
to `dist/wasip3_http.wasm`. Use `wasmd compose up -d` to serve that file.

## Check the responses

The server listens on loopback. Set `HTTP_PORT` before launch to change
the default port. GET returns the path and query, POST forwards the body
unchanged, and PUT converts ASCII letters to uppercase.

```sh
base="http://127.0.0.1:${HTTP_PORT:-8080}"
curl -fsS "$base/search?q=rust"                 # /search?q=rust
curl -fsS --data-binary 'Rust' "$base/echo"     # Rust
curl -fsS -X PUT --data-binary 'Rust' "$base/upper"  # RUST
curl -si -X DELETE "$base/echo"                # 405 Method Not Allowed
```

Stop the service and remove its instance record with `wasmd compose down`.
