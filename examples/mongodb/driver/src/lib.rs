//! Single-server, single-flight MongoDB client for Wasmd on wasm32-wasip2.
//! The wire protocol, BSON codec and SCRAM conversation run in the guest.

pub use bson;

#[cfg(all(target_os = "wasi", target_env = "p2"))]
mod client;
#[cfg(any(test, all(target_os = "wasi", target_env = "p2")))]
mod scram;
#[cfg(all(target_os = "wasi", target_env = "p2"))]
mod transport;
#[cfg(any(test, all(target_os = "wasi", target_env = "p2")))]
mod wire;

#[cfg(all(target_os = "wasi", target_env = "p2"))]
pub use client::Client;
#[cfg(all(target_os = "wasi", target_env = "p2"))]
pub use transport::Network;
