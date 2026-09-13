//! M28.4 JSON inspect must not discard or render unescaped annotations.
use std::{fs, process::Command};

#[test]
fn inspect_component_preserves_annotations_with_json_escaping() {
    let root = std::env::temp_dir().join(format!("wasmd-m28-annotations-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let file = root.join("component.wat");
    fs::write(&file, r#"(component
        (import "source" (implements "test:stores/api")
            (external-id "https://invalid.example/\e7\a7\98\e5\af\86?x=\22q\22\0a\1b") (instance $s))
        (export "result" (implements "test:stores/api") (external-id "file:///not-a-grant") (instance $s)))"#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("inspect")
        .arg(&file)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.contains(&0x1b));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["imports"][0]["implements"], "test:stores/api");
    assert_eq!(
        json["imports"][0]["external_id"],
        "https://invalid.example/\u{79d8}\u{5bc6}?x=\"q\"\n\u{1b}"
    );
    assert_eq!(json["exports"][0]["external_id"], "file:///not-a-grant");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn inspect_wit_preserves_annotation_and_bind_returns_actual_component_name() {
    let root =
        std::env::temp_dir().join(format!("wasmd-m28-wit-annotations-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let wit = root.join("api.wit");
    fs::write(
        &wit,
        r#"package test:stores; interface api {
        @external-id("DB.Key") type key = string;
        @external-id("DB.Value") value: func() -> u32;
    } world app { @external-id("store:first") import api; }"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("inspect")
        .arg(&wit)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        json["type_arena"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ty| ty["external_id"] == "DB.Key")
    );
    assert_eq!(
        json["packages"][0]["interfaces"][0]["functions"][0]["external_id"],
        "DB.Value"
    );
    assert_eq!(
        json["packages"][0]["worlds"][0]["imports"][0]["external_id"],
        "store:first"
    );
    let file = root.join("component.wat");
    fs::write(&file, r#"(component (import "primary" (implements "test:stores/api") (instance (export "value" (func (result u32))))))"#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("bind")
        .arg(&file)
        .arg(&wit)
        .args(["--world", "app", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["imports"][0]["component_name"], "primary");
    fs::remove_dir_all(root).unwrap();
}
