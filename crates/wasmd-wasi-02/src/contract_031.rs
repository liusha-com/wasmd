//! Versioned host contracts resolved from pinned official WIT sources.
use std::sync::{Arc, OnceLock};
use wasmd::{ComponentLinker, WitConfig, WitDocument, parse_wit_packages_with_features};

macro_rules! sources {
    ($version:literal) => {
        &[
            (
                "clocks.wit",
                include_str!(concat!("../wit/", $version, "/clocks.wit")),
            ),
            (
                "random.wit",
                include_str!(concat!("../wit/", $version, "/random.wit")),
            ),
            (
                "sockets.wit",
                include_str!(concat!("../wit/", $version, "/sockets.wit")),
            ),
            (
                "filesystem.wit",
                include_str!(concat!("../wit/", $version, "/filesystem.wit")),
            ),
            (
                "cli.wit",
                include_str!(concat!("../wit/", $version, "/cli.wit")),
            ),
            (
                "http.wit",
                include_str!(concat!("../wit/", $version, "/http.wit")),
            ),
        ]
    };
}

fn document(version: &str, http_filter: bool) -> Option<&'static Arc<WitDocument>> {
    static STABLE_031: OnceLock<Arc<WitDocument>> = OnceLock::new();
    static STABLE_032: OnceLock<Arc<WitDocument>> = OnceLock::new();
    static STABLE_033: OnceLock<Arc<WitDocument>> = OnceLock::new();
    static FILTER_033: OnceLock<Arc<WitDocument>> = OnceLock::new();
    let (cache, sources, features): (_, _, &[&str]) = match (version, http_filter) {
        ("0.3.1", false) => (&STABLE_031, sources!("0.3.1"), &[]),
        ("0.3.2", false) => (&STABLE_032, sources!("0.3.2"), &[]),
        ("0.3.3", false) => (&STABLE_033, sources!("0.3.3"), &[]),
        ("0.3.3", true) => (&FILTER_033, sources!("0.3.3"), &["http-filter"]),
        _ => return None,
    };
    Some(cache.get_or_init(|| {
        Arc::new(
            parse_wit_packages_with_features(sources, WitConfig::default(), features)
                .expect("embedded WASI 0.3 WIT must resolve"),
        )
    }))
}

pub(super) fn register(linker: &mut ComponentLinker, version: &str, http_filter: bool) {
    // 0.3.0 retains its original host ABI for existing components.
    if version == "0.3.0" {
        return;
    }
    let document = document(version, http_filter && version == "0.3.3")
        .expect("each stable host version has an embedded WIT contract");
    for interface in document
        .packages
        .iter()
        .flat_map(|package| &package.interfaces)
    {
        linker
            .define_instance_contract(
                &interface.canonical_name,
                document.clone(),
                &interface.canonical_name,
            )
            .expect("interface belongs to embedded document");
    }
}

pub(super) fn check_entrypoint(
    function: &wasmd::ComponentFunc,
    interface: &str,
    name: &str,
) -> Result<(), wasmd::ComponentExecutionError> {
    let document = interface
        .rsplit_once('@')
        .and_then(|(_, version)| document(version, false))
        .ok_or_else(|| super::host_error("missing WASI 0.3 entrypoint contract"))?;
    check_signature(function, document, interface, name)
}

pub(super) fn check_filter_entrypoint(
    function: &wasmd::ComponentFunc,
    name: &str,
) -> Result<(), wasmd::ComponentExecutionError> {
    check_signature(
        function,
        document("0.3.3", true).unwrap(),
        "wasi:http/filter-handler@0.3.3",
        name,
    )
}

fn check_signature(
    function: &wasmd::ComponentFunc,
    document: &WitDocument,
    interface: &str,
    name: &str,
) -> Result<(), wasmd::ComponentExecutionError> {
    let expected = document
        .packages
        .iter()
        .flat_map(|p| &p.interfaces)
        .find(|i| i.canonical_name == interface)
        .and_then(|i| i.functions.iter().find(|f| f.name == name));
    if expected.is_some_and(|expected| {
        if interface.starts_with("wasi:http/") && !interface.ends_with("@0.3.1") {
            function.matches_wit_contract(document, expected)
        } else {
            function.matches_wit_function(document, expected)
        }
    }) {
        Ok(())
    } else {
        Err(super::host_error(
            "WASI 0.3 entrypoint has an incompatible stable WIT signature",
        ))
    }
}

