use super::*;
use crate::{DecoderConfig, decode_module_with_config, decode_module_with_locations};

fn binary() -> (Vec<u8>, usize) {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    for (id, payload) in [
        (0, &[1, b'x', 0xff, 0x0b][..]),
        (1, &[1, 0x60, 0, 0]),
        // One function and one immutable global import; only the former shifts indices.
        (
            2,
            &[2, 1, b'h', 1, b'f', 0, 0, 1, b'h', 1, b'g', 3, 0x7f, 0],
        ),
        (3, &[2, 0, 0]),
        // Constant expression must not be counted as a defined-function instruction.
        (6, &[1, 0x7f, 0, 0x41, 0, 0x0b]),
    ] {
        bytes.extend([id, u8::try_from(payload.len()).unwrap()]);
        bytes.extend(payload);
    }
    let body = [
        0, 0x02, 0x40, 0x03, 0x40, 0x41, 0, 0x04, 0x40, 0x01, 0x05, 0x01, 0x0b, 0x0b, 0x0b, 0x0b,
    ];
    bytes.extend([10, 21, 2, 16]);
    let start = bytes.len();
    bytes.extend(body);
    bytes.extend([2, 0, 0x0b]);
    (bytes, start)
}

#[test]
fn original_offsets_exclude_delimiters_and_non_code_expressions() {
    let (bytes, start) = binary();
    let (module, map) = decode_module_with_locations(
        &bytes,
        DecoderConfig::default(),
        ExecutionLocationConfig::default(),
    )
    .unwrap();
    assert_eq!(
        module,
        decode_module_with_config(&bytes, DecoderConfig::default()).unwrap()
    );
    let map = map.unwrap();
    assert_eq!(map.imported_functions, 1);
    assert!(map.function(0).is_none());
    assert!(map.function(3).is_none());
    assert!(map.instruction_offset(1, 6).is_none());
    assert_eq!(map.functions[0].body_offset, start);
    assert_eq!(map.functions[0].end_offset, start + 16);
    assert_eq!(
        map.functions[0].instruction_offsets,
        [1, 3, 5, 7, 9, 11].map(|offset| start + offset)
    );
    assert_eq!(map.functions[1].body_offset, start + 17);
    assert_eq!(map.functions[1].end_offset, bytes.len());
    assert!(map.functions[1].instruction_offsets.is_empty());
}

#[test]
fn exact_and_exceeded_budgets_are_transactional_and_nonfatal() {
    let (bytes, start) = binary();
    let exact = ExecutionLocationConfig {
        max_functions: 2,
        max_instructions: 6,
        max_bytes: 2 * core::mem::size_of::<FunctionLocations>()
            + 6 * core::mem::size_of::<usize>(),
    };
    assert!(
        decode_module_with_locations(&bytes, DecoderConfig::default(), exact)
            .unwrap()
            .1
            .is_ok()
    );
    for (config, code, offset) in [
        (
            ExecutionLocationConfig {
                max_functions: 1,
                ..exact
            },
            "function_limit",
            start + 17,
        ),
        (
            ExecutionLocationConfig {
                max_instructions: 5,
                ..exact
            },
            "instruction_limit",
            start + 11,
        ),
        (
            ExecutionLocationConfig {
                max_bytes: exact.max_bytes - 1,
                ..exact
            },
            "byte_limit",
            start + 17,
        ),
        (
            ExecutionLocationConfig {
                max_bytes: 0,
                ..exact
            },
            "byte_limit",
            start,
        ),
    ] {
        let (module, error) =
            decode_module_with_locations(&bytes, DecoderConfig::default(), config).unwrap();
        assert_eq!(module.functions.len(), 2);
        assert_eq!(error, Err(ExecutionLocationError { code, offset }));
    }
    let zero = ExecutionLocationConfig {
        max_functions: 0,
        max_instructions: 0,
        max_bytes: 0,
    };
    assert!(
        decode_module_with_locations(b"\0asm\x01\0\0\0", DecoderConfig::default(), zero)
            .unwrap()
            .1
            .is_ok()
    );
}

#[test]
fn malformed_binary_error_and_absolute_offset_do_not_depend_on_recording() {
    let (bytes, _) = binary();
    for length in 0..=bytes.len() {
        for budget in [0, 64] {
            let plain = decode_module_with_config(&bytes[..length], DecoderConfig::default());
            let mapped = decode_module_with_locations(
                &bytes[..length],
                DecoderConfig::default(),
                ExecutionLocationConfig {
                    max_instructions: budget,
                    ..ExecutionLocationConfig::default()
                },
            );
            assert_eq!(
                plain,
                mapped.map(|(module, _)| module),
                "length {length}, budget {budget}"
            );
        }
    }
}

#[test]
fn seeded_mutations_preserve_decode_outcomes_with_small_location_budgets() {
    let (bytes, _) = binary();
    let config = DecoderConfig {
        max_vector_length: 128,
        max_nesting_depth: 16,
        ..DecoderConfig::default()
    };
    let mut seed = 0x0023_2026_u64;
    for case in 0..512 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let mut mutated = bytes.clone();
        let index = usize::try_from(seed % u64::try_from(bytes.len()).unwrap()).unwrap();
        mutated[index] = seed.to_le_bytes()[1];
        let plain = decode_module_with_config(&mutated, config);
        let mapped = decode_module_with_locations(
            &mutated,
            config,
            ExecutionLocationConfig {
                max_functions: case % 3,
                max_instructions: case % 8,
                max_bytes: 256,
            },
        );
        assert_eq!(plain, mapped.map(|(module, _)| module), "mutation {case}");
    }
}
