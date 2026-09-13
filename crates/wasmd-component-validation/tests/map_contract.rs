//! M28.2 contracts against Component Model d98a0c4, not Canonical ABI execution.
use wasmd_component_binary::decode_component;
use wasmd_component_types::{
    ComponentDefinedType as D, ComponentPrimitiveType as P, ComponentTypeDefinition as T,
    ComponentValueType as V, ValidatedComponentMetadata,
};
use wasmd_component_validation::{
    ComponentValidationConfig, ComponentValidationError, validate_component,
};

fn validate(source: &str) -> Result<ValidatedComponentMetadata, ComponentValidationError> {
    check_bytes(&wasmd_text::encode(source).unwrap())
}

fn check_bytes(bytes: &[u8]) -> Result<ValidatedComponentMetadata, ComponentValidationError> {
    let component = decode_component(bytes).unwrap();
    validate_component(bytes, &component, ComponentValidationConfig::default())
}

#[test]
fn all_eleven_primitive_keys_and_binary_type_aliases() {
    for key in [
        "bool", "u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "char", "string",
    ] {
        for source in [
            format!("(component (type (map {key} string)))"),
            format!("(component (type $k {key}) (type (map $k string)))"),
        ] {
            validate(&source).unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }
}

#[test]
fn non_key_types_are_rejected_directly_and_through_indices() {
    for key in [
        "f32",
        "f64",
        "error-context",
        "(list u8)",
        "(list u8 2)",
        "(tuple u8)",
        "(record (field \"x\" u8))",
        "(variant (case \"x\"))",
        "(flags \"x\")",
        "(enum \"x\")",
        "(option u8)",
        "(result u8)",
        "(map string u8)",
        "(future u8)",
        "(stream u8)",
        "(own $r)",
        "(borrow $r)",
    ] {
        for map in [
            format!("(type (map {key} u8))"),
            format!("(type $k {key}) (type (map $k u8))"),
        ] {
            let source = format!("(component (type $r (resource (rep i32))) {map})");
            let error = validate(&source).unwrap_err();
            assert!(error.to_string().contains("key"), "{source}: {error}");
            assert!(error.offset() >= 8);
        }
    }
}

#[test]
fn raw_binary_map_opcode_and_malformed_operands() {
    // Header, component type section, one map<string,u32> (Binary.md opcode 0x63).
    let valid = [0, 97, 115, 109, 13, 0, 1, 0, 7, 4, 1, 0x63, 0x73, 0x79];
    assert_eq!(
        check_bytes(&valid).unwrap().executable.types,
        [T::Defined(D::Map(
            V::Primitive(P::String),
            V::Primitive(P::U32)
        ))]
    );
    for operand in [0x76, 0x75, 0x64, 0, 1] {
        let mut bytes = valid;
        bytes[12] = operand;
        assert!(check_bytes(&bytes).is_err(), "key opcode {operand:#x}");
    }
    let missing_value = [0, 97, 115, 109, 13, 0, 1, 0, 7, 3, 1, 0x63, 0x73];
    assert!(check_bytes(&missing_value).is_err());
    let mut unknown_value = valid;
    unknown_value[13] = 0;
    assert!(check_bytes(&unknown_value).is_err());
}

#[test]
fn unused_maps_in_closed_scopes_cannot_bypass_key_checks() {
    for source in [
        "(component (component (type (map f32 u8))))",
        "(component (type (instance (type (map f32 u8)))))",
        "(component (type (component (type (map f32 u8)))))",
        "(component (type $k f64) (component (alias outer 1 $k (type $a)) (type (map $a u8))))",
    ] {
        assert!(
            validate(source).unwrap_err().to_string().contains("key"),
            "{source}"
        );
    }
}

#[test]
fn key_restrictions_do_not_restrict_map_values() {
    for value in [
        "f32",
        "f64",
        "error-context",
        "(list u8)",
        "(tuple u8)",
        "(record (field \"x\" u8))",
        "(variant (case \"x\"))",
        "(flags \"x\")",
        "(enum \"x\")",
        "(option u8)",
        "(result u8)",
        "(map string u8)",
        "(future u8)",
        "(stream u8)",
        "(own $r)",
        "(borrow $r)",
    ] {
        validate(&format!(
            "(component (type $r (resource (rep i32))) (type (map string {value})))"
        ))
        .unwrap_or_else(|error| panic!("{value}: {error}"));
    }
}

#[test]
fn instance_export_aliases_resolve_keys_and_maps() {
    for (key, valid) in [("string", true), ("f32", false)] {
        let source = format!(
            r#"(component
            (type $k {key})
            (instance $i (export "key" (type $k)))
            (alias export $i "key" (type $a))
            (type (map $a u8)))"#
        );
        assert_eq!(validate(&source).is_ok(), valid, "{source}");
    }
    validate(
        r#"(component
        (type $m (map string u8))
        (instance $i (export "entries" (type $m)))
        (alias export $i "entries" (type $a))
        (type (map string $a)))"#,
    )
    .unwrap();
}

#[test]
fn nested_maps_and_outer_aliases_retain_metadata() {
    let metadata = validate(
        r"(component
        (type $k string)
        (type $inner (map u32 (list u8)))
        (type $outer (map $k (option $inner)))
        (component (alias outer 1 $k (type $key)) (type (map $key u8)))
    )",
    )
    .unwrap();
    assert!(matches!(
        metadata.executable.types.last(),
        Some(T::Defined(D::Map(V::Type(0), V::Type(_))))
    ));
}

fn match_parameter(
    actual: &str,
    expected: &str,
) -> Result<ValidatedComponentMetadata, ComponentValidationError> {
    validate(&format!(
        r#"(component
        (import "f" (func $f (param "x" {actual})))
        (component $c (import "f" (func (param "x" {expected}))))
        (instance (instantiate $c (with "f" (func $f)))))"#
    ))
}

#[test]
fn structural_equality_checks_both_parameters_and_keeps_map_distinct_from_list() {
    match_parameter("(map string (map u8 u32))", "(map string (map u8 u32))").unwrap();
    for other in [
        "(map u32 u32)",
        "(map string u64)",
        "(list (tuple string u32))",
    ] {
        assert!(
            match_parameter("(map string u32)", other).is_err(),
            "{other}"
        );
        assert!(
            match_parameter(other, "(map string u32)").is_err(),
            "{other}"
        );
    }
}
