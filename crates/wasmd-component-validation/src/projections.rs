//! Imported value types retain their instance-local arena until indices can be remapped.
use super::{ComponentValidationError, invalid_message};
use std::collections::HashMap;
use wasmd_component_types::{
    ComponentDefinedType as D, ComponentTypeDefinition as T, ComponentTypeRef,
    ComponentValueType as V, ValidatedComponentMetadata,
};

pub(super) fn materialize(
    metadata: &mut ValidatedComponentMetadata,
    limit: usize,
    offset: usize,
) -> Result<(), ComponentValidationError> {
    let original = metadata.executable.types.clone();
    let instances: Vec<_> = metadata
        .imports
        .iter()
        .filter_map(|i| match i.ty {
            ComponentTypeRef::Instance(i) => Some(i),
            _ => None,
        })
        .collect();
    let mut cache = HashMap::new();
    for (index, ty) in original.iter().enumerate() {
        let T::ImportedValueAlias {
            instance_index,
            type_index,
        } = ty
        else {
            continue;
        };
        let Some(T::Instance { types, .. }) = instances
            .get(*instance_index as usize)
            .and_then(|i| original.get(*i as usize))
        else {
            return Err(invalid_message(
                offset,
                "missing imported value projection scope",
            ));
        };
        let projected = project(
            types,
            *instance_index,
            *type_index,
            &mut metadata.executable.types,
            &mut cache,
            limit,
            offset,
            0,
        )?;
        metadata.executable.types[index] = metadata.executable.types[projected as usize].clone();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn project(
    scope: &[T],
    instance: u32,
    index: u32,
    output: &mut Vec<T>,
    cache: &mut HashMap<(u32, u32), u32>,
    limit: usize,
    offset: usize,
    depth: u32,
) -> Result<u32, ComponentValidationError> {
    if let Some(index) = cache.get(&(instance, index)) {
        return Ok(*index);
    }
    if depth > 100 || output.len() >= limit {
        return Err(invalid_message(
            offset,
            "imported value projection exceeds metadata limits",
        ));
    }
    let ty = scope
        .get(index as usize)
        .ok_or_else(|| invalid_message(offset, "invalid imported value projection index"))?;
    if let T::OuterAlias { count: 1, index } = ty {
        return Ok(*index);
    }
    let target = u32::try_from(output.len())
        .map_err(|_| invalid_message(offset, "projection index exceeds u32"))?;
    cache.insert((instance, index), target);
    output.push(T::Component);
    let mut ty = ty.clone();
    let mut remap = |index| {
        project(
            scope,
            instance,
            index,
            output,
            cache,
            limit,
            offset,
            depth + 1,
        )
    };
    let mut value = |ty: &mut V| -> Result<(), ComponentValidationError> {
        if let V::Type(index) = ty {
            *index = remap(*index)?;
        }
        Ok(())
    };
    match &mut ty {
        T::Defined(defined) => match defined {
            D::Primitive(_) | D::Flags(_) | D::Enum(_) => {}
            D::Record(fields) => {
                for (_, ty) in fields {
                    value(ty)?;
                }
            }
            D::Variant(cases) => {
                for (_, ty) in cases {
                    if let Some(ty) = ty {
                        value(ty)?;
                    }
                }
            }
            D::List(ty) | D::FixedLengthList(ty, _) | D::Option(ty) => value(ty)?,
            D::Map(key, item) => {
                value(key)?;
                value(item)?;
            }
            D::Tuple(types) => {
                for ty in types {
                    value(ty)?;
                }
            }
            D::Result { ok, err } => {
                for ty in [ok, err].into_iter().flatten() {
                    value(ty)?;
                }
            }
            D::Future(ty) | D::Stream(ty) => {
                if let Some(ty) = ty {
                    value(ty)?;
                }
            }
            D::Own(index) | D::Borrow(index) => *index = remap(*index)?,
            _ => return Err(invalid_message(offset, "unsupported projected value type")),
        },
        T::Resource { identity, .. } => {
            if let wasmd_component_types::ComponentResourceIdentity::Index(group) = *identity {
                *identity = wasmd_component_types::ComponentResourceIdentity::ImportedInstance {
                    instance_index: instance,
                    group,
                };
            }
        }
        _ => {
            return Err(invalid_message(
                offset,
                "unsupported imported projection scope",
            ));
        }
    }
    output[target as usize] = ty;
    Ok(target)
}
