use crate::instruction::{decode_expression, decode_expression_with_locations};
use crate::locations::LocationRecorder;
use crate::types::{
    decode_global_type, decode_memory_type_with_features, decode_reference_type, decode_table_type,
    decode_value_type,
};
use crate::{
    DecodeError, DecodeErrorKind, DecoderConfig, ModuleDecoder, Reader, Section, SectionId,
};
use wasmd_types::{
    CompositeType, CustomSection, DataMode, DataSegment, ElementMode, ElementSegment, Export,
    ExportDescription, FieldType, Function, FunctionIndex, FunctionType, Global, GlobalIndex,
    Import, ImportDescription, Instruction, LocalDeclaration, MemoryIndex, MemoryType, Module,
    RecursiveTypeGroup, ReferenceType, StorageType, SubType, TableIndex, TableType, Tag, TagIndex,
    TypeIndex, ValueType,
};

type DecodedTables = (Vec<TableType>, Vec<Option<Vec<Instruction>>>);

struct FunctionBody {
    locals: Vec<LocalDeclaration>,
    body: Vec<wasmd_types::Instruction>,
}

/// Decodes an owned module through the M7 feature set using default limits.
///
/// # Errors
///
/// Returns a structured binary error when the module envelope, a section,
/// value, instruction, UTF-8 name, or declared length is malformed.
pub fn decode_module(bytes: &[u8]) -> Result<Module, DecodeError> {
    decode_module_with_config(bytes, DecoderConfig::default())
}

/// Decodes an owned module through the M7 feature set with explicit limits.
///
/// # Errors
///
/// Returns a structured binary error when the module is malformed or exceeds a
/// configured decoder limit.
pub fn decode_module_with_config(
    bytes: &[u8],
    config: DecoderConfig,
) -> Result<Module, DecodeError> {
    decode_module_recording(bytes, config, &mut LocationRecorder::default())
}

/// Decodes executable Core syntax and independently collects bounded byte positions.
/// Location-budget failure returns `Ok((module, Err(diagnostic)))`, not a Core error.
///
/// # Errors
/// Returns the same binary errors as [`decode_module_with_config`].
pub fn decode_module_with_locations(
    bytes: &[u8],
    config: DecoderConfig,
    locations: crate::ExecutionLocationConfig,
) -> Result<
    (
        Module,
        Result<crate::ExecutionLocations, crate::ExecutionLocationError>,
    ),
    DecodeError,
> {
    let mut recorder = LocationRecorder::new(locations);
    let module = decode_module_recording(bytes, config, &mut recorder)?;
    let imports = module
        .imports
        .iter()
        .filter(|import| matches!(import.description, ImportDescription::Function(_)))
        .count();
    Ok((module, recorder.finish(imports)))
}

fn decode_module_recording(
    bytes: &[u8],
    config: DecoderConfig,
    locations: &mut LocationRecorder,
) -> Result<Module, DecodeError> {
    let mut decoder = ModuleDecoder::with_config(bytes, config)?;
    let mut module = Module::default();
    let mut function_types = Vec::new();
    let mut function_bodies = Vec::new();

    while let Some(section) = decoder.next_section()? {
        match section.id {
            SectionId::Custom => module
                .custom_sections
                .push(decode_custom_section(section, &config)?),
            SectionId::Type => {
                let (types, groups) = decode_type_section(section, &config)?;
                module.types = types;
                module.recursive_type_groups = groups;
            }
            SectionId::Import => module.imports = decode_import_section(section, &config)?,
            SectionId::Function => {
                function_types = decode_function_section(section, &config)?;
            }
            SectionId::Table => {
                let (tables, initializers) = decode_table_section(section, &config)?;
                module.tables = tables;
                module.table_initializers = initializers;
            }
            SectionId::Memory => module.memories = decode_memory_section(section, &config)?,
            SectionId::Global => module.globals = decode_global_section(section, &config)?,
            SectionId::Export => module.exports = decode_export_section(section, &config)?,
            SectionId::Start => module.start = Some(decode_start_section(section)?),
            SectionId::Element => module.elements = decode_element_section(section, &config)?,
            SectionId::Code => function_bodies = decode_code_section(section, &config, locations)?,
            SectionId::Data => module.data = decode_data_section(section, &config)?,
            SectionId::DataCount => module.data_count = Some(decode_data_count_section(section)?),
            SectionId::Tag => module.tags = decode_tag_section(section, &config)?,
        }
    }

    if function_types.len() != function_bodies.len() {
        return Err(DecodeError::new(
            bytes.len(),
            DecodeErrorKind::FunctionCodeLengthMismatch {
                functions: function_types.len(),
                bodies: function_bodies.len(),
            },
        ));
    }
    module.functions = function_types
        .into_iter()
        .zip(function_bodies)
        .map(|(type_index, body)| Function {
            type_index,
            locals: body.locals,
            body: body.body,
        })
        .collect();
    if module
        .data_count
        .is_some_and(|count| usize::try_from(count).ok() != Some(module.data.len()))
    {
        return Err(DecodeError::new(
            bytes.len(),
            DecodeErrorKind::DataCountMismatch {
                declared: module.data_count.unwrap_or(0),
                actual: module.data.len(),
            },
        ));
    }
    if module.data_count.is_none()
        && module
            .functions
            .iter()
            .any(|function| uses_data_index(&function.body))
    {
        return Err(DecodeError::new(
            bytes.len(),
            DecodeErrorKind::MissingDataCount,
        ));
    }
    Ok(module)
}

