use crate::types::{decode_heap_type, decode_value_type};
use crate::{DecodeError, DecodeErrorKind, DecoderConfig, Reader};
use wasmd_types::{
    BlockType, CatchClause, DataIndex, ElementIndex, FunctionIndex, GlobalIndex, Instruction,
    LabelIndex, LocalIndex, MemoryArgument, MemoryIndex, ReferenceType, Signedness, SimpleOpcode,
    TableIndex, TagIndex, TypeIndex, VectorImmediate, WasmFeature,
};

// Keep a process-wide ceiling above the conservative default so explicitly
// trusted service profiles can load real-world Rust toolchain output while
// still bounding recursive decoder stack use.
const HARD_NESTING_LIMIT: u32 = 4_096;

#[derive(Clone, Copy)]
enum Terminator {
    End,
    Else,
}

pub(crate) fn decode_expression(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<Vec<Instruction>, DecodeError> {
    decode_expression_with_locations(
        reader,
        config,
        &mut crate::locations::LocationRecorder::default(),
    )
}

pub(crate) fn decode_expression_with_locations(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
    locations: &mut crate::locations::LocationRecorder,
) -> Result<Vec<Instruction>, DecodeError> {
    let (instructions, terminator) = decode_sequence(reader, config, 0, false, locations)?;
    match terminator {
        Terminator::End => Ok(instructions),
        Terminator::Else => Err(DecodeError::new(
            reader.offset().saturating_sub(1),
            DecodeErrorKind::UnexpectedElse,
        )),
    }
}

// Opcode dispatch stays centralized so every accepted profile byte is
// auditable against the binary-format table.
#[allow(clippy::too_many_lines)]
fn decode_sequence(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
    depth: u32,
    allow_else: bool,
    locations: &mut crate::locations::LocationRecorder,
) -> Result<(Vec<Instruction>, Terminator), DecodeError> {
    let effective_limit = config.max_nesting_depth.min(HARD_NESTING_LIMIT);
    if depth > effective_limit {
        return Err(DecodeError::new(
            reader.offset(),
            DecodeErrorKind::NestingTooDeep {
                limit: effective_limit,
            },
        ));
    }

    let mut instructions = Vec::new();
    loop {
        let opcode_offset = reader.offset();
        let opcode = reader.read_u8()?;
        if opcode != 0x0b && opcode != 0x05 {
            locations.instruction(opcode_offset);
        }
        match opcode {
            0x0b => return Ok((instructions, Terminator::End)),
            0x05 if allow_else => return Ok((instructions, Terminator::Else)),
            0x05 => {
                return Err(DecodeError::new(
                    opcode_offset,
                    DecodeErrorKind::UnexpectedElse,
                ));
            }
            0x02 => {
                let block_type = decode_block_type(reader, config)?;
                let (body, terminator) =
                    decode_sequence(reader, config, depth + 1, false, locations)?;
                require_end(terminator, reader)?;
                instructions.push(Instruction::Block(block_type, body));
            }
            0x03 => {
                let block_type = decode_block_type(reader, config)?;
                let (body, terminator) =
                    decode_sequence(reader, config, depth + 1, false, locations)?;
                require_end(terminator, reader)?;
                instructions.push(Instruction::Loop(block_type, body));
            }
            0x04 => {
                let block_type = decode_block_type(reader, config)?;
                let (then_instructions, terminator) =
                    decode_sequence(reader, config, depth + 1, true, locations)?;
                let else_instructions = match terminator {
                    Terminator::End => Vec::new(),
                    Terminator::Else => {
                        let (body, end) =
                            decode_sequence(reader, config, depth + 1, false, locations)?;
                        require_end(end, reader)?;
                        body
                    }
                };
                instructions.push(Instruction::If {
                    block_type,
                    then_instructions,
                    else_instructions,
                });
            }
            0x08 => {
                require_feature(config, WasmFeature::Exceptions, opcode_offset)?;
                instructions.push(Instruction::Throw(TagIndex::new(reader.read_u32()?)));
            }
            0x0a => {
                require_feature(config, WasmFeature::Exceptions, opcode_offset)?;
                instructions.push(Instruction::ThrowReference);
            }
            0x0c => instructions.push(Instruction::Branch(LabelIndex::new(reader.read_u32()?))),
            0x0d => instructions.push(Instruction::BranchIf(LabelIndex::new(reader.read_u32()?))),
            0x0e => {
                let count = read_vector_count(reader, config)?;
                let mut targets = Vec::with_capacity(count);
                for _ in 0..count {
                    targets.push(LabelIndex::new(reader.read_u32()?));
                }
                let default = LabelIndex::new(reader.read_u32()?);
                instructions.push(Instruction::BranchTable { targets, default });
            }
            0x10 => instructions.push(Instruction::Call(FunctionIndex::new(reader.read_u32()?))),
            0x14 => {
                require_feature(config, WasmFeature::FunctionReferences, opcode_offset)?;
                instructions.push(Instruction::CallReference(TypeIndex::new(
                    reader.read_u32()?,
                )));
            }
            0x11 => {
                let type_index = TypeIndex::new(reader.read_u32()?);
                instructions.push(Instruction::CallIndirect {
                    type_index,
                    table_index: TableIndex::new(reader.read_u32()?),
                });
            }
            0x12 => {
                require_feature(config, WasmFeature::TailCall, opcode_offset)?;
                instructions.push(Instruction::ReturnCall(FunctionIndex::new(
                    reader.read_u32()?,
                )));
            }
            0x13 => {
                require_feature(config, WasmFeature::TailCall, opcode_offset)?;
                let type_index = TypeIndex::new(reader.read_u32()?);
                instructions.push(Instruction::ReturnCallIndirect {
                    type_index,
                    table_index: TableIndex::new(reader.read_u32()?),
                });
            }
            0x15 => {
                require_feature(config, WasmFeature::TailCall, opcode_offset)?;
                instructions.push(Instruction::ReturnCallReference(TypeIndex::new(
                    reader.read_u32()?,
                )));
            }
            0x1f => {
                require_feature(config, WasmFeature::Exceptions, opcode_offset)?;
                let block_type = decode_block_type(reader, config)?;
                let count = read_vector_count(reader, config)?;
                let mut catches = Vec::with_capacity(count);
                for _ in 0..count {
                    catches.push(decode_catch_clause(reader)?);
                }
                let (body, terminator) =
                    decode_sequence(reader, config, depth + 1, false, locations)?;
                require_end(terminator, reader)?;
                instructions.push(Instruction::TryTable {
                    block_type,
                    catches,
                    body,
                });
            }
            0x20 => instructions.push(Instruction::LocalGet(LocalIndex::new(reader.read_u32()?))),
            0x21 => instructions.push(Instruction::LocalSet(LocalIndex::new(reader.read_u32()?))),
            0x22 => instructions.push(Instruction::LocalTee(LocalIndex::new(reader.read_u32()?))),
            0x23 => {
                instructions.push(Instruction::GlobalGet(GlobalIndex::new(reader.read_u32()?)));
            }
            0x24 => {
                instructions.push(Instruction::GlobalSet(GlobalIndex::new(reader.read_u32()?)));
            }
            0x25 => {
                require_feature(config, WasmFeature::ReferenceTypes, opcode_offset)?;
                instructions.push(Instruction::TableGet(TableIndex::new(reader.read_u32()?)));
            }
            0x26 => {
                require_feature(config, WasmFeature::ReferenceTypes, opcode_offset)?;
                instructions.push(Instruction::TableSet(TableIndex::new(reader.read_u32()?)));
            }
            0x28..=0x3e => {
                instructions.push(Instruction::MemoryAccess {
                    opcode,
                    argument: decode_memory_argument(reader, config)?,
                });
            }
            0x3f => {
                let memory = MemoryIndex::new(reader.read_u32()?);
                if memory.as_u32() != 0 {
                    require_feature(config, WasmFeature::MultiMemory, opcode_offset)?;
                }
                instructions.push(Instruction::MemorySize(memory));
            }
            0x40 => {
                let memory = MemoryIndex::new(reader.read_u32()?);
                if memory.as_u32() != 0 {
                    require_feature(config, WasmFeature::MultiMemory, opcode_offset)?;
                }
                instructions.push(Instruction::MemoryGrow(memory));
            }
            0x41 => instructions.push(Instruction::I32Constant(reader.read_i32()?)),
            0x42 => instructions.push(Instruction::I64Constant(reader.read_i64()?)),
            0x43 => instructions.push(Instruction::F32Constant(reader.read_u32_le()?)),
            0x44 => instructions.push(Instruction::F64Constant(reader.read_u64_le()?)),
            0x1c => {
                require_feature(config, WasmFeature::ReferenceTypes, opcode_offset)?;
                let count = read_vector_count(reader, config)?;
                let mut types = Vec::with_capacity(count);
                for _ in 0..count {
                    types.push(decode_value_type(reader)?);
                }
                instructions.push(Instruction::TypedSelect(types));
            }
            0xd0 => {
                require_feature(config, WasmFeature::ReferenceTypes, opcode_offset)?;
                instructions.push(Instruction::ReferenceNull(decode_heap_type(reader)?));
            }
            0xd1 => {
                require_feature(config, WasmFeature::ReferenceTypes, opcode_offset)?;
                instructions.push(Instruction::ReferenceIsNull);
            }
            0xd2 => {
                require_feature(config, WasmFeature::ReferenceTypes, opcode_offset)?;
                instructions.push(Instruction::ReferenceFunction(FunctionIndex::new(
                    reader.read_u32()?,
                )));
            }
            0xd3 => {
                require_feature(config, WasmFeature::Gc, opcode_offset)?;
                instructions.push(Instruction::ReferenceEqual);
            }
            0xd4 => {
                require_feature(config, WasmFeature::FunctionReferences, opcode_offset)?;
                instructions.push(Instruction::ReferenceAsNonNull);
            }
            0xd5 => {
                require_feature(config, WasmFeature::FunctionReferences, opcode_offset)?;
                instructions.push(Instruction::BranchOnNull(LabelIndex::new(
                    reader.read_u32()?,
                )));
            }
            0xd6 => {
                require_feature(config, WasmFeature::FunctionReferences, opcode_offset)?;
                instructions.push(Instruction::BranchOnNonNull(LabelIndex::new(
                    reader.read_u32()?,
                )));
            }
            0xfb => instructions.push(decode_gc_instruction(reader, opcode_offset, config)?),
            0xfc => instructions.push(decode_prefixed_instruction(reader, opcode_offset, config)?),
            0xfd => instructions.push(decode_vector_instruction(reader, opcode_offset, config)?),
            0xfe => instructions.push(decode_atomic_instruction(reader, opcode_offset, config)?),
            simple => {
                let simple = SimpleOpcode::new(simple).ok_or_else(|| {
                    DecodeError::new(
                        opcode_offset,
                        DecodeErrorKind::InvalidOpcode { opcode: simple },
                    )
                })?;
                if matches!(simple.byte(), 0xc0..=0xc4) {
                    require_feature(config, WasmFeature::SignExtension, opcode_offset)?;
                }
                instructions.push(Instruction::Simple(simple));
            }
        }
    }
}

fn decode_gc_instruction(
    reader: &mut Reader<'_>,
    opcode_offset: usize,
    config: &DecoderConfig,
) -> Result<Instruction, DecodeError> {
    require_feature(config, WasmFeature::Gc, opcode_offset)?;
    let opcode = reader.read_u32()?;
    let type_index = |reader: &mut Reader<'_>| reader.read_u32().map(TypeIndex::new);
    Ok(match opcode {
        0 => Instruction::StructNew(type_index(reader)?),
        1 => Instruction::StructNewDefault(type_index(reader)?),
        2..=4 => Instruction::StructGet {
            type_index: type_index(reader)?,
            field_index: reader.read_u32()?,
            signedness: match opcode {
                3 => Some(Signedness::Signed),
                4 => Some(Signedness::Unsigned),
                _ => None,
            },
        },
        5 => Instruction::StructSet {
            type_index: type_index(reader)?,
            field_index: reader.read_u32()?,
        },
        6 => Instruction::ArrayNew(type_index(reader)?),
        7 => Instruction::ArrayNewDefault(type_index(reader)?),
        8 => Instruction::ArrayNewFixed {
            type_index: type_index(reader)?,
            length: reader.read_u32()?,
        },
        9 => Instruction::ArrayNewData {
            type_index: type_index(reader)?,
            data: DataIndex::new(reader.read_u32()?),
        },
        10 => Instruction::ArrayNewElement {
            type_index: type_index(reader)?,
            element: ElementIndex::new(reader.read_u32()?),
        },
        11..=13 => Instruction::ArrayGet {
            type_index: type_index(reader)?,
            signedness: match opcode {
                12 => Some(Signedness::Signed),
                13 => Some(Signedness::Unsigned),
                _ => None,
            },
        },
        14 => Instruction::ArraySet(type_index(reader)?),
        15 => Instruction::ArrayLength,
        16 => Instruction::ArrayFill(type_index(reader)?),
        17 => Instruction::ArrayCopy {
            destination: type_index(reader)?,
            source: type_index(reader)?,
        },
        18 => Instruction::ArrayInitData {
            type_index: type_index(reader)?,
            data: DataIndex::new(reader.read_u32()?),
        },
        19 => Instruction::ArrayInitElement {
            type_index: type_index(reader)?,
            element: ElementIndex::new(reader.read_u32()?),
        },
        20 | 21 => {
            Instruction::ReferenceTest(ReferenceType::new(opcode == 21, decode_heap_type(reader)?))
        }
        22 | 23 => {
            Instruction::ReferenceCast(ReferenceType::new(opcode == 23, decode_heap_type(reader)?))
        }
        24 | 25 => {
            let flags_offset = reader.offset();
            let flags = reader.read_u8()?;
            if flags > 3 {
                return Err(DecodeError::new(
                    flags_offset,
                    DecodeErrorKind::InvalidReservedByte { byte: flags },
                ));
            }
            Instruction::BranchOnCast {
                label: LabelIndex::new(reader.read_u32()?),
                source: ReferenceType::new(flags & 1 != 0, decode_heap_type(reader)?),
                target: ReferenceType::new(flags & 2 != 0, decode_heap_type(reader)?),
                on_failure: opcode == 25,
            }
        }
        26 => Instruction::AnyConvertExtern,
        27 => Instruction::ExternConvertAny,
        28 => Instruction::ReferenceI31,
        29 => Instruction::I31Get(Signedness::Signed),
        30 => Instruction::I31Get(Signedness::Unsigned),
        _ => {
            return Err(DecodeError::new(
                opcode_offset,
                DecodeErrorKind::InvalidOpcode { opcode: 0xfb },
            ));
        }
    })
}

fn decode_vector_instruction(
    reader: &mut Reader<'_>,
    opcode_offset: usize,
    config: &DecoderConfig,
) -> Result<Instruction, DecodeError> {
    let opcode = reader.read_u32()?;
    if !is_vector_opcode(opcode) {
        return Err(DecodeError::new(
            opcode_offset,
            DecodeErrorKind::InvalidOpcode { opcode: 0xfd },
        ));
    }
    let feature = if opcode >= 0x100 {
        WasmFeature::RelaxedSimd
    } else {
        WasmFeature::Simd
    };
    require_feature(config, feature, opcode_offset)?;
    let immediate = match opcode {
        0x00..=0x0b | 0x5c..=0x5d => {
            VectorImmediate::Memory(decode_vector_memory_argument(reader, config)?)
        }
        0x0c => {
            let bytes: [u8; 16] = reader.read_exact(16)?.try_into().map_err(|_| {
                DecodeError::new(
                    opcode_offset,
                    DecodeErrorKind::InvalidOpcode { opcode: 0xfd },
                )
            })?;
            VectorImmediate::Bytes(bytes)
        }
        0x0d => {
            let lanes: [u8; 16] = reader.read_exact(16)?.try_into().map_err(|_| {
                DecodeError::new(
                    opcode_offset,
                    DecodeErrorKind::InvalidOpcode { opcode: 0xfd },
                )
            })?;
            VectorImmediate::Shuffle(lanes)
        }
        0x15..=0x22 => VectorImmediate::Lane(reader.read_u8()?),
        0x54..=0x5b => VectorImmediate::MemoryLane {
            argument: decode_vector_memory_argument(reader, config)?,
            lane: reader.read_u8()?,
        },
        _ => VectorImmediate::None,
    };
    Ok(Instruction::Vector { opcode, immediate })
}

fn decode_vector_memory_argument(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<MemoryArgument, DecodeError> {
    decode_memory_argument(reader, config)
}

fn decode_atomic_instruction(
    reader: &mut Reader<'_>,
    offset: usize,
    config: &DecoderConfig,
) -> Result<Instruction, DecodeError> {
    let opcode = reader.read_u32()?;
    if opcode <= 2 {
        require_feature(config, WasmFeature::AtomicWaitNotify, offset)?;
        let argument = decode_memory_argument(reader, config)?;
        return Ok(if opcode == 0 {
            Instruction::AtomicNotify(argument)
        } else {
            Instruction::AtomicWait {
                wide: opcode == 2,
                argument,
            }
        });
    }
    require_feature(config, WasmFeature::Atomics, offset)?;
    if opcode == 3 {
        if reader.read_u8()? != 0 {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidOpcode { opcode: 0xfe },
            ));
        }
        return Ok(Instruction::AtomicFence);
    }
    let opcode = wasmd_types::AtomicOpcode::new(opcode)
        .ok_or_else(|| DecodeError::new(offset, DecodeErrorKind::InvalidOpcode { opcode: 0xfe }))?;
    Ok(Instruction::AtomicMemory {
        opcode,
        argument: decode_memory_argument(reader, config)?,
    })
}

