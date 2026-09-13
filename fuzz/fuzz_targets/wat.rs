#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(source) = std::str::from_utf8(data) {
        if let Ok(bytes) = wasmd_text::encode(source) {
            if let Ok(module) = wasmd::Engine::default().compile(&bytes) {
                let _ = module.debug_metadata(wasmd::DebugMetadataConfig {
                    max_records: 256,
                    max_total_string_bytes: 4096,
                    ..wasmd::DebugMetadataConfig::default()
                });
            }
        }
    }
});
