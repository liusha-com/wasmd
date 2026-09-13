use crate::{DecodeError, DecodeErrorKind, Reader};
use wasmd_types::{
    AbstractHeapType, GlobalType, HeapType, IndexType, Limits, MemoryType, Mutability, NumberType,
    ReferenceType, TableType, TypeIndex, ValueType, VectorType,
};

/// Decodes one Core 3.0 value type.
///
/// # Errors
///
/// Returns an error when input is truncated or does not encode a Core 3.0 value
/// type.
pub fn decode_value_type(reader: &mut Reader<'_>) -> Result<ValueType, DecodeError> {
    let offset = reader.offset();
    let byte = reader.peek_u8()?;
    let value_type = match byte {
        0x7f => {
            reader.read_u8()?;
            ValueType::Number(NumberType::I32)
        }
        0x7e => {
            reader.read_u8()?;
            ValueType::Number(NumberType::I64)
        }
        0x7d => {
            reader.read_u8()?;
            ValueType::Number(NumberType::F32)
        }
        0x7c => {
            reader.read_u8()?;
            ValueType::Number(NumberType::F64)
        }
        0x7b => {
            reader.read_u8()?;
            ValueType::Vector(VectorType::V128)
        }
        0x63 | 0x64 | 0x69..=0x74 => ValueType::Reference(decode_reference_type(reader)?),
        _ => {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidValueType { byte },
            ));
        }
    };
    Ok(value_type)
}

/// Decodes one Core 3.0 nullable or non-nullable reference type.
///
/// # Errors
///
/// Returns an error when input is truncated or has an invalid reference or heap
/// type encoding.
pub fn decode_reference_type(reader: &mut Reader<'_>) -> Result<ReferenceType, DecodeError> {
    let first_offset = reader.offset();
    let first = reader.peek_u8()?;
    match first {
        0x63 => {
            reader.read_u8()?;
            Ok(ReferenceType::new(true, decode_heap_type(reader)?))
        }
        0x64 => {
            reader.read_u8()?;
            Ok(ReferenceType::new(false, decode_heap_type(reader)?))
        }
        0x69..=0x74 => Ok(ReferenceType::new(true, decode_heap_type(reader)?)),
        byte => Err(DecodeError::new(
            first_offset,
            DecodeErrorKind::InvalidValueType { byte },
        )),
    }
}

/// Decodes one Core 3.0 abstract or concrete heap type.
///
/// # Errors
///
/// Returns an error when input is truncated, has invalid LEB128, or encodes a
/// negative value that is not an abstract heap type.
pub fn decode_heap_type(reader: &mut Reader<'_>) -> Result<HeapType, DecodeError> {
    let offset = reader.offset();
    let byte = reader.peek_u8()?;
    if let Some(abstract_type) = decode_abstract_heap_type(byte) {
        reader.read_u8()?;
        return Ok(HeapType::Abstract(abstract_type));
    }

    let value = reader.read_s33()?;
    let index = u32::try_from(value)
        .map_err(|_| DecodeError::new(offset, DecodeErrorKind::InvalidHeapType { value }))?;
    Ok(HeapType::Concrete(TypeIndex::new(index)))
}

/// Decodes Core 3.0 limits and returns their index width.
///
/// The binary grammar allows the minimum to exceed the maximum; that semantic
/// condition is intentionally left to the validator rather than the decoder.
///
/// # Errors
///
/// Returns an error when input is truncated, contains invalid LEB128, or starts
/// with a limits flag not defined by Core 3.0.
pub fn decode_limits(reader: &mut Reader<'_>) -> Result<(IndexType, Limits), DecodeError> {
    let offset = reader.offset();
    let flags = reader.read_u8()?;
    decode_limits_flags(reader, offset, flags)
}

fn decode_limits_flags(
    reader: &mut Reader<'_>,
    offset: usize,
    flags: u8,
) -> Result<(IndexType, Limits), DecodeError> {
    let (index_type, has_maximum) = match flags {
        0x00 => (IndexType::I32, false),
        0x01 => (IndexType::I32, true),
        0x04 => (IndexType::I64, false),
        0x05 => (IndexType::I64, true),
        byte => {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidLimitsFlag { byte },
            ));
        }
    };

    let min = reader.read_u64()?;
    let max = if has_maximum {
        Some(reader.read_u64()?)
    } else {
        None
    };
    Ok((index_type, Limits { min, max }))
}

/// Decodes a Core 3.0 linear-memory type.
///
/// # Errors
///
/// Returns an error when its limits cannot be decoded.
pub fn decode_memory_type(reader: &mut Reader<'_>) -> Result<MemoryType, DecodeError> {
    decode_memory_type_with_features(reader, wasmd_types::WasmFeatures::CORE_3)
}

