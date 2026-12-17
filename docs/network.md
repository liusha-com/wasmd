# Guest networking

Wasmd starts with no outbound TCP, TLS or DNS authority. Grants belong to
one WASI context. They apply to command guests and HTTP handlers and remain
independent of `--allow-http`. For deployment, set
[`allow_tcp`, `allow_tls`, `allow_dns` and `tls_ca` on each Compose service](compose.md#outbound-network-permissions).
Use the [Rust bindings](../crates/wasmd-net/) with `wasm32-wasip2`
or `wasm32-wasip3`. A [standard Preview 3 HTTP service](../examples/wasip3-http/)
can use `wasip3::http::client::send` with `--allow-http` alone. Enable the SDK's
`net` feature for Wasmd DNS, TCP and TLS imports. The
[MongoDB driver example](../examples/mongodb-official/) supports both targets.

The [MongoDB HTTP example](../examples/mongodb-http/) keeps its driver
client and network descriptors across calls by opting into
[persistent HTTP workers](compose.md#persistent-http-workers). Each worker
has an independent WASI context and connection pool. Size pool limits and
monitoring connections for the total number of workers and database hosts.

## CLI grants

| Option | Capability |
| --- | --- |
| `--allow-tcp HOST:PORT` | Resolve this host and establish a raw TCP connection to the given port |
| `--allow-tls HOST:PORT` | Resolve this host and establish a verified TLS connection to the given port |
| `--allow-dns NAME` | Query this exact name for addresses and TXT records, and `_mongodb._tcp.NAME` for SRV records |
| `--tls-ca PATH` | Use the supplied PEM CA certificates in place of system trust roots |
| `--async` | Schedule command execution on Wasmd's async executor and allow asynchronous imports on HTTP workers |
| `--timeout-ms N` | Bound initialization and execution, including pending Core network imports |

Repeat endpoint grants for multiple destinations. Supply exact ASCII names
or IP addresses and a port from 1 to 65535. Use `[::1]:27017` for IPv6 on
the command line and `::1` in the Core guest. There are no wildcard grants.
A hostname grant trusts the addresses supplied by the host's resolver. Choose
names you control, or use literal IPs when the destination must be fixed.
A raw TCP grant permits any bytes, including a guest-controlled TLS handshake.
Grant only `--allow-tls` when the host must enforce certificate verification.

SDK and Core TLS use rustls with TLS 1.2 and 1.3. The host checks certificate trust
and DNS name or IP identity. A missing trust store, invalid certificate or
incorrect identity fails the connection. An explicit bundle stays on the
host. This API provides client TLS with server authentication. It does not
expose client certificates, TLS listeners or STARTTLS.

## Rust SDK components

The Rust SDK targets WASI Preview 2. Standard environment, CLI, clocks and
filesystem imports come from WASI 0.2. Wasmd's versioned
[net-v1 interface](../crates/wasmd-meta/guest.wit) provides
TCP, verified TLS, DNS queries and MongoDB SRV discovery. The runtime
enables asynchronous execution for commands importing this interface.

A network handle belongs to the SDK socket table of one instance. Use
`wasmd_sdk::net::Stream` for reads, writes, readiness and close. Passing
a socket number to the standard library's file APIs would address the
component adapter's separate file table.

## Core modules

A guest importing `wasmd_net_v1` automatically receives async execution.
The CLI waits for the result and propagates traps, exit status, stdout and
stderr. Use `-d` separately for background HTTP services. Each executing
command or HTTP request occupies a worker while suspended. Socket readiness,
connection establishment and TLS are driven by a shared Tokio reactor.
Cancellation or the execution deadline wakes a suspended host call.

An embedder can configure a context and register imports directly.

```rust
let context = std::sync::Arc::new(
    wasmd::WasiCtx::builder()
        .allow_dns("cluster.example.org")
        .allow_tls("node1.example.org:27017")
        .tls_ca_file("ca.pem")
        .build()?,
);
let mut linker = wasmd::Linker::new();
wasmd::add_wasi_to_linker_async(&mut linker, &context);
let mut store = engine.new_store();
let instance = store.with_async_support(|s| engine.instantiate(&module, &linker, s))?;
let executor = wasmd::AsyncExecutor::default();
let (store, result) = executor.invoke(store, instance, "_start", vec![]).await.into_parts();
```

Keep the executor alive across calls. An embedder with its own worker pool
can drive asynchronous imports using `Store::with_async_support` on a borrowed
store. The synchronous `add_wasi_to_linker` registration also supports the
extension. Preopen existing streams or listeners with `preopened_tcp_stream`
or `preopened_tcp_listener` to grant individual descriptors, including accept
rights. The guest cannot bind arbitrary host ports.

### wasmd_net_v1 ABI

This is a Wasmd extension to WASI Preview 1. All parameters and the return
value are i32. Pointers refer to guest memory, lengths count bytes, and
the return value is a WASI errno. Use UTF-8 host bytes without a port or NUL.

| Import | Arguments |
| --- | --- |
| `tcp_connect`, `tls_connect` | host pointer, length, port, timeout in milliseconds, fd output pointer |
| `dns_resolve` | host pointer, length, port, output pointer, capacity, size output pointer |
| `mongodb_srv`, `dns_txt` | host pointer, length, output pointer, capacity, size output pointer |

A zero connect timeout selects 30 seconds. The descriptor is a little-endian
u32 and starts nonblocking. Use WASI `fd_read`, `fd_write`, `poll_oneoff`,
`sock_recv`, `sock_send`, `sock_shutdown` and `fd_close`. On `AGAIN` (6),
wait for readiness before retrying. Default context limits include 128
open files, 16 MiB per I/O operation and a 60-second maximum poll duration.

DNS writes a little-endian u32 byte count. `NOBUFS` (42) reports the required
size. `NOTCAPABLE` (76) indicates a missing grant. Address answers are unique
IP literals separated by LF. SRV and TXT responses are bounded to 64 KiB and
contain consecutive records. Each SRV record contains a u32 TTL, u16 priority,
u16 weight, u16 port, u16 byte length and the target bytes. A TXT record
contains a u16 length and the concatenated bytes of its strings. Integers
are little-endian. Discovery grants do not authorize connections to answers.

## WASI 0.2 and 0.3 components

Use `--allow-tcp HOST:PORT` or `Wasi02CtxBuilder::allow_tcp_to`.
The context resolves and pins the permitted addresses at construction.
Components can use address lookup, outbound TCP and stream I/O. The host
allows up to 64 simultaneous TCP connections per context. Connect and blocking
I/O use 30-second deadlines. WASI 0.3 receive streams participate in waitable
sets. Connect and writes under backpressure may wait inside a host call.

Components using only standard WASI sockets supply their own TLS over TCP.
SDK components can also use the host TLS, TXT and MongoDB SRV imports
through `wasmd:guest/net-v1@1.0.0`. Component bind, listen,
UDP and advanced socket options are outside this profile.
