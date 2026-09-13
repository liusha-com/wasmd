//! wasmparser 0.254 validates map operands but omits the restricted key set.
use super::{ComponentValidationError, invalid_message};
use wasmparser::{
    PrimitiveValType as P,
    component_types::{ComponentDefinedType as D, ComponentDefinedTypeId, ComponentValType as V},
    types::{TypeIdentifier, Types},
};

pub(super) fn validate(types: &Types, offset: usize) -> Result<(), ComponentValidationError> {
    let types = types.as_ref();
    // Inspect the complete allocated arena, including unused types in closed
    // component/instance type scopes. Walking only public exports misses those.
    // from_index is a doc-hidden public API of our locked parser; keep the
    // nested/unexported regression tests when upgrading that dependency.
    for index in 0..=u32::MAX {
        let Some(ty) = types.get(ComponentDefinedTypeId::from_index(index)) else {
            break;
        };
        let D::Map { key, .. } = ty else { continue };
        let primitive = match key {
            V::Primitive(primitive) => Some(*primitive),
            V::Type(id) => match types.get(*id) {
                Some(D::Primitive(primitive)) => Some(*primitive),
                _ => None,
            },
        };
        if !matches!(
            primitive,
            Some(
                P::Bool
                    | P::U8
                    | P::U16
                    | P::U32
                    | P::U64
                    | P::S8
                    | P::S16
                    | P::S32
                    | P::S64
                    | P::Char
                    | P::String
            )
        ) {
            return Err(invalid_message(
                offset,
                "invalid map key type: expected bool, integer, char, or string",
            ));
        }
    }
    Ok(())
}
