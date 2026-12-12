//! Optional WIT contracts for explicitly registered host namespaces.
use super::{
    ComponentExecutionError, ComponentExecutionErrorKind, TypeContext, wit_functions_equivalent,
    wit_types_equivalent,
};
use crate::{
    WitDocument, WitFunction, WitInterface, WitType, WitTypeDefinition,
    WitTypeDefinitionKind as Kind, WitTypeId, WitTypeOwner,
};
use std::collections::HashMap;
use wasmd_component_types::ComponentTypeDefinition;

fn resource(document: &WitDocument, mut id: WitTypeId) -> Option<usize> {
    for _ in 0..100 {
        match &document.types.get(id.0)?.kind {
            Kind::Resource => return Some(id.0),
            Kind::Alias(WitType::Id(next)) => id = *next,
            _ => return None,
        }
    }
    None
}

fn contract_resource(document: &WitDocument, ty: &WitTypeDefinition) -> String {
    // Features can reorder a document's type arena. Identify named WIT
    // resources by their defining interface/world across resolutions.
    match (&ty.owner, &ty.name) {
        (WitTypeOwner::Interface(owner) | WitTypeOwner::World(owner), Some(name)) => {
            format!("{owner}#{name}")
        }
        _ => format!("{}:{}", document.root_package, ty.id.0),
    }
}

fn nominal_documents(
    context: &TypeContext,
    document: &WitDocument,
    identities: &HashMap<u64, String>,
) -> (WitDocument, WitDocument) {
    let mut actual = context.document.clone();
    for (index, ty) in actual.types.iter_mut().enumerate() {
        if matches!(ty.kind, Kind::Resource) {
            let token = context
                .nominal(index as u32)
                .ok()
                .and_then(|id| identities.get(&id))
                .map_or_else(|| format!("unbound:{index}"), Clone::clone);
            ty.kind = Kind::Enum(vec![token]);
        }
    }
    let mut expected = document.clone();
    for ty in &mut expected.types {
        if matches!(ty.kind, Kind::Resource) {
            ty.kind = Kind::Enum(vec![contract_resource(document, ty)]);
        }
    }
    (actual, expected)
}

impl super::ComponentFunc {
    /// Checks an exported function against a host WIT contract, including the
    /// identities of resources imported from contracted host interfaces.
    #[must_use]
    pub fn matches_wit_contract(&self, document: &WitDocument, function: &WitFunction) -> bool {
        let Ok(universe) = self.resources.universe.0.lock() else {
            return false;
        };
        let (actual, expected) =
            nominal_documents(&self.context, document, &universe.contract_resources);
        wit_functions_equivalent(
            &actual,
            &self.context.wit_function(&self.ty),
            &expected,
            function,
        )
    }
}

pub(super) fn check_instance_contract(
    context: &TypeContext,
    types: &[(String, u32, ComponentTypeDefinition)],
    functions: &[(String, u32)],
    document: &WitDocument,
    interface: &WitInterface,
    universe: &super::ResourceUniverse,
) -> Result<(), ComponentExecutionError> {
    // Give nominal resources distinct comparison tokens. Resource declarations
    // match through their exported WIT names; own/borrow cannot swap resources.
    let mut universe = universe
        .0
        .lock()
        .map_err(|_| mismatch(interface, "resource lock"))?;
    let identities = &mut universe.contract_resources;
    for (name, index, _) in types {
        let expected = interface
            .types
            .iter()
            .find(|ty| ty.name == *name)
            .ok_or_else(|| mismatch(interface, name))?;
        if let Some(expected) = resource(document, expected.id) {
            let actual = context.nominal(*index)?;
            let expected = contract_resource(document, &document.types[expected]);
            if identities.get(&actual).is_some_and(|old| *old != expected) {
                return Err(mismatch(interface, name));
            }
            identities.insert(actual, expected);
        }
    }
    let (actual, expected) = nominal_documents(context, document, identities);
    for (name, index, _) in types {
        let definition = interface.types.iter().find(|ty| ty.name == *name).unwrap();
        if !wit_types_equivalent(
            &actual,
            WitType::Id(WitTypeId(*index as usize)),
            &expected,
            WitType::Id(definition.id),
            0,
        ) {
            return Err(mismatch(interface, name));
        }
    }
    for (name, index) in functions {
        let required = interface
            .functions
            .iter()
            .find(|function| function.name == *name)
            .ok_or_else(|| mismatch(interface, name))?;
        if !wit_functions_equivalent(
            &actual,
            &context.wit_function(context.function_type(*index)?),
            &expected,
            required,
        ) {
            return Err(mismatch(interface, name));
        }
    }
    Ok(())
}

fn mismatch(interface: &WitInterface, name: &str) -> ComponentExecutionError {
    ComponentExecutionError::new(
        ComponentExecutionErrorKind::Link,
        format!(
            "host import `{}/{name}` does not match its stable WIT contract",
            interface.canonical_name
        ),
    )
}