fn decode_custom_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<CustomSection, DecodeError> {
    let mut reader = section_reader(section);
    let name = decode_name(&mut reader, config)?;
    let data = reader.read_exact(reader.remaining())?.to_vec();
    Ok(CustomSection { name, data })
}

fn decode_type_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<(Vec<SubType>, Vec<RecursiveTypeGroup>), DecodeError> {
    let mut reader = section_reader(section);
    let group_count = reader.read_u32()?;
    if group_count > config.max_vector_length {
        return Err(DecodeError::new(
            reader.offset(),
            DecodeErrorKind::VectorTooLong {
                count: group_count,
                limit: config.max_vector_length,
            },
        ));
    }
    let mut types = Vec::new();
    let mut groups = Vec::new();
    for _ in 0..group_count {
        let start = u32::try_from(types.len()).unwrap_or(u32::MAX);
        let group = if reader.peek_u8()? == 0x4e {
            reader.read_u8()?;
            decode_vector(&mut reader, config, decode_sub_type)?
        } else {
            vec![decode_sub_type(&mut reader, config)?]
        };
        let len = u32::try_from(group.len()).unwrap_or(u32::MAX);
        types.extend(group);
        groups.push(RecursiveTypeGroup {
            start: TypeIndex::new(start),
            len,
        });
    }
    finish(&reader)?;
    Ok((types, groups))
}

fn decode_sub_type(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<SubType, DecodeError> {
    let (final_type, supertypes) = match reader.peek_u8()? {
        0x4f | 0x50 => {
            let final_type = reader.read_u8()? == 0x4f;
            let supertypes = decode_vector(reader, config, |reader, _| {
                Ok(TypeIndex::new(reader.read_u32()?))
            })?;
            (final_type, supertypes)
        }
        _ => (true, Vec::new()),
    };
    Ok(SubType {
        final_type,
        supertypes,
        composite_type: decode_composite_type(reader, config)?,
    })
}

fn decode_composite_type(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<CompositeType, DecodeError> {
    let offset = reader.offset();
    Ok(match reader.read_u8()? {
        0x60 => CompositeType::Function(FunctionType {
            parameters: decode_value_type_vector(reader, config)?,
            results: decode_value_type_vector(reader, config)?,
        }),
        0x5f => CompositeType::Struct(decode_vector(reader, config, decode_field_type)?),
        0x5e => CompositeType::Array(decode_field_type(reader, config)?),
        byte => {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidTypeForm { byte },
            ));
        }
    })
}

fn decode_field_type(
    reader: &mut Reader<'_>,
    _config: &DecoderConfig,
) -> Result<FieldType, DecodeError> {
    let storage_type = match reader.peek_u8()? {
        0x78 => {
            reader.read_u8()?;
            StorageType::I8
        }
        0x77 => {
            reader.read_u8()?;
            StorageType::I16
        }
        _ => StorageType::Value(decode_value_type(reader)?),
    };
    let offset = reader.offset();
    let mutable = match reader.read_u8()? {
        0 => false,
        1 => true,
        byte => {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidMutability { byte },
            ));
        }
    };
    Ok(FieldType {
        storage_type,
        mutable,
    })
}