pub(crate) fn decode_memory_type_with_features(
    reader: &mut Reader<'_>,
    features: wasmd_types::WasmFeatures,
) -> Result<MemoryType, DecodeError> {
    let offset = reader.offset();
    let flags = reader.read_u8()?;
    let shared = matches!(flags, 0x03 | 0x07);
    if shared && !features.contains(wasmd_types::WasmFeature::SharedMemory) {
        return Err(DecodeError::new(
            offset,
            DecodeErrorKind::FeatureDisabled {
                feature: wasmd_types::WasmFeature::SharedMemory,
            },
        ));
    }
    let (index_type, limits) =
        decode_limits_flags(reader, offset, if shared { flags & !0x02 } else { flags })?;
    Ok(MemoryType {
        limits,
        index_type,
        shared,
        page_size_log2: None,
    })
}

/// Decodes a Core 3.0 table type.
///
/// # Errors
///
/// Returns an error when its reference type or limits cannot be decoded.
pub fn decode_table_type(reader: &mut Reader<'_>) -> Result<TableType, DecodeError> {
    let element_type = decode_reference_type(reader)?;
    let (index_type, limits) = decode_limits(reader)?;
    Ok(TableType {
        limits,
        index_type,
        element_type,
    })
}

/// Decodes a Core 3.0 global type.
///
/// # Errors
///
/// Returns an error when its value type is invalid, input is truncated, or its
/// mutability byte is not defined by Core 3.0.
pub fn decode_global_type(reader: &mut Reader<'_>) -> Result<GlobalType, DecodeError> {
    let value_type = decode_value_type(reader)?;
    let offset = reader.offset();
    let mutability = match reader.read_u8()? {
        0 => Mutability::Constant,
        1 => Mutability::Variable,
        byte => {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidMutability { byte },
            ));
        }
    };
    Ok(GlobalType {
        value_type,
        mutability,
    })
}

