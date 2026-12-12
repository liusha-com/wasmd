//! Type validation and public interface extraction for WebAssembly components.

#![forbid(unsafe_code)]

use core::fmt;
mod features;
mod map_keys;
mod projections;
mod task_returns;
use wasmd_component_types::{
    Component, ComponentAliasDefinition, ComponentCanonicalDefinition, ComponentCanonicalOption,
    ComponentContextType, ComponentCoreExport, ComponentCoreExternalKind,
    ComponentCoreInstanceDefinition, ComponentDefinedType, ComponentExport, ComponentExternName,
    ComponentExternalKind, ComponentFunctionType, ComponentImport, ComponentInitializer,
    ComponentInstanceDefinition, ComponentInstanceExport, ComponentInstantiationArg,
    ComponentOuterAliasKind, ComponentPrimitiveType, ComponentSectionId, ComponentStart,
    ComponentTypeBounds, ComponentTypeDefinition, ComponentTypeDefinitionKind, ComponentTypeRef,
    ComponentValueType, ValidatedComponentMetadata,
};
use wasmparser::{
    BinaryReader, ComponentAliasSectionReader, ComponentCanonicalSectionReader,
    ComponentExportSectionReader, ComponentImportSectionReader, ComponentInstanceSectionReader,
    ComponentStartFunction, ComponentTypeSectionReader, CoreTypeSectionReader,
    InstanceSectionReader, Validator,
};

/// Resource limits applied while building owned component type metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ComponentValidationConfig {
    /// Maximum aggregate definitions across top-level standard sections.
    pub max_definitions: usize,
    /// Maximum imports retained in the public interface.
    pub max_imports: usize,
    /// Maximum exports retained in the public interface.
    pub max_exports: usize,
}

impl Default for ComponentValidationConfig {
    fn default() -> Self {
        Self {
            max_definitions: 1_000_000,
            max_imports: 100_000,
            max_exports: 100_000,
        }
    }
}

/// Structured reason that component type validation failed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComponentValidationErrorKind {
    /// The component violates a Component Model typing or index-space rule.
    Invalid {
        /// Validator diagnostic.
        message: String,
    },
    /// Owned metadata would exceed the configured aggregate limit.
    TooManyDefinitions {
        /// Number of definitions found.
        count: usize,
        /// Configured limit.
        limit: usize,
    },
    /// The public import surface exceeds the configured limit.
    TooManyImports {
        /// Number of imports found.
        count: usize,
        /// Configured limit.
        limit: usize,
    },
    /// The public export surface exceeds the configured limit.
    TooManyExports {
        /// Number of exports found.
        count: usize,
        /// Configured limit.
        limit: usize,
    },
}

/// Component type-validation failure with an absolute binary offset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentValidationError {
    offset: usize,
    kind: ComponentValidationErrorKind,
}

impl ComponentValidationError {
    fn invalid(error: wasmparser::BinaryReaderError) -> Self {
        let offset = error.offset();
        let message = error.message().to_owned();
        drop(error);
        Self {
            offset,
            kind: ComponentValidationErrorKind::Invalid { message },
        }
    }

    /// Returns the absolute byte offset associated with this failure.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }

    /// Returns the structured failure reason.
    #[must_use]
    pub const fn kind(&self) -> &ComponentValidationErrorKind {
        &self.kind
    }
}

impl fmt::Display for ComponentValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "component validation error at offset {}: ",
            self.offset
        )?;
        match &self.kind {
            ComponentValidationErrorKind::Invalid { message } => formatter.write_str(message),
            ComponentValidationErrorKind::TooManyDefinitions { count, limit } => {
                write!(formatter, "definition count {count} exceeds limit {limit}")
            }
            ComponentValidationErrorKind::TooManyImports { count, limit } => {
                write!(formatter, "import count {count} exceeds limit {limit}")
            }
            ComponentValidationErrorKind::TooManyExports { count, limit } => {
                write!(formatter, "export count {count} exceeds limit {limit}")
            }
        }
    }
}

impl std::error::Error for ComponentValidationError {}

/// Validates all Component Model typing, index, resource, canonical ABI, alias,
/// instantiation, and start rules, then extracts an owned top-level interface.
///
/// The structural component must have been decoded from the same `bytes`.
/// Nested components and embedded Core modules are included in semantic
/// validation; metadata describes the outer component's public interface.
///
/// # Errors
///
/// Returns an offset-bearing diagnostic for invalid typing or exceeded limits.
pub fn validate_component(
    bytes: &[u8],
    component: &Component,
    config: ComponentValidationConfig,
) -> Result<ValidatedComponentMetadata, ComponentValidationError> {
    let features = features::reference_profile();
    let mut validator = Validator::new_with_features(features);
    let mut parser = wasmparser::Parser::new(0);
    parser.set_features(features);
    let mut checked = std::collections::HashSet::new();
    let mut allocations = wasmparser::FuncValidatorAllocations::default();
    let mut last_types = None;
    for payload in parser.parse_all(bytes) {
        let payload = payload.map_err(ComponentValidationError::invalid)?;
        match validator
            .payload(&payload)
            .map_err(ComponentValidationError::invalid)?
        {
            wasmparser::ValidPayload::Func(function, body) => {
                let mut function = function.into_validator(allocations);
                function
                    .validate(&body)
                    .map_err(ComponentValidationError::invalid)?;
                allocations = function.into_allocations();
            }
            wasmparser::ValidPayload::End(types) => last_types = Some(types),
            _ => {}
        }
        if let wasmparser::Payload::ComponentCanonicalSection(section) = payload {
            let types = validator.types(0).ok_or_else(|| {
                invalid_message(section.range().start, "missing component type information")
            })?;
            task_returns::validate(section, types, &mut checked)?;
        }
    }
    let types = last_types.ok_or_else(|| invalid_message(bytes.len(), "missing component end"))?;
    map_keys::validate(&types, bytes.len())?;

    extract_component_metadata(bytes, component, config)
}

/// Extracts owned metadata from a component that has already been validated as part of
/// an enclosing component.
///
/// # Errors
///
/// Returns an offset-bearing diagnostic for malformed retained sections or exceeded limits.
pub fn extract_component_metadata(
    bytes: &[u8],
    component: &Component,
    config: ComponentValidationConfig,
) -> Result<ValidatedComponentMetadata, ComponentValidationError> {
    let mut metadata = ValidatedComponentMetadata::default();
    for section in &component.sections {
        let end = section
            .payload_offset
            .checked_add(section.size)
            .ok_or_else(|| {
                invalid_message(section.payload_offset, "component section range overflow")
            })?;
        let payload = bytes.get(section.payload_offset..end).ok_or_else(|| {
            invalid_message(
                section.payload_offset,
                "component section is outside the input",
            )
        })?;
        decode_section(section.id, payload, section.payload_offset, &mut metadata)?;
        enforce_limits(&metadata, config, section.offset)?;
    }
    enforce_external_name_uniqueness(&metadata, bytes.len())?;
    projections::materialize(&mut metadata, config.max_definitions, bytes.len())?;
    enforce_max_value_size(&metadata, bytes.len())?;
    Ok(metadata)
}

