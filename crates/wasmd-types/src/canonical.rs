use crate::{
    CompositeType, FieldType, HeapType, RecursiveTypeGroup, StorageType, SubType, TypeIndex,
    ValueType,
};
use std::fmt::Write as _;

/// Computes stable, module-independent identities for recursive Core types.
///
/// References inside a recursive group are encoded by their position in that
/// group; references to preceding groups use the preceding canonical identity.
#[must_use]
pub fn canonical_type_ids(types: &[SubType], groups: &[RecursiveTypeGroup]) -> Vec<String> {
    let groups = normalized_groups(types.len(), groups);
    let mut ids = vec![String::new(); types.len()];
    for group in groups {
        let start = group.start.as_u32() as usize;
        let end = start.saturating_add(group.len as usize).min(types.len());
        let mut definition = String::new();
        for (position, subtype) in types[start..end].iter().enumerate() {
            if position != 0 {
                definition.push('|');
            }
            encode_subtype(&mut definition, subtype, start, end, &ids);
        }
        for position in 0..end.saturating_sub(start) {
            ids[start + position] = format!("G[{definition}]#{position}");
        }
    }
    ids
}

fn normalized_groups(len: usize, groups: &[RecursiveTypeGroup]) -> Vec<RecursiveTypeGroup> {
    if groups.is_empty() {
        return (0..u32::try_from(len).unwrap_or(u32::MAX))
            .map(|index| RecursiveTypeGroup {
                start: TypeIndex::new(index),
                len: 1,
            })
            .collect();
    }
    groups.to_vec()
}

fn encode_subtype(
    output: &mut String,
    subtype: &SubType,
    start: usize,
    end: usize,
    ids: &[String],
) {
    output.push(if subtype.final_type { 'F' } else { 'N' });
    output.push('<');
    for supertype in &subtype.supertypes {
        encode_index(output, *supertype, start, end, ids);
    }
    output.push('>');
    match &subtype.composite_type {
        CompositeType::Function(function) => {
            output.push_str("fn(");
            for value in &function.parameters {
                encode_value(output, *value, start, end, ids);
            }
            output.push_str(")->(");
            for value in &function.results {
                encode_value(output, *value, start, end, ids);
            }
            output.push(')');
        }
        CompositeType::Struct(fields) => {
            output.push_str("struct{");
            for field in fields {
                encode_field(output, *field, start, end, ids);
            }
            output.push('}');
        }
        CompositeType::Array(field) => {
            output.push_str("array{");
            encode_field(output, *field, start, end, ids);
            output.push('}');
        }
    }
}

fn encode_field(output: &mut String, field: FieldType, start: usize, end: usize, ids: &[String]) {
    output.push(if field.mutable { 'm' } else { 'i' });
    match field.storage_type {
        StorageType::I8 => output.push_str("i8;"),
        StorageType::I16 => output.push_str("i16;"),
        StorageType::Value(value) => encode_value(output, value, start, end, ids),
    }
}

fn encode_value(output: &mut String, value: ValueType, start: usize, end: usize, ids: &[String]) {
    match value {
        ValueType::Number(number) => write!(output, "n{number:?};").unwrap(),
        ValueType::Vector(vector) => write!(output, "v{vector:?};").unwrap(),
        ValueType::Reference(reference) => {
            output.push(if reference.is_nullable() { '?' } else { '!' });
            match reference.heap_type() {
                HeapType::Abstract(heap) => write!(output, "a{heap:?};").unwrap(),
                HeapType::Concrete(index) => encode_index(output, index, start, end, ids),
            }
        }
    }
}

fn encode_index(output: &mut String, index: TypeIndex, start: usize, end: usize, ids: &[String]) {
    let index = index.as_u32() as usize;
    if (start..end).contains(&index) {
        write!(output, "@{};", index - start).unwrap();
    } else if let Some(identity) = ids.get(index).filter(|identity| !identity.is_empty()) {
        write!(output, "{{{identity}}};").unwrap();
    } else {
        write!(output, "!{index};").unwrap();
    }
}
