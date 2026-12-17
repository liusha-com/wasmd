#![no_main]
#[path = "../../crates/wasmd/tests/support/component_hardening.rs"]
#[allow(dead_code)]
mod properties;
libfuzzer_sys::fuzz_target!(|data: &[u8]| properties::annotations(
    data,
    wasmd::ExecutionBackend::Interpreter
));
