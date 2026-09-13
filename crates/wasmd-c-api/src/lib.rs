//! Versioned Core C embedding (ABI 1.1). See include/wasmd.h for the C contract.
//! Handles are non-reused numeric IDs, owned by their creating OS thread. No Rust
//! object address is exposed. Invalid/stale/foreign-thread IDs return errors.
//! Buffers remain an unsafe C caller contract: non-null does not imply valid memory.
#![deny(unsafe_op_in_unsafe_fn)]
mod api;
mod ffi;
#[cfg(test)]
mod tests;
pub use api::{CValue, Status};
pub use ffi::*;