fn decode_memory_argument(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<MemoryArgument, DecodeError> {
    let offset = reader.offset();
    let flags = reader.read_u32()?;
    if flags >= 0x80 {
        return Err(DecodeError::new(
            offset,
            DecodeErrorKind::InvalidMemoryArgumentFlags { flags },
        ));
    }
    let memory_index_explicit = flags & 0x40 != 0;
    let memory = if memory_index_explicit {
        require_feature(config, WasmFeature::MultiMemory, offset)?;
        MemoryIndex::new(reader.read_u32()?)
    } else {
        MemoryIndex::new(0)
    };
    Ok(MemoryArgument {
        align: flags & 0x3f,
        offset: reader.read_u64()?,
        memory,
        memory_index_explicit,
    })
}

fn decode_catch_clause(reader: &mut Reader<'_>) -> Result<CatchClause, DecodeError> {
    let offset = reader.offset();
    Ok(match reader.read_u8()? {
        0x00 => CatchClause::Catch {
            tag: TagIndex::new(reader.read_u32()?),
            label: LabelIndex::new(reader.read_u32()?),
        },
        0x01 => CatchClause::CatchRef {
            tag: TagIndex::new(reader.read_u32()?),
            label: LabelIndex::new(reader.read_u32()?),
        },
        0x02 => CatchClause::CatchAll {
            label: LabelIndex::new(reader.read_u32()?),
        },
        0x03 => CatchClause::CatchAllRef {
            label: LabelIndex::new(reader.read_u32()?),
        },
        opcode => {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidOpcode { opcode },
            ));
        }
    })
}

