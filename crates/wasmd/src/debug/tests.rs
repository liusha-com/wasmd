use super::*;
use wasmd_types::CustomSection;

fn section(name: &str, data: &[u8]) -> CustomSection {
    CustomSection {
        name: name.to_owned(),
        data: data.to_vec(),
    }
}

fn read(data: &[u8]) -> Result<DebugMetadata, DebugMetadataError> {
    parse(&[section("name", data)], DebugMetadataConfig::default())
}

#[test]
fn decodes_direct_and_indirect_core_name_maps() {
    let data = [
        0, 2, 1, b'M', 1, 4, 1, 0, 1, b'f', 2, 6, 1, 0, 1, 0, 1, b'x', 4, 4, 1, 0, 1, b't', 10, 6,
        1, 0, 1, 0, 1, b'a', 11, 4, 1, 0, 1, b'e',
    ];
    let result = read(&data).unwrap();
    assert_eq!(result.module_name.as_deref(), Some("M"));
    for (id, name, parent) in [
        (1, "f", None),
        (2, "x", Some(0)),
        (4, "t", None),
        (10, "a", Some(0)),
        (11, "e", None),
    ] {
        assert_eq!(
            result.names[&id],
            vec![DebugName {
                parent,
                index: 0,
                name: name.into()
            }]
        );
    }
}

#[test]
fn rejects_malformed_trailing_duplicate_and_unsorted_annotations() {
    for (bytes, code) in [
        (vec![0, 1, 0xff], "invalid_encoding"),
        (vec![0, 2, 1, 0xff], "invalid_utf8"),
        (vec![0, 2, 0, 0], "trailing_bytes"),
        (vec![0, 1, 0, 0, 1, 0], "non_increasing_index"),
        (
            vec![1, 7, 2, 1, 1, b'a', 0, 1, b'b'],
            "non_increasing_index",
        ),
        (vec![2, 5, 2, 0, 0, 0, 0], "non_increasing_index"),
    ] {
        let error = read(&bytes).unwrap_err();
        assert_eq!(error.code, code);
        assert_eq!(error.section_index, Some(0));
        assert!(error.offset <= bytes.len());
    }
    let duplicate = vec![section("name", &[]), section("name", &[])];
    assert_eq!(
        parse(&duplicate, DebugMetadataConfig::default())
            .unwrap_err()
            .code,
        "duplicate_section"
    );
}

#[test]
fn independent_limits_and_aggregate_string_accounting_are_exact() {
    let sections = [section("name", &[0, 2, 1, b'a', 1, 4, 1, 0, 1, b'b'])];
    let exact = DebugMetadataConfig {
        max_sections: 1,
        max_bytes: 10,
        max_records: 3,
        max_string_bytes: 1,
        max_total_string_bytes: 2,
    };
    assert!(parse(&sections, exact).is_ok());
    for (config, code) in [
        (
            DebugMetadataConfig {
                max_sections: 0,
                ..exact
            },
            "section_limit",
        ),
        (
            DebugMetadataConfig {
                max_bytes: 9,
                ..exact
            },
            "byte_limit",
        ),
        (
            DebugMetadataConfig {
                max_records: 2,
                ..exact
            },
            "record_limit",
        ),
        (
            DebugMetadataConfig {
                max_string_bytes: 0,
                ..exact
            },
            "string_limit",
        ),
        (
            DebugMetadataConfig {
                max_total_string_bytes: 1,
                ..exact
            },
            "string_limit",
        ),
    ] {
        assert_eq!(parse(&sections, config).unwrap_err().code, code);
    }
    let huge = [section("producers", &[255, 255, 255, 255, 15])];
    assert_eq!(parse(&huge, exact).unwrap_err().code, "record_limit");
}

#[test]
fn unknown_payloads_are_skipped_but_not_exempt_from_work_limits() {
    let sections = [
        section("unrelated", &[255]),
        section("name", &[99, 2, 255, 255]),
    ];
    assert_eq!(
        parse(&sections, DebugMetadataConfig::default()).unwrap(),
        DebugMetadata::default()
    );
    assert_eq!(
        parse(
            &sections,
            DebugMetadataConfig {
                max_records: 0,
                ..DebugMetadataConfig::default()
            }
        )
        .unwrap_err()
        .code,
        "record_limit"
    );
    assert_eq!(read(&[99, 2, 255]).unwrap_err().code, "invalid_encoding");
}

#[test]
fn producers_preserve_extensions_but_reject_duplicate_keys_and_trailing_data() {
    let valid = [1, 1, b'x', 1, 1, b'y', 0];
    let result = parse(
        &[section("producers", &valid)],
        DebugMetadataConfig::default(),
    )
    .unwrap();
    assert_eq!(result.producers["x"]["y"], "");
    for (data, code) in [
        (vec![2, 1, b'x', 0, 1, b'x', 0], "duplicate_producer_field"),
        (
            vec![1, 1, b'x', 2, 1, b'y', 0, 1, b'y', 0],
            "duplicate_producer_value",
        ),
        (vec![0, 0], "trailing_bytes"),
    ] {
        assert_eq!(
            parse(
                &[section("producers", &data)],
                DebugMetadataConfig::default()
            )
            .unwrap_err()
            .code,
            code
        );
    }
}

#[test]
fn truncations_and_seeded_arbitrary_payloads_never_panic_or_exceed_limits() {
    let valid = [0, 2, 1, b'a', 2, 6, 1, 0, 1, 0, 1, b'b'];
    for length in 0..=valid.len() {
        let _ = read(&valid[..length]);
    }
    let mut seed = 0x2301_u64;
    for size in 0..256 {
        let bytes: Vec<_> = (0..size)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                seed.to_le_bytes()[4]
            })
            .collect();
        for name in ["name", "producers"] {
            let result = parse(
                &[section(name, &bytes)],
                DebugMetadataConfig {
                    max_records: 32,
                    max_string_bytes: 16,
                    max_total_string_bytes: 64,
                    ..DebugMetadataConfig::default()
                },
            );
            if let Ok(metadata) = result {
                assert!(metadata.names.values().map(Vec::len).sum::<usize>() <= 32);
            }
        }
    }
}