#[allow(clippy::too_many_lines)]
fn decode_section(
    id: ComponentSectionId,
    payload: &[u8],
    offset: usize,
    metadata: &mut ValidatedComponentMetadata,
) -> Result<(), ComponentValidationError> {
    match id {
        ComponentSectionId::Custom => {}
        ComponentSectionId::CoreModule => {
            metadata
                .executable
                .initializers
                .push(ComponentInitializer::CoreModule(
                    metadata.counts.core_modules,
                ));
            metadata.counts.core_modules += 1;
        }
        ComponentSectionId::CoreInstance => {
            let reader = InstanceSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for instance in reader {
                let instance = instance.map_err(ComponentValidationError::invalid)?;
                metadata
                    .executable
                    .core_instances
                    .push(convert_core_instance(instance));
                metadata
                    .executable
                    .initializers
                    .push(ComponentInitializer::CoreInstance(
                        metadata.executable.core_instances.len() - 1,
                    ));
                metadata.counts.core_instances += 1;
            }
        }
        ComponentSectionId::CoreType => {
            let reader = CoreTypeSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            metadata.counts.core_types += consume(reader)?;
        }
        ComponentSectionId::Component => {
            metadata
                .executable
                .initializers
                .push(ComponentInitializer::Component(metadata.counts.components));
            metadata.counts.components += 1;
        }
        ComponentSectionId::Instance => {
            let reader = ComponentInstanceSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for instance in reader {
                let instance = instance.map_err(ComponentValidationError::invalid)?;
                metadata
                    .executable
                    .instances
                    .push(convert_component_instance(instance));
                metadata
                    .executable
                    .initializers
                    .push(ComponentInitializer::ComponentInstance(
                        metadata.executable.instances.len() - 1,
                    ));
                metadata.counts.instances += 1;
            }
        }
        ComponentSectionId::Alias => {
            let reader = ComponentAliasSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for alias in reader {
                let alias = alias.map_err(ComponentValidationError::invalid)?;
                let alias = convert_alias(alias);
                retain_alias_type(metadata, &alias);
                metadata.executable.aliases.push(alias);
                metadata
                    .executable
                    .initializers
                    .push(ComponentInitializer::Alias(
                        metadata.executable.aliases.len() - 1,
                    ));
                metadata.counts.aliases += 1;
            }
        }
        ComponentSectionId::Type => {
            let reader = ComponentTypeSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for ty in reader {
                let type_index = u32::try_from(metadata.executable.types.len())
                    .map_err(|_| invalid_message(offset, "component type index exceeds u32"))?;
                let (kind, executable) = match ty.map_err(ComponentValidationError::invalid)? {
                    wasmparser::ComponentType::Defined(ty) => (
                        ComponentTypeDefinitionKind::Defined,
                        ComponentTypeDefinition::Defined(convert_defined_type(ty)),
                    ),
                    wasmparser::ComponentType::Func(ty) => (
                        ComponentTypeDefinitionKind::Func,
                        ComponentTypeDefinition::Func(ComponentFunctionType {
                            async_: ty.async_,
                            params: ty
                                .params
                                .iter()
                                .map(|(name, ty)| ((*name).to_owned(), convert_value_type(*ty)))
                                .collect(),
                            result: ty.result.map(convert_value_type),
                        }),
                    ),
                    wasmparser::ComponentType::Component(_) => (
                        ComponentTypeDefinitionKind::Component,
                        ComponentTypeDefinition::Component,
                    ),
                    wasmparser::ComponentType::Instance(declarations) => (
                        ComponentTypeDefinitionKind::Instance,
                        convert_instance_type(declarations),
                    ),
                    wasmparser::ComponentType::Resource { dtor, .. } => (
                        ComponentTypeDefinitionKind::Resource,
                        ComponentTypeDefinition::Resource {
                            destructor: dtor,
                            identity: wasmd_component_types::ComponentResourceIdentity::Index(
                                type_index,
                            ),
                            defined: true,
                        },
                    ),
                };
                metadata.type_definitions.push(kind);
                metadata.executable.types.push(executable);
                metadata.counts.types += 1;
            }
        }
        ComponentSectionId::Canonical => {
            let reader = ComponentCanonicalSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for canonical in reader {
                let canonical = canonical.map_err(ComponentValidationError::invalid)?;
                metadata
                    .executable
                    .canonicals
                    .push(convert_canonical(canonical));
                metadata
                    .executable
                    .initializers
                    .push(ComponentInitializer::Canonical(
                        metadata.executable.canonicals.len() - 1,
                    ));
                metadata.counts.canonical_functions += 1;
            }
        }
        ComponentSectionId::Start => {
            let mut reader = BinaryReader::new(payload, offset);
            let start: ComponentStartFunction =
                reader.read().map_err(ComponentValidationError::invalid)?;
            if !reader.eof() {
                return Err(invalid_message(
                    reader.original_position(),
                    "trailing bytes in component start section",
                ));
            }
            metadata.start = Some(ComponentStart {
                func_index: start.func_index,
                arguments: start.arguments.into_vec(),
                results: start.results,
            });
        }
        ComponentSectionId::Import => {
            let reader = ComponentImportSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for import in reader {
                let import = import.map_err(ComponentValidationError::invalid)?;
                let import = ComponentImport {
                    name: convert_name(import.name),
                    ty: convert_type_ref(import.ty),
                };
                if matches!(import.ty, ComponentTypeRef::Type(_)) {
                    metadata.executable.imported_types.push((
                        import.name.name.clone(),
                        u32::try_from(metadata.executable.types.len()).map_err(|_| {
                            invalid_message(offset, "component type index exceeds u32")
                        })?,
                    ));
                }
                retain_imported_type(metadata, import.ty);
                metadata.imports.push(import);
                metadata.counts.imports += 1;
            }
        }
        ComponentSectionId::Export => {
            let reader = ComponentExportSectionReader::new(BinaryReader::new(payload, offset))
                .map_err(ComponentValidationError::invalid)?;
            for export in reader {
                let export = export.map_err(ComponentValidationError::invalid)?;
                let export = ComponentExport {
                    name: convert_name(export.name),
                    kind: convert_kind(export.kind),
                    index: export.index,
                    ty: export.ty.map(convert_type_ref),
                };
                if export.kind == ComponentExternalKind::Type {
                    let definition = metadata
                        .executable
                        .types
                        .get(export.index as usize)
                        .cloned()
                        .unwrap_or_else(|| fallback_resource(metadata.executable.types.len()));
                    metadata.executable.types.push(definition);
                }
                metadata.exports.push(export);
                metadata
                    .executable
                    .initializers
                    .push(ComponentInitializer::Export(metadata.exports.len() - 1));
                metadata.counts.exports += 1;
            }
        }
        ComponentSectionId::Value => {
            return Err(invalid_message(
                offset,
                "component value definition sections are not implemented by the locked validator",
            ));
        }
    }
    Ok(())
}

