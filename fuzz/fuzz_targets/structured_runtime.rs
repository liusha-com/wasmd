#![no_main]
#[path = "../../crates/wasmd/tests/support/hardening.rs"]
mod properties;
libfuzzer_sys::fuzz_target!(|data: &[u8]| properties::exercise(data));
