//! M28.4 WIT metadata survives resolution and named-interface elaboration.
use wasmd_wit::{WitConfig, parse_wit};

const SOURCE: &str = r#"package test:stores;
interface api {
    @external-id("DB.Key") type key = string;
    @external-id("DB.Handle") resource handle {
        @external-id("DB.New") constructor();
        @external-id("DB.Read") read: func() -> key;
    }
    @external-id("DB.Value") value: func() -> u32;
}
world app {
    @external-id("store:primary") import primary: api;
    @external-id("store:secondary") import secondary: api;
    @external-id("view:first") export first: api;
    @external-id("host:ping") import ping: func();
}
"#;

#[test]
fn external_ids_are_preserved_on_world_items_types_and_resource_functions() {
    let doc = parse_wit("annotations.wit", SOURCE, WitConfig::default()).unwrap();
    let root = doc.root().unwrap();
    let world = &root.worlds[0];
    for (name, id) in [
        ("primary", "store:primary"),
        ("secondary", "store:secondary"),
        ("ping", "host:ping"),
    ] {
        assert_eq!(
            world
                .imports
                .iter()
                .find(|item| item.name == name)
                .unwrap()
                .external_id
                .as_deref(),
            Some(id)
        );
    }
    assert_eq!(world.exports[0].external_id.as_deref(), Some("view:first"));
    for id in ["DB.Key", "DB.Handle"] {
        assert!(
            doc.types
                .iter()
                .any(|ty| ty.external_id.as_deref() == Some(id))
        );
    }
    for id in ["DB.New", "DB.Read", "DB.Value"] {
        assert!(
            root.interfaces
                .iter()
                .flat_map(|i| &i.functions)
                .any(|f| f.external_id.as_deref() == Some(id)),
            "{id}"
        );
    }
}

#[test]
fn duplicate_external_id_values_are_metadata_but_duplicate_attributes_are_invalid() {
    let source = SOURCE.replace("store:secondary", "store:primary");
    assert!(parse_wit("same-id.wit", &source, WitConfig::default()).is_ok());
    let source = SOURCE.replace(
        "@external-id(\"store:primary\")",
        "@external-id(\"x\") @external-id(\"y\")",
    );
    assert!(parse_wit("duplicate.wit", &source, WitConfig::default()).is_err());
}