fn decode_import_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<Import>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        let module = decode_name(reader, config)?;
        let name = decode_name(reader, config)?;
        let kind_offset = reader.offset();
        let kind = reader.read_u8()?;
        let description = match kind {
            0x00 => ImportDescription::Function(TypeIndex::new(reader.read_u32()?)),
            0x01 => ImportDescription::Table(decode_table_type(reader)?),
            0x02 => ImportDescription::Memory(decode_memory_type_with_features(
                reader,
                config.features,
            )?),
            0x03 => ImportDescription::Global(decode_global_type(reader)?),
            0x04 => {
                let tag_offset = reader.offset();
                if reader.read_u8()? != 0 {
                    return Err(DecodeError::new(
                        tag_offset,
                        DecodeErrorKind::InvalidTypeForm { byte: 0x04 },
                    ));
                }
                ImportDescription::Tag(TypeIndex::new(reader.read_u32()?))
            }
            byte => {
                return Err(DecodeError::new(
                    kind_offset,
                    DecodeErrorKind::InvalidExternalKind { byte },
                ));
            }
        };
        Ok(Import {
            module,
            name,
            description,
        })
    })
}

fn decode_function_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<TypeIndex>, DecodeError> {
    decode_section_vector(section, config, |reader, _| {
        Ok(TypeIndex::new(reader.read_u32()?))
    })
}

fn decode_table_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<DecodedTables, DecodeError> {
    let entries = decode_section_vector(section, config, |reader, config| {
        let has_initializer = if reader.peek_u8()? == 0x40 {
            reader.read_u8()?;
            let offset = reader.offset();
            if reader.read_u8()? != 0 {
                return Err(DecodeError::new(
                    offset,
                    DecodeErrorKind::InvalidTypeForm { byte: 0x40 },
                ));
            }
            true
        } else {
            false
        };
        let table = decode_table_type(reader)?;
        let initializer = if has_initializer {
            Some(decode_expression(reader, config)?)
        } else {
            None
        };
        Ok((table, initializer))
    })?;
    Ok(entries.into_iter().unzip())
}

fn decode_memory_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<MemoryType>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        decode_memory_type_with_features(reader, config.features)
    })
}

fn decode_tag_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<Tag>, DecodeError> {
    decode_section_vector(section, config, |reader, _| {
        let offset = reader.offset();
        let attribute = reader.read_u8()?;
        if attribute != 0 {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::InvalidTypeForm { byte: attribute },
            ));
        }
        Ok(Tag {
            type_index: TypeIndex::new(reader.read_u32()?),
        })
    })
}

fn decode_global_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<Global>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        Ok(Global {
            global_type: decode_global_type(reader)?,
            initializer: decode_expression(reader, config)?,
        })
    })
}

fn decode_export_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<Export>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        let name = decode_name(reader, config)?;
        let offset = reader.offset();
        let kind = reader.read_u8()?;
        let index = reader.read_u32()?;
        let description = match kind {
            0x00 => ExportDescription::Function(FunctionIndex::new(index)),
            0x01 => ExportDescription::Table(TableIndex::new(index)),
            0x02 => ExportDescription::Memory(MemoryIndex::new(index)),
            0x03 => ExportDescription::Global(GlobalIndex::new(index)),
            0x04 => ExportDescription::Tag(TagIndex::new(index)),
            byte => {
                return Err(DecodeError::new(
                    offset,
                    DecodeErrorKind::InvalidExternalKind { byte },
                ));
            }
        };
        Ok(Export { name, description })
    })
}

fn decode_start_section(section: Section<'_>) -> Result<FunctionIndex, DecodeError> {
    let mut reader = section_reader(section);
    let function = FunctionIndex::new(reader.read_u32()?);
    finish(&reader)?;
    Ok(function)
}