const fn decode_abstract_heap_type(byte: u8) -> Option<AbstractHeapType> {
    Some(match byte {
        0x69 => AbstractHeapType::Exn,
        0x6a => AbstractHeapType::Array,
        0x6b => AbstractHeapType::Struct,
        0x6c => AbstractHeapType::I31,
        0x6d => AbstractHeapType::Eq,
        0x6e => AbstractHeapType::Any,
        0x6f => AbstractHeapType::Extern,
        0x70 => AbstractHeapType::Func,
        0x71 => AbstractHeapType::None,
        0x72 => AbstractHeapType::NoExtern,
        0x73 => AbstractHeapType::NoFunc,
        0x74 => AbstractHeapType::NoExn,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        decode_global_type, decode_heap_type, decode_limits, decode_memory_type,
        decode_reference_type, decode_table_type, decode_value_type,
    };
    use crate::{DecodeErrorKind, Reader};
    use wasmd_types::{
        AbstractHeapType, GlobalType, HeapType, IndexType, Limits, Mutability, NumberType,
        ReferenceType, TypeIndex, ValueType, VectorType,
    };

    #[test]
    fn decodes_numeric_and_vector_types() {
        let cases = [
            (0x7f, ValueType::Number(NumberType::I32)),
            (0x7e, ValueType::Number(NumberType::I64)),
            (0x7d, ValueType::Number(NumberType::F32)),
            (0x7c, ValueType::Number(NumberType::F64)),
            (0x7b, ValueType::Vector(VectorType::V128)),
        ];
        for (byte, expected) in cases {
            let bytes = [byte];
            let mut reader = Reader::new(&bytes);
            assert_eq!(decode_value_type(&mut reader).unwrap(), expected);
            assert!(reader.is_empty());
        }
    }

    #[test]
    fn decodes_all_abstract_heap_type_bytes() {
        let cases = [
            (0x69, AbstractHeapType::Exn),
            (0x6a, AbstractHeapType::Array),
            (0x6b, AbstractHeapType::Struct),
            (0x6c, AbstractHeapType::I31),
            (0x6d, AbstractHeapType::Eq),
            (0x6e, AbstractHeapType::Any),
            (0x6f, AbstractHeapType::Extern),
            (0x70, AbstractHeapType::Func),
            (0x71, AbstractHeapType::None),
            (0x72, AbstractHeapType::NoExtern),
            (0x73, AbstractHeapType::NoFunc),
            (0x74, AbstractHeapType::NoExn),
        ];
        for (byte, expected) in cases {
            let bytes = [byte];
            let mut reader = Reader::new(&bytes);
            assert_eq!(
                decode_heap_type(&mut reader).unwrap(),
                HeapType::Abstract(expected)
            );
        }
    }

    #[test]
    fn decodes_explicit_and_abbreviated_reference_types() {
        let mut nullable = Reader::new(&[0x63, 0x00]);
        assert_eq!(
            decode_reference_type(&mut nullable).unwrap(),
            ReferenceType::new(true, HeapType::Concrete(TypeIndex::new(0)))
        );

        let mut non_nullable = Reader::new(&[0x64, 0x70]);
        assert_eq!(
            decode_reference_type(&mut non_nullable).unwrap(),
            ReferenceType::new(false, HeapType::Abstract(AbstractHeapType::Func))
        );

        let mut abbreviated = Reader::new(&[0x6f]);
        assert_eq!(
            decode_reference_type(&mut abbreviated).unwrap(),
            ReferenceType::EXTERN_REF
        );
    }

    #[test]
    fn rejects_unknown_value_and_negative_concrete_heap_types() {
        let mut unknown = Reader::new(&[0x62]);
        assert!(matches!(
            decode_value_type(&mut unknown).unwrap_err().kind(),
            DecodeErrorKind::InvalidValueType { byte: 0x62 }
        ));

        let mut negative = Reader::new(&[0x68]);
        assert!(matches!(
            decode_heap_type(&mut negative).unwrap_err().kind(),
            DecodeErrorKind::InvalidHeapType { value: -24 }
        ));
    }

    #[test]
    fn decodes_i32_and_i64_limits_without_validating_the_range() {
        let mut i32_limits = Reader::new(&[0x01, 0x02, 0x03]);
        assert_eq!(
            decode_limits(&mut i32_limits).unwrap(),
            (
                IndexType::I32,
                Limits {
                    min: 2,
                    max: Some(3)
                }
            )
        );

        let mut i64_limits = Reader::new(&[0x04, 0x80, 0x01]);
        assert_eq!(
            decode_limits(&mut i64_limits).unwrap(),
            (
                IndexType::I64,
                Limits {
                    min: 128,
                    max: None
                }
            )
        );

        let mut inverted = Reader::new(&[0x05, 0x02, 0x01]);
        assert_eq!(
            decode_limits(&mut inverted).unwrap().1,
            Limits {
                min: 2,
                max: Some(1)
            }
        );
    }

    #[test]
    fn decodes_memory_table_and_global_types() {
        let mut memory = Reader::new(&[0x00, 0x01]);
        let memory_type = decode_memory_type(&mut memory).unwrap();
        assert_eq!(memory_type.index_type, IndexType::I32);
        assert_eq!(memory_type.limits, Limits { min: 1, max: None });

        let mut table = Reader::new(&[0x70, 0x01, 0x01, 0x02]);
        let table_type = decode_table_type(&mut table).unwrap();
        assert_eq!(table_type.element_type, ReferenceType::FUNC_REF);
        assert_eq!(
            table_type.limits,
            Limits {
                min: 1,
                max: Some(2)
            }
        );

        let mut global = Reader::new(&[0x7f, 0x01]);
        assert_eq!(
            decode_global_type(&mut global).unwrap(),
            GlobalType {
                value_type: ValueType::Number(NumberType::I32),
                mutability: Mutability::Variable,
            }
        );
    }

    #[test]
    fn rejects_unknown_limits_and_mutability_flags() {
        let mut limits = Reader::new(&[0x02]);
        assert!(matches!(
            decode_limits(&mut limits).unwrap_err().kind(),
            DecodeErrorKind::InvalidLimitsFlag { byte: 0x02 }
        ));

        let mut global = Reader::new(&[0x7f, 0x02]);
        assert!(matches!(
            decode_global_type(&mut global).unwrap_err().kind(),
            DecodeErrorKind::InvalidMutability { byte: 0x02 }
        ));
    }

    #[test]
    fn shared_memory_flags_are_opt_in_and_never_apply_to_tables() {
        use wasmd_types::{WasmFeature, WasmFeatures};
        for flag in [0x03, 0x07] {
            let bytes = [flag, 0, 1];
            assert!(matches!(
                decode_memory_type(&mut Reader::new(&bytes))
                    .unwrap_err()
                    .kind(),
                DecodeErrorKind::FeatureDisabled {
                    feature: WasmFeature::SharedMemory
                }
            ));
            let memory = super::decode_memory_type_with_features(
                &mut Reader::new(&bytes),
                WasmFeatures::ALL,
            )
            .unwrap();
            assert!(memory.shared);
            assert_eq!(
                memory.limits,
                Limits {
                    min: 0,
                    max: Some(1)
                }
            );
            assert_eq!(
                memory.index_type,
                if flag == 3 {
                    IndexType::I32
                } else {
                    IndexType::I64
                }
            );
            assert!(decode_table_type(&mut Reader::new(&[0x70, flag, 0, 1])).is_err());
            assert!(
                super::decode_memory_type_with_features(
                    &mut Reader::new(&[flag, 0]),
                    WasmFeatures::ALL
                )
                .is_err()
            );
        }
        for flag in [0x02, 0x06, 0x0b, 0xff] {
            assert!(matches!(
                super::decode_memory_type_with_features(
                    &mut Reader::new(&[flag, 0, 1]),
                    WasmFeatures::ALL
                )
                .unwrap_err()
                .kind(),
                DecodeErrorKind::InvalidLimitsFlag { .. }
            ));
        }
    }
}