#[cfg(test)]
pub(super) fn error_declarations(family: &str, version: &str) -> String {
    use std::fmt::Write as _;
    use wasmd::{WitType as T, WitTypeDefinitionKind as K};
    fn render(
        doc: &WitDocument,
        ty: T,
        declarations: &mut String,
        seen: &mut std::collections::HashMap<usize, String>,
    ) -> String {
        let T::Id(id) = ty else {
            return format!("{ty:?}").to_lowercase();
        };
        if let Some(name) = seen.get(&id.0) {
            return name.clone();
        }
        match &doc.types[id.0].kind {
            K::Alias(ty) => render(doc, *ty, declarations, seen),
            K::Option(ty) => format!("(option {})", render(doc, *ty, declarations, seen)),
            K::Record(fields) => {
                let fields = fields
                    .iter()
                    .map(|f| {
                        format!(
                            "(field {:?} {})",
                            f.name,
                            render(doc, f.ty, declarations, seen)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let name = doc.types[id.0].name.as_ref().unwrap();
                let symbol = format!("$public{}", id.0);
                write!(
                    declarations,
                    "(type $private{0} (record {fields})) (export {name:?} (type {symbol} (eq $private{0})))",
                    id.0
                )
                .unwrap();
                seen.insert(id.0, symbol.clone());
                symbol
            }
            K::Variant(cases) => format!(
                "(variant {})",
                cases
                    .iter()
                    .map(|c| format!(
                        "(case {:?}{})",
                        c.name,
                        c.ty.map_or_else(String::new, |ty| format!(
                            " {}",
                            render(doc, ty, declarations, seen)
                        ))
                    ))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            K::Enum(cases) => format!(
                "(enum {})",
                cases
                    .iter()
                    .map(|c| format!("{c:?}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            kind => panic!("unexpected error-code payload {kind:?}"),
        }
    }
    let doc = document(version, false).unwrap();
    let interface = doc
        .packages
        .iter()
        .flat_map(|p| &p.interfaces)
        .find(|i| i.canonical_name == format!("wasi:{family}/types@{version}"))
        .unwrap();
    let ty = interface
        .types
        .iter()
        .find(|ty| ty.name == "error-code")
        .unwrap();
    let mut declarations = String::new();
    let error = render(
        doc,
        T::Id(ty.id),
        &mut declarations,
        &mut std::collections::HashMap::new(),
    );
    format!("{declarations} (type $e {error}) (export \"error-code\" (type $error (eq $e)))")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_contracts_match_after_patch_version_mapping() {
        for &version in &super::super::WASI_03_SUPPORTED_VERSIONS[1..] {
            let normalized: Vec<_> = sources!("0.3.0")
                .iter()
                .map(|(name, source)| (*name, source.replace("@0.3.0", &format!("@{version}"))))
                .collect();
            let sources: Vec<_> = normalized
                .iter()
                .map(|(name, source)| (*name, source.as_str()))
                .collect();
            let old = wasmd::parse_wit_packages(&sources, WitConfig::default()).unwrap();
            assert_eq!(
                &old,
                document(version, false).unwrap().as_ref(),
                "{version}"
            );
        }
    }

    #[test]
    fn http_filter_feature_selects_only_the_filter_additions() {
        for enabled in [false, true] {
            let doc = document("0.3.3", enabled).unwrap();
            let http = doc.packages.iter().find(|p| p.package == "http").unwrap();
            assert_eq!(http.worlds.iter().any(|w| w.name == "filter"), enabled);
            assert_eq!(
                http.interfaces.iter().any(|i| i.name == "filter-handler"),
                enabled
            );
            let types = http.interfaces.iter().find(|i| i.name == "types").unwrap();
            assert_eq!(
                types.types.iter().any(|ty| ty.name == "filter-action"),
                enabled
            );
            assert!(
                !doc.packages
                    .iter()
                    .flat_map(|p| &p.interfaces)
                    .any(|i| i.name == "timezone")
            );
        }
    }
}
