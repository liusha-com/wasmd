//! Remap compound outer value types into the receiving canonical type arena.
use super::{ComponentExecutionError, OuterEnvironment, invalid_index};
use std::collections::HashMap;
use wasmd_component_types::{
    ComponentDefinedType as D, ComponentTypeDefinition as T, ComponentValueType as V,
};

pub(super) fn expand(
    types: &[T],
    outers: &[OuterEnvironment],
) -> Result<Vec<T>, ComponentExecutionError> {
    let mut output = types.to_vec();
    let mut cache = HashMap::new();
    for (index, ty) in types.iter().enumerate() {
        let T::OuterAlias {
            count,
            index: source,
        } = ty
        else {
            continue;
        };
        if !matches!(
            outers
                .get(count.saturating_sub(1) as usize)
                .and_then(|o| o.types.get(*source as usize)),
            Some(T::Defined(_))
        ) {
            continue;
        }
        let target = project(outers, *count, *source, &mut output, &mut cache, 0)?;
        output[index] = output[target as usize].clone();
    }
    Ok(output)
}

fn project(
    outers: &[OuterEnvironment],
    count: u32,
    index: u32,
    output: &mut Vec<T>,
    cache: &mut HashMap<(u32, u32), u32>,
    depth: u32,
) -> Result<u32, ComponentExecutionError> {
    if let Some(index) = cache.get(&(count, index)) {
        return Ok(*index);
    }
    if count == 0 || depth > 100 || output.len() >= 1_000_000 {
        return Err(invalid_index("outer value projection budget", index));
    }
    let ty = outers
        .get((count - 1) as usize)
        .and_then(|o| o.types.get(index as usize))
        .ok_or_else(|| invalid_index("outer value projection", index))?;
    let target = output.len() as u32;
    cache.insert((count, index), target);
    output.push(T::Component);
    let mut ty = ty.clone();
    let mut remap = |index| project(outers, count, index, output, cache, depth + 1);
    let mut value = |ty: &mut V| -> Result<(), ComponentExecutionError> {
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
            _ => return Err(invalid_index("unsupported outer value projection", index)),
        },
        T::Resource { .. } => ty = T::OuterAlias { count, index },
        _ => return Err(invalid_index("unsupported outer value scope", index)),
    }
    output[target as usize] = ty;
    Ok(target)
}
