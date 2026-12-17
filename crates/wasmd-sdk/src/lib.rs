//! Wasmd guest APIs. Enable `http` for handlers, `net` for outbound sockets
//! or `mongodb` for the Wasmd port of MongoDB Rust Driver 2.8.2.
//!
//! The stateful HTTP handlers, network bindings and MongoDB driver support
//! `wasm32-wasip3` and `wasm32-wasip2`. For stateless Preview 3 services,
//! the standard `wasip3` HTTP bindings can also be used independently.
#![forbid(unsafe_code)]

#[cfg(feature = "http")]
pub use wasmd_http as http;

#[cfg(all(
    feature = "net",
    target_arch = "wasm32",
    target_os = "wasi",
    not(target_env = "p1")
))]
pub use wasmd_net as net;

#[cfg(all(
    feature = "mongodb",
    target_arch = "wasm32",
    target_os = "wasi",
    not(target_env = "p1")
))]
pub mod mongodb;