const fn is_vector_opcode(opcode: u32) -> bool {
    matches!(
        opcode,
        0x00..=0x99
            | 0x9b..=0xa1
            | 0xa3..=0xa4
            | 0xa7..=0xae
            | 0xb1
            | 0xb5..=0xba
            | 0xbc..=0xc1
            | 0xc3..=0xc4
            | 0xc7..=0xce
            | 0xd1
            | 0xd5..=0xe1
            | 0xe3..=0xed
            | 0xef..=0x113
    )
}

fn decode_block_type(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<BlockType, DecodeError> {
    let offset = reader.offset();
    let byte = reader.peek_u8()?;
    if byte == 0x40 {
        reader.read_u8()?;
        return Ok(BlockType::Empty);
    }
    if matches!(byte, 0x7b..=0x7f | 0x63 | 0x64 | 0x69..=0x74) {
        return decode_value_type(reader).map(BlockType::Value);
    }
    let value = reader.read_s33()?;
    require_feature(config, WasmFeature::MultiValue, offset)?;
    let index = u32::try_from(value)
        .map_err(|_| DecodeError::new(offset, DecodeErrorKind::InvalidTypeForm { byte }))?;
    Ok(BlockType::Type(TypeIndex::new(index)))
}

fn decode_prefixed_instruction(
    reader: &mut Reader<'_>,
    opcode_offset: usize,
    config: &DecoderConfig,
) -> Result<Instruction, DecodeError> {
    let subopcode = reader.read_u32()?;
    let feature = match subopcode {
        0..=7 => WasmFeature::SaturatingFloatToInt,
        8..=17 => WasmFeature::BulkMemory,
        _ => {
            return Err(DecodeError::new(
                opcode_offset,
                DecodeErrorKind::InvalidOpcode { opcode: 0xfc },
            ));
        }
    };
    require_feature(config, feature, opcode_offset)?;
    let instruction = match subopcode {
        0..=7 => Instruction::TruncateSaturating(u8::try_from(subopcode).unwrap_or(0)),
        8 => Instruction::MemoryInit {
            data: DataIndex::new(reader.read_u32()?),
            memory: MemoryIndex::new(reader.read_u32()?),
        },
        9 => Instruction::DataDrop(DataIndex::new(reader.read_u32()?)),
        10 => Instruction::MemoryCopy {
            destination: MemoryIndex::new(reader.read_u32()?),
            source: MemoryIndex::new(reader.read_u32()?),
        },
        11 => Instruction::MemoryFill(MemoryIndex::new(reader.read_u32()?)),
        12 => Instruction::TableInit {
            element: ElementIndex::new(reader.read_u32()?),
            table: TableIndex::new(reader.read_u32()?),
        },
        13 => Instruction::ElementDrop(ElementIndex::new(reader.read_u32()?)),
        14 => Instruction::TableCopy {
            destination: TableIndex::new(reader.read_u32()?),
            source: TableIndex::new(reader.read_u32()?),
        },
        15 => Instruction::TableGrow(TableIndex::new(reader.read_u32()?)),
        16 => Instruction::TableSize(TableIndex::new(reader.read_u32()?)),
        17 => Instruction::TableFill(TableIndex::new(reader.read_u32()?)),
        _ => unreachable!("prefixed opcode was range-checked"),
    };
    Ok(instruction)
}

fn require_feature(
    config: &DecoderConfig,
    feature: WasmFeature,
    offset: usize,
) -> Result<(), DecodeError> {
    if config.features.contains(feature) {
        Ok(())
    } else {
        Err(DecodeError::new(
            offset,
            DecodeErrorKind::FeatureDisabled { feature },
        ))
    }
}

fn read_vector_count(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<usize, DecodeError> {
    let offset = reader.offset();
    let count = reader.read_u32()?;
    if count > config.max_vector_length {
        return Err(DecodeError::new(
            offset,
            DecodeErrorKind::VectorTooLong {
                count,
                limit: config.max_vector_length,
            },
        ));
    }
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

fn require_end(terminator: Terminator, reader: &Reader<'_>) -> Result<(), DecodeError> {
    match terminator {
        Terminator::End => Ok(()),
        Terminator::Else => Err(DecodeError::new(
            reader.offset().saturating_sub(1),
            DecodeErrorKind::UnexpectedElse,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_expression, is_vector_opcode};
    use crate::{DecodeErrorKind, DecoderConfig, Reader};
    use wasmd_types::{
        BlockType, CatchClause, Instruction, LabelIndex, SimpleOpcode, VectorImmediate,
        WasmFeature, WasmFeatures,
    };

    fn encode_u32(mut value: u32, bytes: &mut Vec<u8>) {
        loop {
            let byte = u8::try_from(value & 0x7f).unwrap();
            value >>= 7;
            bytes.push(if value == 0 { byte } else { byte | 0x80 });
            if value == 0 {
                break;
            }
        }
    }

    #[test]
    fn atomic_fence_reserved_byte_prefix_and_memargs_are_strict() {
        let config = DecoderConfig {
            features: WasmFeatures::ALL,
            ..DecoderConfig::default()
        };
        assert_eq!(
            decode_expression(&mut Reader::new(&[0xfe, 3, 0, 0x0b]), &config).unwrap(),
            vec![Instruction::AtomicFence]
        );
        for bytes in [
            vec![0xfe],
            vec![0xfe, 3],
            vec![0xfe, 3, 1, 0x0b],
            vec![0xfe, 3, 0x80, 0, 0x0b],
            vec![0xfe, 0x4f, 0x0b],
            vec![0xfe, 0x10, 2],
            vec![0xfe, 0x10, 0x80, 1, 0, 0x0b],
            vec![0xfe, 0, 2],
            vec![0xfe, 1, 2],
            vec![0xfe, 2, 3],
        ] {
            assert!(
                decode_expression(&mut Reader::new(&bytes), &config).is_err(),
                "{bytes:?}"
            );
        }
        let restricted = DecoderConfig {
            features: WasmFeatures::EMPTY.with(WasmFeature::Atomics),
            ..config
        };
        let bytes = [0xfe, 0x10, 0x42, 0, 0, 0x0b];
        assert!(matches!(
            decode_expression(&mut Reader::new(&bytes), &restricted)
                .unwrap_err()
                .kind(),
            DecodeErrorKind::FeatureDisabled {
                feature: WasmFeature::MultiMemory
            }
        ));
        assert!(decode_expression(&mut Reader::new(&bytes), &config).is_ok());
    }

    #[test]
    fn wait_notify_prefix_memargs_and_independent_feature_are_strict() {
        let config = DecoderConfig {
            features: WasmFeatures::ALL,
            ..DecoderConfig::default()
        };
        for opcode in 0..=2 {
            let align = if opcode == 2 { 3 } else { 2 };
            let bytes = [0xfe, opcode, align, 0, 0x0b];
            let instructions = decode_expression(&mut Reader::new(&bytes), &config).unwrap();
            assert!(matches!(
                instructions[0],
                Instruction::AtomicNotify(_) | Instruction::AtomicWait { .. }
            ));
            let restricted = DecoderConfig {
                features: config.features.without(WasmFeature::AtomicWaitNotify),
                ..config
            };
            assert!(matches!(
                decode_expression(&mut Reader::new(&bytes), &restricted)
                    .unwrap_err()
                    .kind(),
                DecodeErrorKind::FeatureDisabled {
                    feature: WasmFeature::AtomicWaitNotify
                }
            ));
            let bytes = [0xfe, opcode, align | 0x40, 0, 0, 0x0b];
            assert!(decode_expression(&mut Reader::new(&bytes), &config).is_ok());
            let restricted = DecoderConfig {
                features: config.features.without(WasmFeature::MultiMemory),
                ..config
            };
            assert!(matches!(
                decode_expression(&mut Reader::new(&bytes), &restricted)
                    .unwrap_err()
                    .kind(),
                DecodeErrorKind::FeatureDisabled {
                    feature: WasmFeature::MultiMemory
                }
            ));
            assert!(
                decode_expression(&mut Reader::new(&[0xfe, opcode, 0x80, 1, 0, 0x0b]), &config)
                    .is_err()
            );
        }
    }

    #[test]
    fn decodes_nested_control_and_numeric_instructions() {
        let bytes = [
            0x02, 0x40, // block
            0x41, 0x7f, // i32.const -1
            0x04, 0x40, // if
            0x01, // nop
            0x05, // else
            0x0c, 0x00, // br 0
            0x0b, // end if
            0x0b, // end block
            0x0b, // end expression
        ];
        let mut reader = Reader::new(&bytes);
        let expression = decode_expression(&mut reader, &DecoderConfig::default()).unwrap();
        assert!(reader.is_empty());
        assert_eq!(expression.len(), 1);
        let Instruction::Block(BlockType::Empty, block) = &expression[0] else {
            panic!("expected block")
        };
        assert_eq!(block[0], Instruction::I32Constant(-1));
        let Instruction::If {
            then_instructions,
            else_instructions,
            ..
        } = &block[1]
        else {
            panic!("expected if")
        };
        assert_eq!(
            then_instructions,
            &[Instruction::Simple(SimpleOpcode::new(0x01).unwrap())]
        );
        assert_eq!(
            else_instructions,
            &[Instruction::Branch(LabelIndex::new(0))]
        );
    }

    #[test]
    fn rejects_unknown_opcodes_and_else() {
        let config = DecoderConfig::default();
        for (bytes, expected) in [
            (
                &[0xfc, 0x12, 0x0b][..],
                DecodeErrorKind::InvalidOpcode { opcode: 0xfc },
            ),
            (
                &[0xc5, 0x0b][..],
                DecodeErrorKind::InvalidOpcode { opcode: 0xc5 },
            ),
            (&[0x05][..], DecodeErrorKind::UnexpectedElse),
        ] {
            let mut reader = Reader::new(bytes);
            assert_eq!(
                decode_expression(&mut reader, &config).unwrap_err().kind(),
                &expected
            );
        }
    }

    #[test]
    fn disabled_instruction_features_report_the_opcode_offset() {
        let mut simd = vec![0xfd, 0x0c];
        simd.extend([0; 16]);
        simd.push(0x0b);
        let cases = [
            (WasmFeature::SignExtension, vec![0xc0, 0x0b]),
            (WasmFeature::SaturatingFloatToInt, vec![0xfc, 0x00, 0x0b]),
            (WasmFeature::BulkMemory, vec![0xfc, 0x09, 0x00, 0x0b]),
            (WasmFeature::MultiValue, vec![0x02, 0x00, 0x0b, 0x0b]),
            (WasmFeature::ReferenceTypes, vec![0xd1, 0x0b]),
            (WasmFeature::Simd, simd),
            (WasmFeature::RelaxedSimd, vec![0xfd, 0x80, 0x02, 0x0b]),
            (WasmFeature::MultiMemory, vec![0x3f, 0x01, 0x0b]),
            (WasmFeature::TailCall, vec![0x12, 0x00, 0x0b]),
            (WasmFeature::Exceptions, vec![0x0a, 0x0b]),
            (WasmFeature::FunctionReferences, vec![0x14, 0x00, 0x0b]),
            (WasmFeature::Gc, vec![0xfb, 0x00, 0x00, 0x0b]),
        ];
        for (feature, bytes) in cases {
            let config = DecoderConfig {
                features: WasmFeatures::CORE_3.without(feature),
                ..DecoderConfig::default()
            };
            let mut reader = Reader::new(&bytes);
            let error = decode_expression(&mut reader, &config).unwrap_err();
            let expected_offset = usize::from(feature == WasmFeature::MultiValue);
            assert_eq!(
                error.offset(),
                expected_offset,
                "feature {}",
                feature.as_str()
            );
            assert_eq!(
                error.kind(),
                &DecodeErrorKind::FeatureDisabled { feature },
                "feature {}",
                feature.as_str()
            );
        }
    }

    #[test]
    fn enforces_vector_and_nesting_limits() {
        let mut branch_table = Reader::new(&[0x0e, 0x02, 0x00, 0x00, 0x00, 0x0b]);
        let config = DecoderConfig {
            max_vector_length: 1,
            ..DecoderConfig::default()
        };
        assert!(matches!(
            decode_expression(&mut branch_table, &config)
                .unwrap_err()
                .kind(),
            DecodeErrorKind::VectorTooLong { count: 2, limit: 1 }
        ));

        let mut nested = Reader::new(&[0x02, 0x40, 0x02, 0x40, 0x0b, 0x0b, 0x0b]);
        let config = DecoderConfig {
            max_nesting_depth: 1,
            ..DecoderConfig::default()
        };
        assert!(matches!(
            decode_expression(&mut nested, &config).unwrap_err().kind(),
            DecodeErrorKind::NestingTooDeep { limit: 1 }
        ));
    }

    #[test]
    fn accepts_every_core_one_simple_opcode() {
        let config = DecoderConfig::default();
        for opcode in [0x00, 0x01, 0x0f, 0x1a, 0x1b]
            .into_iter()
            .chain(0x45..=0xbf)
        {
            let bytes = [opcode, 0x0b];
            let mut reader = Reader::new(&bytes);
            let expression = decode_expression(&mut reader, &config).unwrap();
            assert_eq!(
                expression,
                [Instruction::Simple(SimpleOpcode::new(opcode).unwrap())]
            );
        }
    }

    #[test]
    fn decodes_m4_reference_bulk_and_multi_value_instructions() {
        let bytes = [
            0x02, 0x00, 0x0b, // block type index 0
            0x1c, 0x01, 0x70, // select (result funcref)
            0xd0, 0x70, // ref.null func
            0xd1, // ref.is_null
            0xd2, 0x03, // ref.func 3
            0xfc, 0x08, 0x02, 0x00, // memory.init data 2 memory 0
            0xfc, 0x0e, 0x01, 0x00, // table.copy 1 0
            0xc0, // i32.extend8_s
            0x0b,
        ];
        let mut reader = Reader::new(&bytes);
        let expression = decode_expression(&mut reader, &DecoderConfig::default()).unwrap();
        assert!(matches!(
            expression[0],
            Instruction::Block(BlockType::Type(_), _)
        ));
        assert!(matches!(expression[1], Instruction::TypedSelect(_)));
        assert!(matches!(expression[2], Instruction::ReferenceNull(_)));
        assert!(matches!(expression[5], Instruction::MemoryInit { .. }));
        assert!(matches!(expression[6], Instruction::TableCopy { .. }));
        assert_eq!(
            expression[7],
            Instruction::Simple(SimpleOpcode::new(0xc0).unwrap())
        );
    }

    #[test]
    fn decodes_every_simd_and_relaxed_simd_opcode() {
        for opcode in (0..=0x113).filter(|opcode| is_vector_opcode(*opcode)) {
            let mut bytes = vec![0xfd];
            encode_u32(opcode, &mut bytes);
            match opcode {
                0x00..=0x0b | 0x5c..=0x5d => bytes.extend([0, 0]),
                0x0c | 0x0d => bytes.extend([0; 16]),
                0x15..=0x22 => bytes.push(0),
                0x54..=0x5b => bytes.extend([0, 0, 0]),
                _ => {}
            }
            bytes.push(0x0b);
            let mut reader = Reader::new(&bytes);
            let expression = decode_expression(&mut reader, &DecoderConfig::default()).unwrap();
            assert!(reader.is_empty(), "opcode 0x{opcode:x}");
            let Instruction::Vector {
                opcode: decoded,
                immediate,
            } = &expression[0]
            else {
                panic!("opcode 0x{opcode:x} did not decode as SIMD")
            };
            assert_eq!(*decoded, opcode);
            assert!(
                !matches!(immediate, VectorImmediate::None)
                    || !matches!(opcode, 0x00..=0x0d | 0x15..=0x22 | 0x54..=0x5d),
                "opcode 0x{opcode:x} lost its immediate"
            );
        }
    }

    #[test]
    fn rejects_reserved_simd_opcodes() {
        for opcode in 0..=0x113 {
            if is_vector_opcode(opcode) {
                continue;
            }
            let mut bytes = vec![0xfd];
            encode_u32(opcode, &mut bytes);
            bytes.push(0x0b);
            let mut reader = Reader::new(&bytes);
            assert!(matches!(
                decode_expression(&mut reader, &DecoderConfig::default())
                    .unwrap_err()
                    .kind(),
                DecodeErrorKind::InvalidOpcode { opcode: 0xfd }
            ));
        }
    }

    #[test]
    fn decodes_m6_tail_exception_and_multi_memory_instructions() {
        let bytes = [
            0x08, 0x00, // throw tag 0
            0x0a, // throw_ref
            0x12, 0x01, // return_call 1
            0x13, 0x02, 0x03, // return_call_indirect type 2 table 3
            0x15, 0x04, // return_call_ref type 4
            0x1f, 0x40, // try_table [] -> []
            0x02, // two catches
            0x00, 0x00, 0x00, // catch tag 0 label 0
            0x02, 0x00, // catch_all label 0
            0x01, 0x0b, // nop; end try_table
            0x28, 0x40, 0x02, 0xac, 0x02, // i32.load memory 2 offset 300
            0x0b,
        ];
        let mut reader = Reader::new(&bytes);
        let expression = decode_expression(&mut reader, &DecoderConfig::default()).unwrap();
        assert!(matches!(expression[0], Instruction::Throw(_)));
        assert!(matches!(expression[1], Instruction::ThrowReference));
        assert!(matches!(expression[2], Instruction::ReturnCall(_)));
        assert!(matches!(
            expression[3],
            Instruction::ReturnCallIndirect { .. }
        ));
        assert!(matches!(expression[4], Instruction::ReturnCallReference(_)));
        let Instruction::TryTable { catches, body, .. } = &expression[5] else {
            panic!("expected try_table")
        };
        assert_eq!(catches.len(), 2);
        assert!(matches!(catches[0], CatchClause::Catch { .. }));
        assert_eq!(
            body,
            &[Instruction::Simple(SimpleOpcode::new(0x01).unwrap())]
        );
        let Instruction::MemoryAccess { argument, .. } = expression[6] else {
            panic!("expected memory access")
        };
        assert_eq!(argument.memory.as_u32(), 2);
        assert_eq!(argument.offset, 300);
        assert!(argument.memory_index_explicit);
    }

    #[test]
    fn decodes_m7_function_reference_and_gc_instructions() {
        let bytes = [
            0x14, 0x00, 0xd3, 0xd4, 0xd5, 0x00, 0xd6, 0x01, 0xfb, 0x00, 0x01, // struct.new 1
            0xfb, 0x02, 0x01, 0x02, // struct.get 1 2
            0xfb, 0x08, 0x02, 0x03, // array.new_fixed 2 3
            0xfb, 0x14, 0x6b, // ref.test struct
            0xfb, 0x17, 0x00, // ref.cast null none
            0xfb, 0x1c, // ref.i31
            0xfb, 0x1d, // i31.get_s
            0x0b,
        ];
        let mut reader = Reader::new(&bytes);
        let expression = decode_expression(&mut reader, &DecoderConfig::default()).unwrap();
        assert!(matches!(expression[0], Instruction::CallReference(_)));
        assert!(matches!(expression[1], Instruction::ReferenceEqual));
        assert!(matches!(expression[5], Instruction::StructNew(_)));
        assert!(matches!(
            expression[7],
            Instruction::ArrayNewFixed { length: 3, .. }
        ));
        assert!(matches!(expression[8], Instruction::ReferenceTest(_)));
        assert!(matches!(expression[10], Instruction::ReferenceI31));
    }
}
