//! Single-server, single-flight MongoDB client for Wasmd on WASI Preview 2 and 3.
//! The wire protocol, BSON codec and SCRAM conversation run in the guest.

pub use bson;

#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
mod client;
#[cfg(any(test, all(target_os = "wasi", not(target_env = "p1"))))]
mod scram;
#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
mod transport;
#[cfg(any(test, all(target_os = "wasi", not(target_env = "p1"))))]
mod wire;

#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
pub use client::Client;
#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
pub use transport::Network;