fn retain_imported_type(metadata: &mut ValidatedComponentMetadata, ty: ComponentTypeRef) {
    let ComponentTypeRef::Type(bounds) = ty else {
        return;
    };
    let definition = match bounds {
        ComponentTypeBounds::Eq(index) => metadata
            .executable
            .types
            .get(index as usize)
            .cloned()
            .unwrap_or_else(|| fallback_resource(metadata.executable.types.len())),
        ComponentTypeBounds::SubResource => fallback_resource(metadata.executable.types.len()),
    };
    metadata.executable.types.push(definition);
}

fn retain_alias_type(metadata: &mut ValidatedComponentMetadata, alias: &ComponentAliasDefinition) {
    let definition = match alias {
        ComponentAliasDefinition::Outer {
            kind: ComponentOuterAliasKind::Type,
            count: 0,
            index,
        } => metadata.executable.types.get(*index as usize).cloned(),
        ComponentAliasDefinition::InstanceExport {
            kind: ComponentExternalKind::Type,
            instance_index,
            name,
        } => resolve_imported_instance_type(metadata, *instance_index, name)
            .or_else(|| resolve_synthetic_instance_type(metadata, *instance_index, name)),
        ComponentAliasDefinition::Outer {
            kind: ComponentOuterAliasKind::Type,
            ..
        } => None,
        _ => return,
    }
    .unwrap_or_else(|| match alias {
        ComponentAliasDefinition::InstanceExport {
            instance_index,
            name,
            ..
        } => ComponentTypeDefinition::Resource {
            destructor: None,
            identity: wasmd_component_types::ComponentResourceIdentity::InstanceExport {
                instance_index: *instance_index,
                name: name.clone(),
            },
            defined: false,
        },
        ComponentAliasDefinition::Outer { count, index, .. } => {
            ComponentTypeDefinition::OuterAlias {
                count: *count,
                index: *index,
            }
        }
        _ => fallback_resource(metadata.executable.types.len()),
    });
    metadata.executable.types.push(definition);
}

