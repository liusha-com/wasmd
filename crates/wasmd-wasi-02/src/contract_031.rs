//! Stable 0.3.1 contracts, generated from the pinned official WIT sources.
use std::sync::{Arc, OnceLock};
use wasmd::{ComponentLinker, WitConfig, WitDocument, parse_wit_packages};

const SOURCES: &[(&str, &str)] = &[
    ("clocks.wit", include_str!("../wit/0.3.1/clocks.wit")),
    ("random.wit", include_str!("../wit/0.3.1/random.wit")),
    ("sockets.wit", include_str!("../wit/0.3.1/sockets.wit")),
    (
        "filesystem.wit",
        include_str!("../wit/0.3.1/filesystem.wit"),
    ),
    ("cli.wit", include_str!("../wit/0.3.1/cli.wit")),
    ("http.wit", include_str!("../wit/0.3.1/http.wit")),
];

fn document() -> &'static Arc<WitDocument> {
    static DOCUMENT: OnceLock<Arc<WitDocument>> = OnceLock::new();
    DOCUMENT.get_or_init(|| {
        Arc::new(
            parse_wit_packages(SOURCES, WitConfig::default())
                .expect("embedded stable WASI 0.3.1 WIT must resolve"),
        )
    })
}

pub(super) fn register(linker: &mut ComponentLinker) {
    let document = document();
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
    family: &str,
    name: &str,
) -> Result<(), wasmd::ComponentExecutionError> {
    let document = document();
    let expected = document
        .packages
        .iter()
        .flat_map(|p| &p.interfaces)
        .find(|i| i.canonical_name == format!("{family}@0.3.1"))
        .and_then(|i| i.functions.iter().find(|f| f.name == name));
    if expected.is_some_and(|expected| function.matches_wit_function(document, expected)) {
        Ok(())
    } else {
        Err(super::host_error(
            "WASI 0.3 entrypoint has an incompatible stable WIT signature",
        ))
    }
}

#[cfg(test)]
pub(super) fn error_declarations(family: &str) -> String {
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
                declarations.push_str(&format!("(type $private{} (record {fields})) (export {name:?} (type {symbol} (eq $private{})))", id.0, id.0));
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
    let doc = document();
    let interface = doc
        .packages
        .iter()
        .flat_map(|p| &p.interfaces)
        .find(|i| i.canonical_name == format!("wasi:{family}/types@0.3.1"))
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
    fn stable_resolved_030_and_031_contracts_are_identical_after_version_mapping() {
        let old = [
            ("clocks.wit", include_str!("../wit/0.3.0/clocks.wit")),
            ("random.wit", include_str!("../wit/0.3.0/random.wit")),
            ("sockets.wit", include_str!("../wit/0.3.0/sockets.wit")),
            (
                "filesystem.wit",
                include_str!("../wit/0.3.0/filesystem.wit"),
            ),
            ("cli.wit", include_str!("../wit/0.3.0/cli.wit")),
            ("http.wit", include_str!("../wit/0.3.0/http.wit")),
        ];
        let normalized: Vec<_> = old
            .iter()
            .map(|(name, source)| (*name, source.replace("@0.3.0", "@0.3.1")))
            .collect();
        let sources: Vec<_> = normalized
            .iter()
            .map(|(name, source)| (*name, source.as_str()))
            .collect();
        let old = parse_wit_packages(&sources, WitConfig::default()).unwrap();
        assert_eq!(&old, document().as_ref());
        assert_eq!(old.packages.len(), 6);
        assert!(
            !old.packages
                .iter()
                .flat_map(|p| &p.interfaces)
                .any(|i| i.name == "timezone")
        );
        assert!(
            old.packages
                .iter()
                .flat_map(|p| &p.worlds)
                .any(|w| w.name == "command")
        );
        assert!(
            old.packages
                .iter()
                .flat_map(|p| &p.worlds)
                .any(|w| w.name == "service")
        );
    }
}
