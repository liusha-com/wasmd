#![no_main]

use libfuzzer_sys::fuzz_target;
use wasmd_validation::ValidatedModule;

fuzz_target!(|data: &[u8]| {
    if let Ok(module) = wasmd_binary::decode_module(data) {
        let _ = ValidatedModule::new(module);
    }
});
