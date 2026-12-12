//! Single-server, single-flight MongoDB client for Wasmd on wasm32-wasip1.
//! The wire protocol, BSON codec and SCRAM conversation run in the guest.

pub use bson;

#[cfg(target_os = "wasi")]
mod client;
#[cfg(any(test, target_os = "wasi"))]
mod scram;
#[cfg(target_os = "wasi")]
mod transport;
#[cfg(any(test, target_os = "wasi"))]
mod wire;

#[cfg(target_os = "wasi")]
pub use client::Client;
#[cfg(target_os = "wasi")]
pub use transport::Network;
