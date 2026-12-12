//! wasmparser 0.254 predates the prohibition on borrowed task results.
use super::{ComponentValidationError, invalid_message};
use std::collections::HashSet;
use wasmparser::{
    CanonicalFunction, ComponentCanonicalSectionReader, ComponentValType,
    component_types::{ComponentDefinedType as D, ComponentDefinedTypeId, ComponentValType as V},
    types::TypesRef,
};

pub(super) fn validate(
    section: ComponentCanonicalSectionReader<'_>,
    types: TypesRef<'_>,
    checked: &mut HashSet<ComponentDefinedTypeId>,
) -> Result<(), ComponentValidationError> {
    for function in section.into_iter_with_offsets() {
        let (offset, function) = function.map_err(ComponentValidationError::invalid)?;
        if let CanonicalFunction::TaskReturn {
            result: Some(ComponentValType::Type(i)),
            ..
        } = function
        {
            let id = types.component_defined_type_at(i);
            if contains_borrow(types, V::Type(id), checked) {
                return Err(invalid_message(
                    offset,
                    "`task.return` result cannot contain a `borrow` type",
                ));
            }
        }
    }
    Ok(())
}

// Walk resolved types so aliases, including outer aliases, keep their identity.
// The caller stops validation at the first borrow. Completed visits are safe
// to reuse for the remaining canonical sections.
fn contains_borrow(
    types: TypesRef<'_>,
    ty: V,
    checked: &mut HashSet<ComponentDefinedTypeId>,
) -> bool {
    let V::Type(id) = ty else { return false };
    if !checked.insert(id) {
        return false;
    }
    let mut child = |ty| contains_borrow(types, ty, checked);
    match &types[id] {
        D::Borrow(_) => true,
        D::Record(r) => r.fields.values().copied().any(child),
        D::Variant(v) => v.cases.values().filter_map(|case| case.ty).any(child),
        D::Tuple(t) => t.types.iter().copied().any(child),
        D::List { element, .. }
        | D::FixedLengthList { element, .. }
        | D::Option { ty: element, .. } => child(*element),
        D::Map { key, value, .. } => child(*key) || child(*value),
        D::Result { ok, err, .. } => ok.is_some_and(&mut child) || err.is_some_and(child),
        D::Future { ty, .. } | D::Stream { ty, .. } => ty.is_some_and(child),
        D::Primitive(_) | D::Own(_) | D::Enum(_) | D::Flags(_) => false,
    }
}