fn decode_element_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<ElementSegment>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        let offset = reader.offset();
        let flags = reader.read_u32()?;
        if flags > 7 {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::UnsupportedSegmentForm { flags },
            ));
        }
        let mode = match flags {
            0 | 4 => ElementMode::Active {
                table: TableIndex::new(0),
                offset: decode_expression(reader, config)?,
            },
            1 | 5 => ElementMode::Passive,
            2 | 6 => ElementMode::Active {
                table: TableIndex::new(reader.read_u32()?),
                offset: decode_expression(reader, config)?,
            },
            _ => ElementMode::Declarative,
        };
        let uses_expressions = flags & 4 != 0;
        let reference_type = if uses_expressions {
            if flags == 4 {
                ReferenceType::FUNC_REF
            } else {
                decode_reference_type(reader)?
            }
        } else if flags != 0 {
            require_element_kind(reader)?;
            ReferenceType::FUNC_REF
        } else {
            ReferenceType::FUNC_REF
        };
        let initializers = if uses_expressions {
            decode_vector(reader, config, |reader, config| {
                decode_expression(reader, config)
            })?
        } else {
            decode_vector(reader, config, |reader, _| {
                Ok(vec![Instruction::ReferenceFunction(FunctionIndex::new(
                    reader.read_u32()?,
                ))])
            })?
        };
        Ok(ElementSegment {
            reference_type,
            initializers,
            legacy_function_indices: !uses_expressions,
            mode,
        })
    })
}

fn decode_code_section(
    section: Section<'_>,
    config: &DecoderConfig,
    locations: &mut LocationRecorder,
) -> Result<Vec<FunctionBody>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        let size_offset = reader.offset();
        let size = reader.read_u32()?;
        if size > config.max_function_body_size {
            return Err(DecodeError::new(
                size_offset,
                DecodeErrorKind::FunctionBodyTooLarge {
                    size,
                    limit: config.max_function_body_size,
                },
            ));
        }
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let mut body_reader = reader.read_sub_reader(size)?;
        locations.start_function(body_reader.offset());
        let locals = decode_vector(&mut body_reader, config, |reader, _| {
            Ok(LocalDeclaration {
                count: reader.read_u32()?,
                value_type: decode_value_type(reader)?,
            })
        })?;
        let local_count = locals
            .iter()
            .try_fold(0_u64, |total, local| {
                total.checked_add(u64::from(local.count))
            })
            .unwrap_or(u64::MAX);
        if local_count > u64::from(config.max_locals) {
            return Err(DecodeError::new(
                body_reader.offset(),
                DecodeErrorKind::TooManyLocals {
                    count: local_count,
                    limit: config.max_locals,
                },
            ));
        }
        let body = decode_expression_with_locations(&mut body_reader, config, locations)?;
        finish(&body_reader)?;
        locations.end_function(body_reader.offset());
        Ok(FunctionBody { locals, body })
    })
}

fn decode_data_section(
    section: Section<'_>,
    config: &DecoderConfig,
) -> Result<Vec<DataSegment>, DecodeError> {
    decode_section_vector(section, config, |reader, config| {
        let offset = reader.offset();
        let flags = reader.read_u32()?;
        let mode = match flags {
            0 => DataMode::Active {
                memory: MemoryIndex::new(0),
                offset: decode_expression(reader, config)?,
            },
            1 => DataMode::Passive,
            2 => DataMode::Active {
                memory: MemoryIndex::new(reader.read_u32()?),
                offset: decode_expression(reader, config)?,
            },
            _ => {
                return Err(DecodeError::new(
                    offset,
                    DecodeErrorKind::UnsupportedSegmentForm { flags },
                ));
            }
        };
        let length_offset = reader.offset();
        let length = reader.read_u32()?;
        if length > config.max_vector_length {
            return Err(DecodeError::new(
                length_offset,
                DecodeErrorKind::VectorTooLong {
                    count: length,
                    limit: config.max_vector_length,
                },
            ));
        }
        let bytes = reader
            .read_exact(usize::try_from(length).unwrap_or(usize::MAX))?
            .to_vec();
        Ok(DataSegment { bytes, mode })
    })
}

fn decode_data_count_section(section: Section<'_>) -> Result<u32, DecodeError> {
    let mut reader = section_reader(section);
    let count = reader.read_u32()?;
    finish(&reader)?;
    Ok(count)
}

