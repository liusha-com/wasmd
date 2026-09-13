#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let config = wasmd_binary::DecoderConfig {
        max_vector_length: 4096,
        max_function_body_size: 65_536,
        max_nesting_depth: 64,
        ..wasmd_binary::DecoderConfig::default()
    };
    let plain = wasmd_binary::decode_module_with_config(data, config);
    let mapped = wasmd_binary::decode_module_with_locations(
        data,
        config,
        wasmd_binary::ExecutionLocationConfig {
            max_functions: 64,
            max_instructions: 256,
            max_bytes: 8192,
        },
    );
    assert_eq!(plain, mapped.map(|(module, _)| module));
});
