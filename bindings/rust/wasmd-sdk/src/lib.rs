//! Wasmd guest APIs. Enable `http` for handlers, `net` for outbound sockets
//! or `mongodb` for the Wasmd port of MongoDB Rust Driver 2.8.2.
//!
//! HTTP handlers can also be tested natively. The network bindings and
//! MongoDB driver are specific to the `wasm32-wasip2` target.
#![forbid(unsafe_code)]

#[cfg(feature = "http")]
pub use wasmd_http as http;

#[cfg(all(
    feature = "net",
    target_arch = "wasm32",
    target_os = "wasi",
    target_env = "p2"
))]
pub use wasmd_net as net;

#[cfg(all(
    feature = "mongodb",
    target_arch = "wasm32",
    target_os = "wasi",
    target_env = "p2"
))]
pub mod mongodb;
