//! M28.2 WIT grammar and owned metadata contracts.
use wasmd_wit::{WitConfig, WitType, WitTypeDefinitionKind as D, parse_wit};

#[test]
fn primitive_key_matrix_and_nested_values() {
    for key in [
        "bool", "u8", "u16", "u32", "u64", "s8", "s16", "s32", "s64", "char", "string",
    ] {
        let source = format!(
            "package test:maps; interface api {{ type entries = map<{key}, option<map<string, list<u8>>>>; }}"
        );
        let doc = parse_wit("maps.wit", &source, WitConfig::default()).unwrap();
        let map = doc
            .types
            .iter()
            .find(|t| t.name.as_deref() == Some("entries"))
            .unwrap();
        let D::Map(k, WitType::Id(value)) = map.kind else {
            panic!("{map:?}")
        };
        assert_eq!(k.as_str(), key);
        assert!(matches!(doc.types[value.0].kind, D::Option(_)));
    }
}

#[test]
fn invalid_keys_have_source_diagnostics() {
    for key in [
        "f32",
        "f64",
        "error-context",
        "list<u8>",
        "tuple<u8>",
        "option<u8>",
        "result<u8>",
        "map<string, u8>",
        "future<u8>",
        "stream<u8>",
        "own<r>",
        "borrow<r>",
        "r",
        "rec",
        "en",
        "fl",
        "var",
    ] {
        let source = format!(
            "package test:maps; interface api {{ resource r; record rec {{ x: u8 }} enum en {{ x }} flags fl {{ x }} variant var {{ x }} type entries = map<{key}, u8>; }}"
        );
        let error = parse_wit("bad-map.wit", &source, WitConfig::default()).unwrap_err();
        assert!(
            error.message().contains("invalid map key type"),
            "{key}: {error}"
        );
        assert_eq!(error.path().unwrap().to_str(), Some("bad-map.wit"));
    }
}

#[test]
fn wit_key_grammar_rejects_named_alias_even_to_primitive() {
    // WIT.md `kt` is a literal primitive token; unlike binary valtype indices,
    // it does not include a named type. Do not silently expand this grammar.
    for key in ["u32", "string", "f32"] {
        let source = format!(
            "package test:maps; interface api {{ type key = {key}; type entries = map<key, u8>; }}"
        );
        assert!(parse_wit("alias.wit", &source, WitConfig::default()).is_err());
    }
}

#[test]
fn map_aliases_and_cross_interface_use_preserve_type_identity() {
    let doc = parse_wit(
        "alias.wit",
        r"package test:maps;
        interface source { type entries = map<string, u32>; type copy = entries; }
        interface api { use source.{entries as imported}; type copy = imported;
            take: func(x: copy) -> imported; }
        world app { export api; }",
        WitConfig::default(),
    )
    .unwrap();
    let original = doc
        .types
        .iter()
        .find(|t| t.name.as_deref() == Some("entries"))
        .unwrap();
    assert_eq!(original.kind, D::Map(WitType::String, WitType::U32));
    for alias in doc.types.iter().filter(|t| matches!(t.kind, D::Alias(_))) {
        let mut ty = &alias.kind;
        while let D::Alias(WitType::Id(id)) = ty {
            ty = &doc.types[id.0].kind;
        }
        assert_eq!(ty, &original.kind);
    }
}
