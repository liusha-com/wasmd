//! MongoDB Rust driver for Wasmd components targeting wasm32-wasip2 or wasm32-wasip3.

#[cfg(all(target_arch = "wasm32", target_os = "wasi", not(target_env = "p1")))]
mod guest;
#[cfg(all(target_arch = "wasm32", target_os = "wasi", not(target_env = "p1")))]
pub use guest::*;

// Test the same timer adapter as the generated driver on the host and in WASI.
#[cfg(test)]
#[path = "../adapter/timing.rs"]
mod timing;