fn decode_value_type_vector(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
) -> Result<Vec<ValueType>, DecodeError> {
    decode_vector(reader, config, |reader, _| decode_value_type(reader))
}

fn require_element_kind(reader: &mut Reader<'_>) -> Result<(), DecodeError> {
    let offset = reader.offset();
    let byte = reader.read_u8()?;
    if byte == 0 {
        Ok(())
    } else {
        Err(DecodeError::new(
            offset,
            DecodeErrorKind::InvalidTypeForm { byte },
        ))
    }
}

fn uses_data_index(instructions: &[Instruction]) -> bool {
    instructions.iter().any(|instruction| match instruction {
        Instruction::MemoryInit { .. }
        | Instruction::DataDrop(_)
        | Instruction::ArrayNewData { .. }
        | Instruction::ArrayInitData { .. } => true,
        Instruction::Block(_, body)
        | Instruction::Loop(_, body)
        | Instruction::TryTable { body, .. } => uses_data_index(body),
        Instruction::If {
            then_instructions,
            else_instructions,
            ..
        } => uses_data_index(then_instructions) || uses_data_index(else_instructions),
        _ => false,
    })
}

fn decode_name(reader: &mut Reader<'_>, config: &DecoderConfig) -> Result<String, DecodeError> {
    let offset = reader.offset();
    let length = reader.read_u32()?;
    if length > config.max_name_size {
        return Err(DecodeError::new(
            offset,
            DecodeErrorKind::NameTooLong {
                length,
                limit: config.max_name_size,
            },
        ));
    }
    let bytes = reader.read_exact(usize::try_from(length).unwrap_or(usize::MAX))?;
    let name = core::str::from_utf8(bytes)
        .map_err(|_| DecodeError::new(offset, DecodeErrorKind::InvalidUtf8))?;
    Ok(name.to_owned())
}