fn convert_instance_type(
    declarations: Box<[wasmparser::InstanceTypeDeclaration<'_>]>,
) -> ComponentTypeDefinition {
    let mut local_types = Vec::<Option<ComponentTypeDefinition>>::new();
    let mut next_group = 0u32;
    let mut resource_exports = Vec::new();
    let mut type_exports = Vec::new();
    let mut function_exports = Vec::new();
    for declaration in declarations {
        match declaration {
            wasmparser::InstanceTypeDeclaration::Type(ty) => {
                local_types.push(Some(convert_instance_local_type(ty, &mut next_group)));
            }
            wasmparser::InstanceTypeDeclaration::Alias(alias) => {
                let definition = match alias {
                    wasmparser::ComponentAlias::Outer {
                        kind: wasmparser::ComponentOuterAliasKind::Type,
                        count,
                        index,
                    } => Some(ComponentTypeDefinition::OuterAlias { count, index }),
                    _ => None,
                };
                if definition.is_some() {
                    local_types.push(definition);
                }
            }
            wasmparser::InstanceTypeDeclaration::Export { name, ty } => {
                if let wasmparser::ComponentTypeRef::Func(index) = ty {
                    function_exports.push((name.name.to_owned(), index));
                    continue;
                }
                let wasmparser::ComponentTypeRef::Type(bounds) = ty else {
                    continue;
                };
                let definition = match bounds {
                    wasmparser::TypeBounds::Eq(index) => {
                        local_types.get(index as usize).cloned().flatten()
                    }
                    wasmparser::TypeBounds::SubResource => {
                        Some(new_instance_resource(&mut next_group))
                    }
                };
                // A type export also introduces its bound type into the
                // instance type's local type index space. Later `eq` exports
                // can therefore refer back to this exact nominal group.
                local_types.push(definition.clone());
                if let Some(definition) = definition {
                    let type_index = u32::try_from(local_types.len() - 1).unwrap_or(u32::MAX);
                    if let ComponentTypeDefinition::Resource {
                        identity: wasmd_component_types::ComponentResourceIdentity::Index(group),
                        ..
                    } = &definition
                    {
                        resource_exports.push((name.name.to_owned(), *group));
                    }
                    type_exports.push((name.name.to_owned(), type_index, definition));
                }
            }
            wasmparser::InstanceTypeDeclaration::CoreType(_) => {}
        }
    }
    ComponentTypeDefinition::Instance {
        types: local_types
            .into_iter()
            .map(|definition| definition.unwrap_or(ComponentTypeDefinition::Component))
            .collect(),
        resource_exports,
        type_exports,
        function_exports,
    }
}

fn convert_instance_local_type(
    ty: wasmparser::ComponentType<'_>,
    next_group: &mut u32,
) -> ComponentTypeDefinition {
    match ty {
        wasmparser::ComponentType::Defined(defined) => {
            ComponentTypeDefinition::Defined(convert_defined_type(defined))
        }
        wasmparser::ComponentType::Func(function) => {
            ComponentTypeDefinition::Func(ComponentFunctionType {
                async_: function.async_,
                params: function
                    .params
                    .iter()
                    .map(|(name, ty)| ((*name).to_owned(), convert_value_type(*ty)))
                    .collect(),
                result: function.result.map(convert_value_type),
            })
        }
        wasmparser::ComponentType::Resource { .. } => new_instance_resource(next_group),
        wasmparser::ComponentType::Component(_) => ComponentTypeDefinition::Component,
        wasmparser::ComponentType::Instance(nested) => convert_instance_type(nested),
    }
}

fn new_instance_resource(next_group: &mut u32) -> ComponentTypeDefinition {
    let group = *next_group;
    *next_group = next_group.saturating_add(1);
    ComponentTypeDefinition::Resource {
        destructor: None,
        identity: wasmd_component_types::ComponentResourceIdentity::Index(group),
        defined: false,
    }
}

fn resolve_imported_instance_type(
    metadata: &ValidatedComponentMetadata,
    instance_index: u32,
    name: &str,
) -> Option<ComponentTypeDefinition> {
    let import = metadata
        .imports
        .iter()
        .filter(|import| matches!(import.ty, ComponentTypeRef::Instance(_)))
        .nth(instance_index as usize)?;
    let ComponentTypeRef::Instance(type_index) = import.ty else {
        return None;
    };
    let ComponentTypeDefinition::Instance {
        resource_exports,
        type_exports,
        ..
    } = metadata.executable.types.get(type_index as usize)?
    else {
        return None;
    };
    if let Some((_, group)) = resource_exports.iter().find(|(export, _)| export == name) {
        return Some(ComponentTypeDefinition::Resource {
            destructor: None,
            identity: wasmd_component_types::ComponentResourceIdentity::ImportedInstance {
                instance_index,
                group: *group,
            },
            defined: false,
        });
    }
    type_exports
        .iter()
        .find(|(export, _, _)| export == name)
        .map(
            |(_, type_index, _)| ComponentTypeDefinition::ImportedValueAlias {
                instance_index,
                type_index: *type_index,
            },
        )
}

fn fallback_resource(index: usize) -> ComponentTypeDefinition {
    ComponentTypeDefinition::Resource {
        destructor: None,
        identity: wasmd_component_types::ComponentResourceIdentity::Index(
            u32::try_from(index).unwrap_or(u32::MAX),
        ),
        defined: false,
    }
}

fn resolve_synthetic_instance_type(
    metadata: &ValidatedComponentMetadata,
    instance_index: u32,
    name: &str,
) -> Option<ComponentTypeDefinition> {
    let imported_instances = metadata
        .imports
        .iter()
        .filter(|import| matches!(import.ty, ComponentTypeRef::Instance(_)))
        .count();
    let definition = (instance_index as usize)
        .checked_sub(imported_instances)
        .and_then(|index| metadata.executable.instances.get(index))?;
    let ComponentInstanceDefinition::FromExports(exports) = definition else {
        return None;
    };
    let export = exports
        .iter()
        .find(|export| export.kind == ComponentExternalKind::Type && export.name == name)?;
    metadata
        .executable
        .types
        .get(export.index as usize)
        .cloned()
}

fn consume<T>(
    reader: impl IntoIterator<Item = wasmparser::Result<T>>,
) -> Result<usize, ComponentValidationError> {
    let mut count = 0usize;
    for item in reader {
        item.map_err(ComponentValidationError::invalid)?;
        count += 1;
    }
    Ok(count)
}

fn enforce_limits(
    metadata: &ValidatedComponentMetadata,
    config: ComponentValidationConfig,
    offset: usize,
) -> Result<(), ComponentValidationError> {
    if metadata.imports.len() > config.max_imports {
        return Err(ComponentValidationError {
            offset,
            kind: ComponentValidationErrorKind::TooManyImports {
                count: metadata.imports.len(),
                limit: config.max_imports,
            },
        });
    }
    if metadata.exports.len() > config.max_exports {
        return Err(ComponentValidationError {
            offset,
            kind: ComponentValidationErrorKind::TooManyExports {
                count: metadata.exports.len(),
                limit: config.max_exports,
            },
        });
    }
    let counts = metadata.counts;
    let count = counts
        .core_modules
        .saturating_add(counts.core_instances)
        .saturating_add(counts.core_types)
        .saturating_add(counts.components)
        .saturating_add(counts.instances)
        .saturating_add(counts.aliases)
        .saturating_add(counts.types)
        .saturating_add(counts.canonical_functions)
        .saturating_add(counts.imports)
        .saturating_add(counts.exports)
        .saturating_add(usize::from(metadata.start.is_some()));
    if count > config.max_definitions {
        return Err(ComponentValidationError {
            offset,
            kind: ComponentValidationErrorKind::TooManyDefinitions {
                count,
                limit: config.max_definitions,
            },
        });
    }
    Ok(())
}

fn enforce_external_name_uniqueness(
    metadata: &ValidatedComponentMetadata,
    offset: usize,
) -> Result<(), ComponentValidationError> {
    let imports = metadata
        .imports
        .iter()
        .map(|item| item.name.name.as_str())
        .collect::<Vec<_>>();
    let exports = metadata
        .exports
        .iter()
        .map(|item| item.name.name.as_str())
        .collect::<Vec<_>>();
    for names in [imports, exports] {
        let mut seen = std::collections::HashSet::new();
        for name in names {
            let plain = name
                .rsplit_once('.')
                .filter(|_| name.starts_with('['))
                .map_or(name, |(_, member)| member);
            let key: String = plain
                .chars()
                .filter(|character| *character != '-')
                .flat_map(char::to_lowercase)
                .collect();
            if !seen.insert(key) {
                let message = format!("external name `{name}` conflicts after kebab normalization");
                return Err(invalid_message(offset, &message));
            }
        }
    }
    Ok(())
}

fn enforce_max_value_size(
    metadata: &ValidatedComponentMetadata,
    offset: usize,
) -> Result<(), ComponentValidationError> {
    const MAX: u64 = 1 << 28;
    for (index, definition) in metadata.executable.types.iter().enumerate() {
        let index = u32::try_from(index)
            .map_err(|_| invalid_message(offset, "component type index exceeds u32"))?;
        if matches!(definition, ComponentTypeDefinition::Defined(_))
            && value_size(&metadata.executable.types, index, &mut Vec::new())
                .is_none_or(|size| size >= MAX)
        {
            return Err(invalid_message(
                offset,
                "component value type exceeds maximum byte size",
            ));
        }
    }
    Ok(())
}

fn value_size(types: &[ComponentTypeDefinition], index: u32, stack: &mut Vec<u32>) -> Option<u64> {
    if stack.contains(&index) {
        return Some(16);
    }
    stack.push(index);
    let result = match types.get(index as usize)? {
        ComponentTypeDefinition::Defined(defined) => defined_size(types, defined, stack),
        ComponentTypeDefinition::Resource { .. } => Some(4),
        _ => Some(0),
    };
    stack.pop();
    result
}

#[allow(clippy::too_many_lines)]
fn defined_size(
    types: &[ComponentTypeDefinition],
    defined: &wasmd_component_types::ComponentDefinedType,
    stack: &mut Vec<u32>,
) -> Option<u64> {
    use wasmd_component_types::{
        ComponentDefinedType as D, ComponentPrimitiveType as P, ComponentValueType as V,
    };
    let size = |ty: &V, stack: &mut Vec<u32>| match ty {
        V::Primitive(P::Bool | P::S8 | P::U8) => Some(1),
        V::Primitive(P::S16 | P::U16) => Some(2),
        V::Primitive(P::S32 | P::U32 | P::F32 | P::Char | P::ErrorContext) => Some(4),
        V::Primitive(P::S64 | P::U64 | P::F64) => Some(8),
        V::Primitive(P::String) => Some(16),
        V::Type(index) => value_size(types, *index, stack),
    };
    match defined {
        D::Primitive(primitive) => size(&V::Primitive(*primitive), stack),
        D::List(_) | D::Map(_, _) => Some(16),
        D::FixedLengthList(ty, count) => size(ty, stack)?.checked_mul(u64::from(*count)),
        D::Tuple(items) => items
            .iter()
            .try_fold(0u64, |sum, ty| sum.checked_add(size(ty, stack)?)),
        D::Record(fields) => fields
            .iter()
            .try_fold(0u64, |sum, (_, ty)| sum.checked_add(size(ty, stack)?)),
        D::Flags(names) => Some(if names.len() <= 8 {
            1
        } else if names.len() <= 16 {
            2
        } else {
            4
        }),
        D::Enum(_) | D::Own(_) | D::Borrow(_) | D::Future(_) | D::Stream(_) => Some(4),
        D::Option(ty) => 4u64.checked_add(size(ty, stack)?),
        D::Result { ok, err } => {
            let ok = match ok {
                Some(ty) => size(ty, stack)?,
                None => 0,
            };
            let err = match err {
                Some(ty) => size(ty, stack)?,
                None => 0,
            };
            4u64.checked_add(ok.max(err))
        }
        D::Variant(cases) => {
            let payload = cases
                .iter()
                .filter_map(|(_, ty)| ty.as_ref())
                .map(|ty| size(ty, stack))
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .max()
                .unwrap_or(0);
            4u64.checked_add(payload)
        }
        _ => Some(0),
    }
}

fn convert_name(name: wasmparser::ComponentExternName<'_>) -> ComponentExternName {
    ComponentExternName {
        name: name.name.to_owned(),
        implements: name.implements.map(str::to_owned),
        version_suffix: name.version_suffix.map(str::to_owned),
        external_id: name.external_id.map(str::to_owned),
    }
}

fn convert_core_instance(instance: wasmparser::Instance<'_>) -> ComponentCoreInstanceDefinition {
    match instance {
        wasmparser::Instance::Instantiate { module_index, args } => {
            ComponentCoreInstanceDefinition::Instantiate {
                module_index,
                args: args
                    .iter()
                    .map(|arg| (arg.name.to_owned(), arg.index))
                    .collect(),
            }
        }
        wasmparser::Instance::FromExports(exports) => ComponentCoreInstanceDefinition::FromExports(
            exports
                .iter()
                .map(|export| ComponentCoreExport {
                    name: export.name.to_owned(),
                    kind: convert_core_kind(export.kind),
                    index: export.index,
                })
                .collect(),
        ),
    }
}

#[allow(clippy::needless_pass_by_value)]
fn convert_alias(alias: wasmparser::ComponentAlias<'_>) -> ComponentAliasDefinition {
    match alias {
        wasmparser::ComponentAlias::InstanceExport {
            kind,
            instance_index,
            name,
        } => ComponentAliasDefinition::InstanceExport {
            kind: convert_kind(kind),
            instance_index,
            name: name.to_owned(),
        },
        wasmparser::ComponentAlias::CoreInstanceExport {
            kind,
            instance_index,
            name,
        } => ComponentAliasDefinition::CoreInstanceExport {
            kind: convert_core_kind(kind),
            instance_index,
            name: name.to_owned(),
        },
        wasmparser::ComponentAlias::Outer { kind, count, index } => {
            ComponentAliasDefinition::Outer {
                kind: convert_outer_kind(kind),
                count,
                index,
            }
        }
    }
}

fn convert_component_instance(
    instance: wasmparser::ComponentInstance<'_>,
) -> ComponentInstanceDefinition {
    match instance {
        wasmparser::ComponentInstance::Instantiate {
            component_index,
            args,
        } => ComponentInstanceDefinition::Instantiate {
            component_index,
            args: args
                .iter()
                .map(|arg| ComponentInstantiationArg {
                    name: arg.name.to_owned(),
                    kind: convert_kind(arg.kind),
                    index: arg.index,
                })
                .collect(),
        },
        wasmparser::ComponentInstance::FromExports(exports) => {
            ComponentInstanceDefinition::FromExports(
                exports
                    .iter()
                    .map(|export| ComponentInstanceExport {
                        name: export.name.name.to_owned(),
                        kind: convert_kind(export.kind),
                        index: export.index,
                    })
                    .collect(),
            )
        }
    }
}

const fn convert_outer_kind(kind: wasmparser::ComponentOuterAliasKind) -> ComponentOuterAliasKind {
    match kind {
        wasmparser::ComponentOuterAliasKind::CoreModule => ComponentOuterAliasKind::CoreModule,
        wasmparser::ComponentOuterAliasKind::CoreType => ComponentOuterAliasKind::CoreType,
        wasmparser::ComponentOuterAliasKind::Type => ComponentOuterAliasKind::Type,
        wasmparser::ComponentOuterAliasKind::Component => ComponentOuterAliasKind::Component,
    }
}

#[allow(clippy::too_many_lines)]
fn convert_canonical(canonical: wasmparser::CanonicalFunction) -> ComponentCanonicalDefinition {
    match canonical {
        wasmparser::CanonicalFunction::Lift {
            core_func_index,
            type_index,
            options,
        } => ComponentCanonicalDefinition::Lift {
            core_func_index,
            type_index,
            options: options
                .iter()
                .copied()
                .map(convert_canonical_option)
                .collect(),
        },
        wasmparser::CanonicalFunction::Lower {
            func_index,
            options,
        } => ComponentCanonicalDefinition::Lower {
            func_index,
            options: options
                .iter()
                .copied()
                .map(convert_canonical_option)
                .collect(),
        },
        wasmparser::CanonicalFunction::ResourceNew { resource } => {
            ComponentCanonicalDefinition::ResourceNew { resource }
        }
        wasmparser::CanonicalFunction::ResourceDrop { resource } => {
            ComponentCanonicalDefinition::ResourceDrop { resource }
        }
        wasmparser::CanonicalFunction::ResourceRep { resource } => {
            ComponentCanonicalDefinition::ResourceRep { resource }
        }
        wasmparser::CanonicalFunction::BackpressureInc => {
            ComponentCanonicalDefinition::BackpressureInc
        }
        wasmparser::CanonicalFunction::BackpressureDec => {
            ComponentCanonicalDefinition::BackpressureDec
        }
        wasmparser::CanonicalFunction::TaskReturn { result, options } => {
            ComponentCanonicalDefinition::TaskReturn {
                result: result.map(convert_value_type),
                options: options
                    .iter()
                    .copied()
                    .map(convert_canonical_option)
                    .collect(),
            }
        }
        wasmparser::CanonicalFunction::TaskCancel => ComponentCanonicalDefinition::TaskCancel,
        wasmparser::CanonicalFunction::ContextGet { ty, slot } => {
            ComponentCanonicalDefinition::ContextGet {
                ty: convert_context_type(ty),
                slot,
            }
        }
        wasmparser::CanonicalFunction::ContextSet { ty, slot } => {
            ComponentCanonicalDefinition::ContextSet {
                ty: convert_context_type(ty),
                slot,
            }
        }
        wasmparser::CanonicalFunction::ThreadYield { cancellable } => {
            ComponentCanonicalDefinition::ThreadYield { cancellable }
        }
        wasmparser::CanonicalFunction::ThreadIndex => ComponentCanonicalDefinition::ThreadIndex,
        wasmparser::CanonicalFunction::ThreadNewIndirect {
            func_ty_index,
            table_index,
        } => ComponentCanonicalDefinition::ThreadNewIndirect {
            func_ty_index,
            table_index,
        },
        wasmparser::CanonicalFunction::ThreadResumeLater => {
            ComponentCanonicalDefinition::ThreadResumeLater
        }
        wasmparser::CanonicalFunction::ThreadSuspend { cancellable } => {
            ComponentCanonicalDefinition::ThreadSwitch {
                yield_: false,
                target: false,
                promote: false,
                cancellable,
            }
        }
        wasmparser::CanonicalFunction::ThreadSuspendThenResume { cancellable } => {
            ComponentCanonicalDefinition::ThreadSwitch {
                yield_: false,
                target: true,
                promote: false,
                cancellable,
            }
        }
        wasmparser::CanonicalFunction::ThreadYieldThenResume { cancellable } => {
            ComponentCanonicalDefinition::ThreadSwitch {
                yield_: true,
                target: true,
                promote: false,
                cancellable,
            }
        }
        wasmparser::CanonicalFunction::ThreadSuspendThenPromote { cancellable } => {
            ComponentCanonicalDefinition::ThreadSwitch {
                yield_: false,
                target: true,
                promote: true,
                cancellable,
            }
        }
        wasmparser::CanonicalFunction::ThreadYieldThenPromote { cancellable } => {
            ComponentCanonicalDefinition::ThreadSwitch {
                yield_: true,
                target: true,
                promote: true,
                cancellable,
            }
        }
        wasmparser::CanonicalFunction::SubtaskDrop => ComponentCanonicalDefinition::SubtaskDrop,
        wasmparser::CanonicalFunction::SubtaskCancel { async_ } => {
            ComponentCanonicalDefinition::SubtaskCancel { async_ }
        }
        wasmparser::CanonicalFunction::FutureNew { ty } => {
            ComponentCanonicalDefinition::FutureNew { ty }
        }
        wasmparser::CanonicalFunction::FutureRead { ty, options } => {
            ComponentCanonicalDefinition::FutureRead {
                ty,
                options: options
                    .iter()
                    .copied()
                    .map(convert_canonical_option)
                    .collect(),
            }
        }
        wasmparser::CanonicalFunction::FutureWrite { ty, options } => {
            ComponentCanonicalDefinition::FutureWrite {
                ty,
                options: options
                    .iter()
                    .copied()
                    .map(convert_canonical_option)
                    .collect(),
            }
        }
        wasmparser::CanonicalFunction::FutureCancelRead { ty, async_ } => {
            ComponentCanonicalDefinition::FutureCancelRead { ty, async_ }
        }
        wasmparser::CanonicalFunction::FutureCancelWrite { ty, async_ } => {
            ComponentCanonicalDefinition::FutureCancelWrite { ty, async_ }
        }
        wasmparser::CanonicalFunction::FutureDropReadable { ty } => {
            ComponentCanonicalDefinition::FutureDropReadable { ty }
        }
        wasmparser::CanonicalFunction::FutureDropWritable { ty } => {
            ComponentCanonicalDefinition::FutureDropWritable { ty }
        }
        wasmparser::CanonicalFunction::StreamNew { ty } => {
            ComponentCanonicalDefinition::StreamNew { ty }
        }
        wasmparser::CanonicalFunction::StreamRead { ty, options } => {
            ComponentCanonicalDefinition::StreamRead {
                ty,
                options: options
                    .iter()
                    .copied()
                    .map(convert_canonical_option)
                    .collect(),
            }
        }
        wasmparser::CanonicalFunction::StreamWrite { ty, options } => {
            ComponentCanonicalDefinition::StreamWrite {
                ty,
                options: options
                    .iter()
                    .copied()
                    .map(convert_canonical_option)
                    .collect(),
            }
        }
        wasmparser::CanonicalFunction::StreamCancelRead { ty, async_ } => {
            ComponentCanonicalDefinition::StreamCancelRead { ty, async_ }
        }
        wasmparser::CanonicalFunction::StreamCancelWrite { ty, async_ } => {
            ComponentCanonicalDefinition::StreamCancelWrite { ty, async_ }
        }
        wasmparser::CanonicalFunction::StreamDropReadable { ty } => {
            ComponentCanonicalDefinition::StreamDropReadable { ty }
        }
        wasmparser::CanonicalFunction::StreamDropWritable { ty } => {
            ComponentCanonicalDefinition::StreamDropWritable { ty }
        }
        wasmparser::CanonicalFunction::WaitableSetNew => {
            ComponentCanonicalDefinition::WaitableSetNew
        }
        wasmparser::CanonicalFunction::WaitableSetWait {
            cancellable,
            memory,
        } => ComponentCanonicalDefinition::WaitableSetWait {
            cancellable,
            memory,
        },
        wasmparser::CanonicalFunction::WaitableSetPoll {
            cancellable,
            memory,
        } => ComponentCanonicalDefinition::WaitableSetPoll {
            cancellable,
            memory,
        },
        wasmparser::CanonicalFunction::WaitableSetDrop => {
            ComponentCanonicalDefinition::WaitableSetDrop
        }
        wasmparser::CanonicalFunction::WaitableJoin => ComponentCanonicalDefinition::WaitableJoin,
        other => ComponentCanonicalDefinition::Unsupported {
            name: format!("{other:?}"),
        },
    }
}

fn convert_context_type(ty: wasmparser::ValType) -> ComponentContextType {
    match ty {
        wasmparser::ValType::I32 => ComponentContextType::I32,
        wasmparser::ValType::I64 => ComponentContextType::I64,
        _ => unreachable!("wasmparser validates async context slots as i32 or i64"),
    }
}

const fn convert_canonical_option(option: wasmparser::CanonicalOption) -> ComponentCanonicalOption {
    match option {
        wasmparser::CanonicalOption::UTF8 => ComponentCanonicalOption::Utf8,
        wasmparser::CanonicalOption::UTF16 => ComponentCanonicalOption::Utf16,
        wasmparser::CanonicalOption::CompactUTF16 => ComponentCanonicalOption::CompactUtf16,
        wasmparser::CanonicalOption::Memory(index) => ComponentCanonicalOption::Memory(index),
        wasmparser::CanonicalOption::Realloc(index) => ComponentCanonicalOption::Realloc(index),
        wasmparser::CanonicalOption::PostReturn(index) => {
            ComponentCanonicalOption::PostReturn(index)
        }
        wasmparser::CanonicalOption::Async => ComponentCanonicalOption::Async,
        wasmparser::CanonicalOption::Callback(index) => ComponentCanonicalOption::Callback(index),
        wasmparser::CanonicalOption::CoreType(index) => ComponentCanonicalOption::CoreType(index),
        wasmparser::CanonicalOption::Gc => ComponentCanonicalOption::Gc,
    }
}

fn convert_defined_type(ty: wasmparser::ComponentDefinedType<'_>) -> ComponentDefinedType {
    match ty {
        wasmparser::ComponentDefinedType::Primitive(ty) => {
            ComponentDefinedType::Primitive(convert_primitive(ty))
        }
        wasmparser::ComponentDefinedType::Record(fields) => ComponentDefinedType::Record(
            fields
                .iter()
                .map(|(name, ty)| ((*name).to_owned(), convert_value_type(*ty)))
                .collect(),
        ),
        wasmparser::ComponentDefinedType::Variant(cases) => ComponentDefinedType::Variant(
            cases
                .iter()
                .map(|case| (case.name.to_owned(), case.ty.map(convert_value_type)))
                .collect(),
        ),
        wasmparser::ComponentDefinedType::List(ty) => {
            ComponentDefinedType::List(convert_value_type(ty))
        }
        wasmparser::ComponentDefinedType::Map(key, value) => {
            ComponentDefinedType::Map(convert_value_type(key), convert_value_type(value))
        }
        wasmparser::ComponentDefinedType::FixedLengthList(ty, length) => {
            ComponentDefinedType::FixedLengthList(convert_value_type(ty), length)
        }
        wasmparser::ComponentDefinedType::Tuple(types) => {
            ComponentDefinedType::Tuple(types.iter().copied().map(convert_value_type).collect())
        }
        wasmparser::ComponentDefinedType::Flags(labels) => {
            ComponentDefinedType::Flags(labels.iter().map(|label| (*label).to_owned()).collect())
        }
        wasmparser::ComponentDefinedType::Enum(cases) => {
            ComponentDefinedType::Enum(cases.iter().map(|case| (*case).to_owned()).collect())
        }
        wasmparser::ComponentDefinedType::Option(ty) => {
            ComponentDefinedType::Option(convert_value_type(ty))
        }
        wasmparser::ComponentDefinedType::Result { ok, err } => ComponentDefinedType::Result {
            ok: ok.map(convert_value_type),
            err: err.map(convert_value_type),
        },
        wasmparser::ComponentDefinedType::Own(resource) => ComponentDefinedType::Own(resource),
        wasmparser::ComponentDefinedType::Borrow(resource) => {
            ComponentDefinedType::Borrow(resource)
        }
        wasmparser::ComponentDefinedType::Future(ty) => {
            ComponentDefinedType::Future(ty.map(convert_value_type))
        }
        wasmparser::ComponentDefinedType::Stream(ty) => {
            ComponentDefinedType::Stream(ty.map(convert_value_type))
        }
    }
}

const fn convert_core_kind(kind: wasmparser::ExternalKind) -> ComponentCoreExternalKind {
    match kind {
        wasmparser::ExternalKind::Func | wasmparser::ExternalKind::FuncExact => {
            ComponentCoreExternalKind::Func
        }
        wasmparser::ExternalKind::Table => ComponentCoreExternalKind::Table,
        wasmparser::ExternalKind::Memory => ComponentCoreExternalKind::Memory,
        wasmparser::ExternalKind::Global => ComponentCoreExternalKind::Global,
        wasmparser::ExternalKind::Tag => ComponentCoreExternalKind::Tag,
    }
}

const fn convert_primitive(primitive: wasmparser::PrimitiveValType) -> ComponentPrimitiveType {
    match primitive {
        wasmparser::PrimitiveValType::Bool => ComponentPrimitiveType::Bool,
        wasmparser::PrimitiveValType::S8 => ComponentPrimitiveType::S8,
        wasmparser::PrimitiveValType::U8 => ComponentPrimitiveType::U8,
        wasmparser::PrimitiveValType::S16 => ComponentPrimitiveType::S16,
        wasmparser::PrimitiveValType::U16 => ComponentPrimitiveType::U16,
        wasmparser::PrimitiveValType::S32 => ComponentPrimitiveType::S32,
        wasmparser::PrimitiveValType::U32 => ComponentPrimitiveType::U32,
        wasmparser::PrimitiveValType::S64 => ComponentPrimitiveType::S64,
        wasmparser::PrimitiveValType::U64 => ComponentPrimitiveType::U64,
        wasmparser::PrimitiveValType::F32 => ComponentPrimitiveType::F32,
        wasmparser::PrimitiveValType::F64 => ComponentPrimitiveType::F64,
        wasmparser::PrimitiveValType::Char => ComponentPrimitiveType::Char,
        wasmparser::PrimitiveValType::String => ComponentPrimitiveType::String,
        wasmparser::PrimitiveValType::ErrorContext => ComponentPrimitiveType::ErrorContext,
    }
}

const fn convert_kind(kind: wasmparser::ComponentExternalKind) -> ComponentExternalKind {
    match kind {
        wasmparser::ComponentExternalKind::Module => ComponentExternalKind::Module,
        wasmparser::ComponentExternalKind::Func => ComponentExternalKind::Func,
        wasmparser::ComponentExternalKind::Value => ComponentExternalKind::Value,
        wasmparser::ComponentExternalKind::Type => ComponentExternalKind::Type,
        wasmparser::ComponentExternalKind::Instance => ComponentExternalKind::Instance,
        wasmparser::ComponentExternalKind::Component => ComponentExternalKind::Component,
    }
}

const fn convert_type_ref(ty: wasmparser::ComponentTypeRef) -> ComponentTypeRef {
    match ty {
        wasmparser::ComponentTypeRef::Module(index) => ComponentTypeRef::Module(index),
        wasmparser::ComponentTypeRef::Func(index) => ComponentTypeRef::Func(index),
        wasmparser::ComponentTypeRef::Value(value) => {
            ComponentTypeRef::Value(convert_value_type(value))
        }
        wasmparser::ComponentTypeRef::Type(bounds) => ComponentTypeRef::Type(match bounds {
            wasmparser::TypeBounds::Eq(index) => ComponentTypeBounds::Eq(index),
            wasmparser::TypeBounds::SubResource => ComponentTypeBounds::SubResource,
        }),
        wasmparser::ComponentTypeRef::Instance(index) => ComponentTypeRef::Instance(index),
        wasmparser::ComponentTypeRef::Component(index) => ComponentTypeRef::Component(index),
    }
}

const fn convert_value_type(ty: wasmparser::ComponentValType) -> ComponentValueType {
    match ty {
        wasmparser::ComponentValType::Primitive(primitive) => {
            ComponentValueType::Primitive(convert_primitive(primitive))
        }
        wasmparser::ComponentValType::Type(index) => ComponentValueType::Type(index),
    }
}

fn invalid_message(offset: usize, message: &str) -> ComponentValidationError {
    ComponentValidationError {
        offset,
        kind: ComponentValidationErrorKind::Invalid {
            message: message.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{ComponentValidationConfig, ComponentValidationErrorKind, validate_component};
    use wasmd_component_binary::decode_component;
    use wasmd_component_types::{
        ComponentCanonicalDefinition, ComponentExternalKind, ComponentTypeDefinitionKind,
    };

    fn validate(source: &str) -> wasmd_component_types::ValidatedComponentMetadata {
        let bytes = wasmd_text::encode(source).unwrap();
        let component = decode_component(&bytes).unwrap();
        validate_component(&bytes, &component, ComponentValidationConfig::default()).unwrap()
    }

    #[test]
    fn task_results_may_own_resources_but_cannot_return_nested_borrows() {
        for handle in ["own", "borrow"] {
            let source = format!(
                r#"(component (component
                    (type $r (resource (rep i32)))
                    (type $field (option ({handle} $r)))
                    (type $result (record (field "handle" $field)))
                    (core func (canon task.return (result $result)))))"#
            );
            let bytes = wasmd_text::encode(&source).unwrap();
            let component = decode_component(&bytes).unwrap();
            let result =
                validate_component(&bytes, &component, ComponentValidationConfig::default());
            if handle == "borrow" {
                let error = result.unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("result cannot contain a `borrow`")
                );
            } else {
                result.unwrap();
            }
        }
    }

    #[test]
    fn validates_types_imports_and_exports() {
        let metadata = validate(
            r#"(component
                (type $f (func (param "x" string) (result u32)))
                (import "run" (func $run (type $f)))
                (export "run" (func $run))
            )"#,
        );
        assert_eq!(
            metadata.type_definitions,
            [ComponentTypeDefinitionKind::Func]
        );
        assert_eq!(metadata.imports[0].name.name, "run");
        assert_eq!(metadata.exports[0].kind, ComponentExternalKind::Func);
        assert_eq!(metadata.counts.types, 1);
        assert_eq!(metadata.counts.imports, 1);
        assert_eq!(metadata.counts.exports, 1);
    }

    #[test]
    fn validates_instance_alias_and_canonical_index_spaces() {
        let metadata = validate(
            r#"(component
                (type $f (func))
                (type $i (instance (export "f" (func (type $f)))))
                (import "service" (instance $service (type $i)))
                (alias export $service "f" (func $run))
                (core func $lowered (canon lower (func $run)))
                (export "run" (func $run))
            )"#,
        );
        assert_eq!(metadata.counts.types, 2);
        assert_eq!(metadata.counts.aliases, 1);
        assert_eq!(metadata.counts.canonical_functions, 1);
        assert_eq!(
            metadata.imports[0].ty.kind(),
            ComponentExternalKind::Instance
        );
        assert_eq!(metadata.exports[0].kind, ComponentExternalKind::Func);
    }

    #[test]
    fn retains_all_canonical_future_intrinsics() {
        let metadata = validate(
            r#"(component
                (core module $m (memory (export "mem") 1))
                (core instance $i (instantiate $m))
                (type $f (future u32))
                (canon future.new $f (core func))
                (canon future.read $f async (memory (core memory $i "mem")) (core func))
                (canon future.write $f async (memory (core memory $i "mem")) (core func))
                (canon future.cancel-read $f (core func))
                (canon future.cancel-write $f async (core func))
                (canon future.drop-readable $f (core func))
                (canon future.drop-writable $f (core func)))"#,
        );
        let canonicals = &metadata.executable.canonicals;
        assert_eq!(canonicals.len(), 7);
        assert!(matches!(
            canonicals[0],
            ComponentCanonicalDefinition::FutureNew { ty: 0 }
        ));
        assert!(matches!(
            canonicals[1],
            ComponentCanonicalDefinition::FutureRead { ty: 0, .. }
        ));
        assert!(matches!(
            canonicals[2],
            ComponentCanonicalDefinition::FutureWrite { ty: 0, .. }
        ));
        assert!(matches!(
            canonicals[3],
            ComponentCanonicalDefinition::FutureCancelRead {
                ty: 0,
                async_: false
            }
        ));
        assert!(matches!(
            canonicals[4],
            ComponentCanonicalDefinition::FutureCancelWrite {
                ty: 0,
                async_: true
            }
        ));
        assert!(matches!(
            canonicals[5],
            ComponentCanonicalDefinition::FutureDropReadable { ty: 0 }
        ));
        assert!(matches!(
            canonicals[6],
            ComponentCanonicalDefinition::FutureDropWritable { ty: 0 }
        ));
    }

    #[test]
    fn retains_stream_and_waitable_set_intrinsics() {
        let metadata = validate(
            r#"(component
                (core module $m (memory (export "mem") 1))
                (core instance $i (instantiate $m))
                (type $s (stream u32))
                (canon stream.new $s (core func))
                (canon stream.read $s async (memory (core memory $i "mem")) (core func))
                (canon stream.write $s async (memory (core memory $i "mem")) (core func))
                (canon stream.cancel-read $s (core func))
                (canon stream.cancel-write $s async (core func))
                (canon stream.drop-readable $s (core func))
                (canon stream.drop-writable $s (core func))
                (canon waitable-set.new (core func))
                (canon waitable-set.wait (memory (core memory $i "mem")) (core func))
                (canon waitable-set.poll cancellable (memory (core memory $i "mem")) (core func))
                (canon waitable-set.drop (core func))
                (canon waitable.join (core func)))"#,
        );
        let canonicals = &metadata.executable.canonicals;
        assert_eq!(canonicals.len(), 12);
        assert!(matches!(
            canonicals[0],
            ComponentCanonicalDefinition::StreamNew { ty: 0 }
        ));
        assert!(matches!(
            canonicals[1],
            ComponentCanonicalDefinition::StreamRead { ty: 0, .. }
        ));
        assert!(matches!(
            canonicals[2],
            ComponentCanonicalDefinition::StreamWrite { ty: 0, .. }
        ));
        assert!(matches!(
            canonicals[7],
            ComponentCanonicalDefinition::WaitableSetNew
        ));
        assert!(matches!(
            canonicals[8],
            ComponentCanonicalDefinition::WaitableSetWait {
                cancellable: false,
                ..
            }
        ));
        assert!(matches!(
            canonicals[9],
            ComponentCanonicalDefinition::WaitableSetPoll {
                cancellable: true,
                ..
            }
        ));
        assert!(matches!(
            canonicals[11],
            ComponentCanonicalDefinition::WaitableJoin
        ));
    }

    #[test]
    fn rejects_invalid_indices() {
        let bytes = wasmd_text::encode(r#"(component (import "f" (func (type 1))))"#).unwrap();
        let component = decode_component(&bytes).unwrap();
        let error = validate_component(&bytes, &component, ComponentValidationConfig::default())
            .unwrap_err();
        assert!(matches!(
            error.kind(),
            ComponentValidationErrorKind::Invalid { .. }
        ));
    }

    #[test]
    fn validates_nested_components_semantically() {
        let bytes =
            wasmd_text::encode(r#"(component (component (import "f" (func (type 1)))))"#).unwrap();
        let component = decode_component(&bytes).unwrap();
        let error = validate_component(&bytes, &component, ComponentValidationConfig::default())
            .unwrap_err();
        assert!(matches!(
            error.kind(),
            ComponentValidationErrorKind::Invalid { .. }
        ));
    }

    #[test]
    fn enforces_owned_metadata_limits() {
        let bytes = wasmd_text::encode("(component (type (func)))").unwrap();
        let component = decode_component(&bytes).unwrap();
        let error = validate_component(
            &bytes,
            &component,
            ComponentValidationConfig {
                max_definitions: 0,
                ..ComponentValidationConfig::default()
            },
        )
        .unwrap_err();
        assert!(matches!(
            error.kind(),
            ComponentValidationErrorKind::TooManyDefinitions { .. }
        ));
    }
}
