# A Rust MongoDB client in a Wasm guest

This demo compiles [a small independent Rust driver](driver/src/client.rs)
and MongoDB's [BSON crate](https://crates.io/crates/bson) into the same
`.wasm` file. It speaks [OP_MSG](https://www.mongodb.com/docs/manual/reference/mongodb-wire-protocol/)
directly to MongoDB 5.0 or newer. The guest handles the handshake, SCRAM-SHA-256,
commands and replies. Wasmd supplies DNS, TCP, certificate-verified TLS and
asynchronous socket readiness through [wasmd-net](../../crates/wasmd-net).

For the official Rust driver's API, see the [WASI port](../mongodb-official/).
This example uses the local `wasmd-mongodb` crate. This driver targets a
single endpoint, with one command in flight per connection, a 16 MiB BSON
limit and a single reply document. It omits SRV discovery, replica set
selection, pooling, sessions, compression and automatic retries.

## Build and run

With Wasmd installed, run `wasmd build` in this directory to produce
`dist/wasmd-mongodb-example.wasm` for WASI Preview 3. Use Rust 1.100 or later.

To build both Wasmd and the Preview 3 component from the repository root, run

```sh
cargo build --locked --release -p wasmd-cli
rustup target add --toolchain stable wasm32-wasip3
cargo +stable build --locked --release --target wasm32-wasip3 --manifest-path examples/mongodb/Cargo.toml
guest=examples/mongodb/target/wasm32-wasip3/release/wasmd-mongodb-example.wasm
```

For WASI Preview 2, build the guest with the repository's pinned toolchain.

```sh
rustup target add wasm32-wasip2
cargo build --locked --release --target wasm32-wasip2 --manifest-path examples/mongodb/Cargo.toml
guest=examples/mongodb/target/wasm32-wasip2/release/wasmd-mongodb-example.wasm
```

To test either component without a database, run the loopback test server.
It checks the handshake, ping, insert and find using a temporary TCP port.

```sh
python3 examples/mongodb/test-guest.py target/release/wasmd "$guest"
```

For a TLS server at `db.example.org:27017`, set `MONGO_USERNAME` and
`MONGO_PASSWORD` in the host environment. Use a host name covered by the
server certificate. Add `--tls-ca /path/to/ca.pem` for a private CA.

```sh
target/release/wasmd run --async --allow-tls db.example.org:27017 \
  -e MONGO_HOST=db.example.org --inherit-env MONGO_USERNAME \
  --inherit-env MONGO_PASSWORD "$guest"
```

By default the guest runs a read-only `ping`. Successful execution prints
`MongoDB ping succeeded`. For an isolated local development server with
authentication and TLS disabled, run the following command to **insert one
document** and read it back by its random ID. The document remains in
`wasmd_demo.wasmd_probe` and the guest prints its `_id`.

```sh
target/release/wasmd run --async --allow-tcp 127.0.0.1:27017 \
  -e MONGO_HOST=127.0.0.1 -e MONGO_TLS=false -e MONGO_INSERT=1 "$guest"
```

| Guest setting | Default | Purpose |
| --- | --- | --- |
| `MONGO_HOST` | `localhost` | Host name or IP address, matching the grant |
| `MONGO_PORT` | `27017` | Port, matching the grant |
| `MONGO_TLS` | `true` | Select `--allow-tls` or, for `false`, `--allow-tcp` |
| `MONGO_USERNAME`, `MONGO_PASSWORD` | unset | Provide both for SCRAM-SHA-256 |
| `MONGO_AUTH_DB` | `admin` | Database where the user was created |
| `MONGO_DATABASE` | `wasmd_demo` | Database for commands |
| `MONGO_INSERT` | `0` | Use `1` for the insert and find check |

To run another command, follow the example in [src/main.rs](src/main.rs)
and call `client.command(&database, doc! { "ping": 1 }).await?` inside
`Network::run`. The driver adds `$db`. The executor polls one top-level
future, waiting through `wasmd_net::wait` on pending socket I/O. It expects
all pending work to register socket interests with this network instance.

Run the native wire protocol and SCRAM test vectors without a server.

```sh
cargo test --locked --manifest-path examples/mongodb/Cargo.toml --workspace
```