fn decode_section_vector<T>(
    section: Section<'_>,
    config: &DecoderConfig,
    decode: impl FnMut(&mut Reader<'_>, &DecoderConfig) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let mut reader = section_reader(section);
    let values = decode_vector(&mut reader, config, decode)?;
    finish(&reader)?;
    Ok(values)
}

fn decode_vector<T>(
    reader: &mut Reader<'_>,
    config: &DecoderConfig,
    mut decode: impl FnMut(&mut Reader<'_>, &DecoderConfig) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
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
    let capacity = usize::try_from(count).unwrap_or(usize::MAX);
    let mut values = Vec::with_capacity(capacity);
    for _ in 0..count {
        values.push(decode(reader, config)?);
    }
    Ok(values)
}

fn section_reader(section: Section<'_>) -> Reader<'_> {
    Reader::with_offset(section.payload, section.payload_offset)
}

fn finish(reader: &Reader<'_>) -> Result<(), DecodeError> {
    if reader.is_empty() {
        Ok(())
    } else {
        Err(DecodeError::new(
            reader.offset(),
            DecodeErrorKind::TrailingBytes {
                remaining: reader.remaining(),
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_module, decode_module_with_config};
    use crate::{DecodeErrorKind, DecoderConfig};
    use wasmd_types::{
        DataMode, ExportDescription, Instruction, NumberType, ValueType, WasmFeatures,
    };

    #[test]
    fn decodes_a_complete_mvp_module() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 6, 1, 0x60, 1, 0x7f, 1, 0x7f, // type: (i32) -> i32
            3, 2, 1, 0, // function: type 0
            5, 3, 1, 0, 1, // memory: min 1
            7, 12, 2, 2, b'i', b'd', 0, 0, 3, b'm', b'e', b'm', 2, 0, // exports
            10, 8, 1, 6, 1, 1, 0x7f, 0x20, 0, 0x0b, // code
        ];
        let module = decode_module(&bytes).unwrap();
        assert_eq!(module.types.len(), 1);
        assert_eq!(
            module.types[0].as_function().unwrap().parameters,
            [ValueType::Number(NumberType::I32)]
        );
        assert_eq!(module.functions.len(), 1);
        assert_eq!(module.functions[0].locals[0].count, 1);
        assert_eq!(
            module.functions[0].body,
            [Instruction::LocalGet(0_u32.into())]
        );
        assert_eq!(module.memories.len(), 1);
        assert_eq!(
            module.exports[0].description,
            ExportDescription::Function(0_u32.into())
        );
    }

    #[test]
    fn decodes_custom_global_element_and_data_sections() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            0, 4, 1, b'x', 1, 2, // custom x
            4, 4, 1, 0x70, 0, 1, // table
            5, 3, 1, 0, 1, // memory
            6, 6, 1, 0x7f, 0, 0x41, 0, 0x0b, // global
            9, 7, 1, 0, 0x41, 0, 0x0b, 1, 0, // element
            11, 7, 1, 0, 0x41, 0, 0x0b, 1, 0xaa, // data
        ];
        let module = decode_module(&bytes).unwrap();
        assert_eq!(module.custom_sections[0].name, "x");
        assert_eq!(module.custom_sections[0].data, [1, 2]);
        assert_eq!(module.globals.len(), 1);
        assert_eq!(module.elements[0].initializers.len(), 1);
        assert_eq!(module.data[0].bytes, [0xaa]);
    }

    #[test]
    fn decodes_memory64_and_tag_sections_and_exports() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 5, 1, 0x60, 1, 0x7f, 0, // type (i32) -> ()
            5, 3, 1, 0x04, 0x01, // memory64 min 1
            13, 3, 1, 0, 0, // tag type 0
            7, 5, 1, 1, b't', 4, 0, // export tag 0
        ];
        let module = decode_module(&bytes).unwrap();
        assert_eq!(module.memories[0].index_type, wasmd_types::IndexType::I64);
        assert_eq!(module.tags[0].type_index.as_u32(), 0);
        assert!(matches!(
            module.exports[0].description,
            ExportDescription::Tag(_)
        ));
    }

    #[test]
    fn rejects_function_code_mismatch_and_trailing_section_bytes() {
        let mismatch = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 3, 2, 1, 0];
        assert!(matches!(
            decode_module(&mismatch).unwrap_err().kind(),
            DecodeErrorKind::FunctionCodeLengthMismatch {
                functions: 1,
                bodies: 0
            }
        ));

        let trailing = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 2, 0, 0];
        assert!(matches!(
            decode_module(&trailing).unwrap_err().kind(),
            DecodeErrorKind::TrailingBytes { remaining: 1 }
        ));
    }

    #[test]
    fn enforces_name_body_and_local_limits() {
        let custom = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 0, 2, 1, b'x'];
        let config = DecoderConfig {
            max_name_size: 0,
            ..DecoderConfig::default()
        };
        assert!(matches!(
            decode_module_with_config(&custom, config)
                .unwrap_err()
                .kind(),
            DecodeErrorKind::NameTooLong {
                length: 1,
                limit: 0
            }
        ));

        let body = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 3, 2, 1, 0, 10, 4, 1, 2, 0, 0x0b,
        ];
        let config = DecoderConfig {
            max_function_body_size: 1,
            ..DecoderConfig::default()
        };
        assert!(matches!(
            decode_module_with_config(&body, config).unwrap_err().kind(),
            DecodeErrorKind::FunctionBodyTooLarge { size: 2, limit: 1 }
        ));

        let locals = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 3, 2, 1, 0, 10, 6, 1, 4, 1, 2, 0x7f, 0x0b,
        ];
        let config = DecoderConfig {
            max_locals: 1,
            ..DecoderConfig::default()
        };
        assert!(matches!(
            decode_module_with_config(&locals, config)
                .unwrap_err()
                .kind(),
            DecodeErrorKind::TooManyLocals { count: 2, limit: 1 }
        ));
    }

    #[test]
    fn rejects_invalid_utf8_and_accepts_passive_data() {
        let invalid_utf8 = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 0, 2, 1, 0xff];
        assert!(matches!(
            decode_module(&invalid_utf8).unwrap_err().kind(),
            DecodeErrorKind::InvalidUtf8
        ));

        let passive_data = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 11, 3, 1, 1, 0];
        let module = decode_module(&passive_data).expect("passive data is part of bulk memory");
        assert!(matches!(module.data[0].mode, DataMode::Passive));
    }

    #[test]
    fn enforces_data_count_and_decodes_passive_segment_lifecycle() {
        let mismatch = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            12, 1, 1, // data count 1
            11, 1, 0, // empty data section
        ];
        assert!(matches!(
            decode_module(&mismatch).unwrap_err().kind(),
            DecodeErrorKind::DataCountMismatch {
                declared: 1,
                actual: 0
            }
        ));

        let passive = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            12, 1, 1, // data count 1
            11, 5, 1, 1, 2, b'o', b'k', // one passive data segment
        ];
        let module = decode_module(&passive).unwrap();
        assert_eq!(module.data_count, Some(1));
        assert_eq!(module.data[0].bytes, b"ok");
        assert!(matches!(module.data[0].mode, DataMode::Passive));
    }

    #[test]
    fn decodes_imports_start_and_constant_bit_patterns() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 4, 1, 0x60, 0, 0, // type: () -> ()
            2, 7, 1, 1, b'm', 1, b'f', 0, 0, // import m.f function type 0
            3, 2, 1, 0, // one defined function
            8, 1, 0, // start imported function 0
            10, 18, 1, 16, 0, 0x43, 1, 2, 3, 4, 0x44, 1, 2, 3, 4, 5, 6, 7, 8, 0x0b,
        ];
        let module = decode_module(&bytes).unwrap();
        assert_eq!(module.imports.len(), 1);
        assert_eq!(module.start, Some(0_u32.into()));
        assert_eq!(
            module.functions[0].body[0],
            Instruction::F32Constant(0x0403_0201)
        );
        assert_eq!(
            module.functions[0].body[1],
            Instruction::F64Constant(0x0807_0605_0403_0201)
        );
    }

    #[test]
    fn arbitrary_short_inputs_never_panic() {
        let config = DecoderConfig {
            features: WasmFeatures::default(),
            max_section_size: 1024,
            max_vector_length: 64,
            max_name_size: 64,
            max_function_body_size: 256,
            max_locals: 64,
            max_nesting_depth: 16,
        };
        let mut state = 0x1234_5678_u32;
        for length in 0..128 {
            for _ in 0..32 {
                let mut bytes = vec![0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0];
                bytes.resize(8 + length, 0);
                for byte in &mut bytes[8..] {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    *byte = state.to_le_bytes()[0];
                }
                let result = std::panic::catch_unwind(|| {
                    let _ = decode_module_with_config(&bytes, config);
                });
                assert!(result.is_ok(), "decoder panicked for {bytes:02x?}");
            }
        }
    }

    #[test]
    fn accepts_spec_permitted_non_minimal_leb_in_module_fields() {
        let memory = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 5, 4, 1, 0, 0x82, 0];
        assert_eq!(decode_module(&memory).unwrap().memories[0].limits.min, 2);

        let function = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 4, 1, 0x60, 0, 0, // type
            3, 2, 1, 0, // function
            10, 5, 0x81, 0, 2, 0, 0x0b, // padded code vector count
        ];
        assert_eq!(decode_module(&function).unwrap().functions.len(), 1);

        let function_type = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 8, 1, 0x60, 0x82, 0, 0x7f, 0x7e, 1, 0x7f,
        ];
        assert_eq!(
            decode_module(&function_type).unwrap().types[0]
                .as_function()
                .unwrap()
                .parameters
                .len(),
            2
        );
    }

    #[test]
    fn rejects_spec_missing_function_end_marker() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 4, 1, 0x60, 0, 0, // type
            3, 2, 1, 0, // function
            10, 6, 1, 4, 0, 0x41, 1, 0x1a, // code without end
        ];
        assert!(matches!(
            decode_module(&bytes).unwrap_err().kind(),
            DecodeErrorKind::UnexpectedEnd { .. }
        ));
    }

    #[test]
    fn decodes_m7_recursive_struct_and_array_types() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 14, 1, 0x4e, 2, 0x50, 0, 0x5f, 1, 0x7f, 1, 0x4f,
            0, 0x5e, 0x78, 1,
        ];
        let module = decode_module(&bytes).unwrap();
        assert_eq!(module.types.len(), 2);
        assert_eq!(module.recursive_type_groups.len(), 1);
        assert!(matches!(
            module.types[0].composite_type,
            wasmd_types::CompositeType::Struct(_)
        ));
        assert!(matches!(
            module.types[1].composite_type,
            wasmd_types::CompositeType::Array(_)
        ));
    }
}
