//! M28.2 process-level inspect and rejection contracts.
use std::{fs, process::Command};

#[test]
fn inspect_preserves_map_keys_values_aliases_and_nested_ids() {
    let root = std::env::temp_dir().join(format!("wasmd-m28-map-inspect-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("maps.wit");
    fs::write(&path, "package test:maps; interface api { type entries = map<string, map<u32, list<u8>>>; type copy = entries; take: func(x: copy) -> entries; } world app { export api; }").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
        .arg("inspect")
        .arg(&path)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arena = json["type_arena"].as_array().unwrap();
    let entries = arena.iter().find(|ty| ty["name"] == "entries").unwrap();
    assert_eq!(entries["kind"], "map");
    assert_eq!(entries["definition"]["key"]["kind"], "string");
    let inner_id = entries["definition"]["value"]["id"].as_u64().unwrap();
    let inner = arena.iter().find(|ty| ty["id"] == inner_id).unwrap();
    assert_eq!(inner["kind"], "map");
    assert_eq!(inner["definition"]["key"]["kind"], "u32");
    let copy = arena.iter().find(|ty| ty["name"] == "copy").unwrap();
    assert_eq!(copy["kind"], "type");
    assert_eq!(copy["definition"]["type"]["id"], entries["id"]);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn validate_rejects_illegal_map_in_component_and_wit() {
    let root = std::env::temp_dir().join(format!("wasmd-m28-map-reject-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    for (name, source) in [
        ("bad.wat", "(component (type (map f32 u8)))"),
        (
            "bad.wit",
            "package test:maps; interface api { type entries = map<f32, u8>; }",
        ),
    ] {
        let path = root.join(name);
        fs::write(&path, source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wasmd"))
            .arg("validate")
            .arg(&path)
            .arg("--json")
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert!(error["code"].as_str().unwrap().starts_with("WASMD_"));
        assert!(error.to_string().contains("map key"), "{error}");
    }
    fs::remove_dir_all(&root).unwrap();
}
