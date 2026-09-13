use crate::{IndexSpace, ValidationContext, ValidationError, ValidationErrorKind};
use std::collections::HashSet;
use wasmd_types::{
    AbstractHeapType, BlockType, CatchClause, CompositeType, DataMode, ElementMode,
    ExportDescription, FieldType, Function, FunctionType, GlobalType, HeapType, ImportDescription,
    IndexType, Instruction, Limits, LocalDeclaration, MemoryArgument, MemoryType, Module,
    Mutability, NumberType, ReferenceType, StorageType, SubType, TableType, TypeIndex, ValueType,
    VectorImmediate, VectorType, WasmFeature, WasmFeatures, canonical_type_ids,
};

type Result<T> = core::result::Result<T, ValidationError>;

const I32: ValueType = ValueType::Number(NumberType::I32);
const I64: ValueType = ValueType::Number(NumberType::I64);
const F32: ValueType = ValueType::Number(NumberType::F32);
const F64: ValueType = ValueType::Number(NumberType::F64);
const V128: ValueType = ValueType::Vector(VectorType::V128);
const EXNREF: ValueType = ValueType::Reference(ReferenceType::EXN_REF);
const MAX_MEMORY_PAGES: u64 = 65_536;
const MAX_MEMORY64_PAGES: u64 = 1_u64 << 48;

/// A module that has successfully passed validation through the M7 feature set.
///
/// Later compilation and execution stages should require this wrapper rather
/// than accepting an unchecked [`Module`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedModule(Module);

impl ValidatedModule {
    /// Validates and wraps an owned module.
    ///
    /// # Errors
    ///
    /// Returns the first validation failure in the supported profile.
    pub fn new(module: Module) -> Result<Self> {
        Self::new_with_features(module, WasmFeatures::CORE_3)
    }

    /// Validates and wraps an owned module using an explicit Core feature
    /// profile.
    ///
    /// # Errors
    ///
    /// Returns the first disabled feature or validation failure, including its
    /// module and instruction context.
    pub fn new_with_features(module: Module, features: WasmFeatures) -> Result<Self> {
        validate_module_with_features(&module, features)?;
        Ok(Self(module))
    }

    /// Borrows the validated module syntax tree.
    #[must_use]
    pub const fn module(&self) -> &Module {
        &self.0
    }

    /// Consumes the proof wrapper and returns the syntax tree.
    #[must_use]
    pub fn into_module(self) -> Module {
        self.0
    }

    /// Returns the minimal represented Core proposal set required by this
    /// module's declarations and instructions.
    #[must_use]
    pub fn required_features(&self) -> WasmFeatures {
        required_features(&self.0)
    }
}

struct ModuleContext {
    types: Vec<SubType>,
    type_ids: Vec<String>,
    functions: Vec<FunctionType>,
    function_type_indices: Vec<TypeIndex>,
    tables: Vec<TableType>,
    memories: Vec<MemoryType>,
    globals: Vec<GlobalType>,
    imported_globals: usize,
    elements: Vec<ReferenceType>,
    data_count: usize,
    tags: Vec<FunctionType>,
    declared_functions: HashSet<u32>,
}

/// Validates a module against the supported profile through the M7 feature set.
///
/// # Errors
///
/// Returns the first validation error, including its module component and
/// nested instruction path.
// Module validation intentionally follows specification declaration order in
// one place so index-space construction remains auditable.
#[allow(clippy::too_many_lines)]
pub fn validate_module(module: &Module) -> Result<()> {
    validate_module_with_features(module, WasmFeatures::CORE_3)
}

/// Validates a module against an explicit WebAssembly Core feature profile.
///
/// # Errors
///
/// Returns a contextual [`ValidationError`] when the module requires a disabled
/// proposal or violates Core validation rules.
#[allow(clippy::too_many_lines)]
pub fn validate_module_with_features(module: &Module, features: WasmFeatures) -> Result<()> {
    validate_feature_profile(module, features)?;
    if module
        .data_count
        .is_some_and(|count| usize::try_from(count).ok() != Some(module.data.len()))
        || (module.data_count.is_none()
            && module
                .functions
                .iter()
                .any(|function| uses_data_index(&function.body)))
    {
        return Err(ValidationError::new(
            ValidationContext::Module,
            ValidationErrorKind::InvalidDataCount,
        ));
    }
    let type_ids = canonical_type_ids(&module.types, &module.recursive_type_groups);
    for (index, sub_type) in module.types.iter().enumerate() {
        validate_sub_type(
            sub_type,
            index,
            type_group_end(module, index),
            &module.types,
            &type_ids,
        )
        .map_err(|kind| ValidationError::new(ValidationContext::Type(to_u32(index)), kind))?;
    }

    let mut context = ModuleContext {
        types: module.types.clone(),
        type_ids,
        functions: Vec::new(),
        function_type_indices: Vec::new(),
        tables: Vec::new(),
        memories: Vec::new(),
        globals: Vec::new(),
        imported_globals: 0,
        elements: module
            .elements
            .iter()
            .map(|element| element.reference_type)
            .collect(),
        data_count: module.data.len(),
        tags: Vec::new(),
        declared_functions: declared_functions(module),
    };

    for (index, import) in module.imports.iter().enumerate() {
        let validation_context = ValidationContext::Import(to_u32(index));
        match &import.description {
            ImportDescription::Function(type_index) => {
                let function_type = function_type_at(&context.types, type_index.as_u32())
                    .cloned()
                    .ok_or_else(|| {
                        unknown(
                            validation_context.clone(),
                            IndexSpace::Type,
                            type_index.as_u32(),
                        )
                    })?;
                context.functions.push(function_type);
                context.function_type_indices.push(*type_index);
            }
            ImportDescription::Table(table_type) => {
                validate_table_type_in(table_type, &context.types)
                    .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
                context.tables.push(*table_type);
            }
            ImportDescription::Memory(memory_type) => {
                validate_memory_type(memory_type)
                    .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
                context.memories.push(*memory_type);
            }
            ImportDescription::Global(global_type) => {
                validate_global_type_in(global_type, &context.types)
                    .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
                context.globals.push(*global_type);
                context.imported_globals += 1;
            }
            ImportDescription::Tag(type_index) => {
                let tag_type = validate_tag_type(&context.types, type_index.as_u32())
                    .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
                context.tags.push(tag_type);
            }
        }
    }

    let imported_function_count = context.functions.len();
    for (index, function) in module.functions.iter().enumerate() {
        let type_index = function.type_index.as_u32();
        let function_type = function_type_at(&context.types, type_index)
            .cloned()
            .ok_or_else(|| {
                unknown(
                    ValidationContext::Function(to_u32(imported_function_count + index)),
                    IndexSpace::Type,
                    type_index,
                )
            })?;
        context.functions.push(function_type);
        context.function_type_indices.push(function.type_index);
    }
    for table in &module.tables {
        validate_table_type_in(table, &context.types)
            .map_err(|kind| ValidationError::new(ValidationContext::Module, kind))?;
        context.tables.push(*table);
    }
    for memory in &module.memories {
        validate_memory_type(memory)
            .map_err(|kind| ValidationError::new(ValidationContext::Module, kind))?;
        context.memories.push(*memory);
    }
    for tag in &module.tags {
        let tag_type = validate_tag_type(&context.types, tag.type_index.as_u32())
            .map_err(|kind| ValidationError::new(ValidationContext::Module, kind))?;
        context.tags.push(tag_type);
    }
    for (index, global) in module.globals.iter().enumerate() {
        validate_global_type_in(&global.global_type, &context.types)
            .map_err(|kind| ValidationError::new(ValidationContext::Global(to_u32(index)), kind))?;
        context.globals.push(global.global_type);
    }
    for (index, table) in module.tables.iter().enumerate() {
        match module
            .table_initializers
            .get(index)
            .and_then(Option::as_ref)
        {
            Some(initializer) => validate_constant_expression(
                initializer,
                ValueType::Reference(table.element_type),
                &context,
                ValidationContext::Module,
                context.imported_globals,
            )?,
            None if !table.element_type.is_nullable() => {
                return Err(ValidationError::new(
                    ValidationContext::Module,
                    ValidationErrorKind::InvalidConstantExpression,
                ));
            }
            None => {}
        }
    }

    for (index, function) in module.functions.iter().enumerate() {
        let function_index = imported_function_count + index;
        validate_function(function, &context, function_index)?;
    }
    for (index, global) in module.globals.iter().enumerate() {
        validate_constant_expression(
            &global.initializer,
            global.global_type.value_type,
            &context,
            ValidationContext::Global(to_u32(index)),
            context.imported_globals + index,
        )?;
    }

    validate_exports(module, &context)?;
    validate_start(module, &context)?;
    validate_elements(module, &context)?;
    validate_data(module, &context)?;
    Ok(())
}

/// Determines which represented WebAssembly Core proposals a module uses.
///
/// The analysis shares the validator's feature gates, so inspection and
/// enforcement cannot disagree. It is structural and does not replace normal
/// module validation.
#[must_use]
pub fn required_features(module: &Module) -> WasmFeatures {
    let mut required = WasmFeatures::EMPTY;
    for feature in WasmFeature::ALL {
        if validate_feature_profile(module, WasmFeatures::ALL.without(feature)).is_err() {
            required = required.with(feature);
        }
    }
    required
}

#[allow(clippy::too_many_lines)]
fn validate_feature_profile(module: &Module, features: WasmFeatures) -> Result<()> {
    let imported_memories = module
        .imports
        .iter()
        .filter(|import| matches!(import.description, ImportDescription::Memory(_)))
        .count();
    let imported_tables = module
        .imports
        .iter()
        .filter(|import| matches!(import.description, ImportDescription::Table(_)))
        .count();
    let imported_functions = module
        .imports
        .iter()
        .filter(|import| matches!(import.description, ImportDescription::Function(_)))
        .count();
    let imported_globals = module
        .imports
        .iter()
        .filter(|import| matches!(import.description, ImportDescription::Global(_)))
        .count();

    if imported_memories + module.memories.len() > 1 {
        require_feature(
            features,
            WasmFeature::MultiMemory,
            ValidationContext::Module,
            &[],
        )?;
    }
    if imported_tables + module.tables.len() > 1 {
        require_feature(
            features,
            WasmFeature::ReferenceTypes,
            ValidationContext::Module,
            &[],
        )?;
    }
    if !module.tags.is_empty()
        || module
            .imports
            .iter()
            .any(|import| matches!(import.description, ImportDescription::Tag(_)))
    {
        require_feature(
            features,
            WasmFeature::Exceptions,
            ValidationContext::Module,
            &[],
        )?;
    }
    if module.data_count.is_some()
        || module
            .data
            .iter()
            .any(|segment| matches!(segment.mode, DataMode::Passive))
        || module.elements.iter().any(|segment| {
            matches!(
                segment.mode,
                ElementMode::Passive | ElementMode::Declarative
            )
        })
    {
        require_feature(
            features,
            WasmFeature::BulkMemory,
            ValidationContext::Module,
            &[],
        )?;
    }

    for (index, group) in module.recursive_type_groups.iter().enumerate() {
        if group.len > 1 {
            require_feature(
                features,
                WasmFeature::Gc,
                ValidationContext::Type(to_u32(index)),
                &[],
            )?;
        }
    }
    for (index, sub_type) in module.types.iter().enumerate() {
        let context = ValidationContext::Type(to_u32(index));
        if !sub_type.final_type || !sub_type.supertypes.is_empty() {
            require_feature(features, WasmFeature::Gc, context.clone(), &[])?;
        }
        match &sub_type.composite_type {
            CompositeType::Function(function) => {
                if function.results.len() > 1 {
                    require_feature(features, WasmFeature::MultiValue, context.clone(), &[])?;
                }
                for value_type in function.parameters.iter().chain(&function.results) {
                    require_value_type_feature(features, *value_type, context.clone())?;
                }
            }
            CompositeType::Struct(fields) => {
                require_feature(features, WasmFeature::Gc, context.clone(), &[])?;
                for field in fields {
                    if let StorageType::Value(value_type) = field.storage_type {
                        require_value_type_feature(features, value_type, context.clone())?;
                    }
                }
            }
            CompositeType::Array(field) => {
                require_feature(features, WasmFeature::Gc, context.clone(), &[])?;
                if let StorageType::Value(value_type) = field.storage_type {
                    require_value_type_feature(features, value_type, context.clone())?;
                }
            }
        }
    }

    for (index, import) in module.imports.iter().enumerate() {
        let context = ValidationContext::Import(to_u32(index));
        match &import.description {
            ImportDescription::Function(_) => {}
            ImportDescription::Table(table) => {
                validate_table_features(*table, features, context)?;
            }
            ImportDescription::Memory(memory) => {
                if memory.shared {
                    require_feature(features, WasmFeature::SharedMemory, context.clone(), &[])?;
                }
                if memory.index_type == IndexType::I64 {
                    require_feature(features, WasmFeature::Memory64, context, &[])?;
                }
            }
            ImportDescription::Global(global) => {
                require_value_type_feature(features, global.value_type, context)?;
            }
            ImportDescription::Tag(_) => {
                require_feature(features, WasmFeature::Exceptions, context, &[])?;
            }
        }
    }
    for table in &module.tables {
        validate_table_features(*table, features, ValidationContext::Module)?;
    }
    for initializer in module.table_initializers.iter().filter_map(Option::as_ref) {
        require_feature(
            features,
            WasmFeature::FunctionReferences,
            ValidationContext::Module,
            &[],
        )?;
        validate_constant_expression_features(
            initializer,
            features,
            ValidationContext::Module,
            imported_globals,
        )?;
    }
    for memory in &module.memories {
        if memory.shared {
            require_feature(
                features,
                WasmFeature::SharedMemory,
                ValidationContext::Module,
                &[],
            )?;
        }
        if memory.index_type == IndexType::I64 {
            require_feature(
                features,
                WasmFeature::Memory64,
                ValidationContext::Module,
                &[],
            )?;
        }
    }
    for (index, global) in module.globals.iter().enumerate() {
        require_value_type_feature(
            features,
            global.global_type.value_type,
            ValidationContext::Global(to_u32(index)),
        )?;
        validate_constant_expression_features(
            &global.initializer,
            features,
            ValidationContext::Global(to_u32(index)),
            imported_globals,
        )?;
    }
    for (index, function) in module.functions.iter().enumerate() {
        let function_index = imported_functions + index;
        for local in &function.locals {
            require_value_type_feature(
                features,
                local.value_type,
                ValidationContext::Function(to_u32(function_index)),
            )?;
        }
        validate_expression_features(
            &function.body,
            features,
            ValidationContext::Function(to_u32(function_index)),
            &mut Vec::new(),
        )?;
    }
    for (index, element) in module.elements.iter().enumerate() {
        let context = ValidationContext::Element(to_u32(index));
        if !element.legacy_function_indices {
            require_feature(features, WasmFeature::ReferenceTypes, context.clone(), &[])?;
            require_value_type_feature(
                features,
                ValueType::Reference(element.reference_type),
                context.clone(),
            )?;
        }
        if let ElementMode::Active { table, offset } = &element.mode {
            if table.as_u32() != 0 {
                require_feature(features, WasmFeature::ReferenceTypes, context.clone(), &[])?;
            }
            validate_constant_expression_features(
                offset,
                features,
                context.clone(),
                imported_globals,
            )?;
        }
        for initializer in &element.initializers {
            validate_constant_expression_features(
                initializer,
                features,
                context.clone(),
                imported_globals,
            )?;
        }
    }
    for (index, data) in module.data.iter().enumerate() {
        if let DataMode::Active { memory, offset } = &data.mode {
            let context = ValidationContext::Data(to_u32(index));
            if memory.as_u32() != 0 {
                require_feature(features, WasmFeature::MultiMemory, context.clone(), &[])?;
            }
            validate_constant_expression_features(offset, features, context, imported_globals)?;
        }
    }
    Ok(())
}

fn validate_table_features(
    table: TableType,
    features: WasmFeatures,
    context: ValidationContext,
) -> Result<()> {
    if table.index_type == IndexType::I64 {
        require_feature(features, WasmFeature::Memory64, context.clone(), &[])?;
    }
    if table.element_type != ReferenceType::FUNC_REF {
        require_value_type_feature(features, ValueType::Reference(table.element_type), context)?;
    }
    Ok(())
}

fn validate_constant_expression_features(
    expression: &[Instruction],
    features: WasmFeatures,
    context: ValidationContext,
    imported_globals: usize,
) -> Result<()> {
    validate_expression_features(expression, features, context.clone(), &mut Vec::new())?;
    if expression.iter().any(|instruction| {
        matches!(instruction, Instruction::Simple(opcode) if matches!(opcode.byte(), 0x6a..=0x6c | 0x7c..=0x7e))
            || matches!(instruction, Instruction::GlobalGet(global) if to_usize(global.as_u32()) >= imported_globals)
    }) {
        require_feature(features, WasmFeature::ExtendedConst, context, &[])?;
    }
    Ok(())
}

#[allow(clippy::match_same_arms)]
fn require_value_type_feature(
    features: WasmFeatures,
    value_type: ValueType,
    context: ValidationContext,
) -> Result<()> {
    match value_type {
        ValueType::Number(_) => Ok(()),
        ValueType::Vector(_) => require_feature(features, WasmFeature::Simd, context, &[]),
        ValueType::Reference(reference_type) => {
            let feature = match reference_type.heap_type() {
                HeapType::Concrete(_) => WasmFeature::FunctionReferences,
                HeapType::Abstract(
                    AbstractHeapType::Any
                    | AbstractHeapType::Eq
                    | AbstractHeapType::I31
                    | AbstractHeapType::Struct
                    | AbstractHeapType::Array
                    | AbstractHeapType::None
                    | AbstractHeapType::NoExtern,
                ) => WasmFeature::Gc,
                HeapType::Abstract(AbstractHeapType::Exn | AbstractHeapType::NoExn) => {
                    WasmFeature::Exceptions
                }
                HeapType::Abstract(
                    AbstractHeapType::Func | AbstractHeapType::Extern | AbstractHeapType::NoFunc,
                ) if reference_type.is_nullable() => WasmFeature::ReferenceTypes,
                HeapType::Abstract(
                    AbstractHeapType::Func | AbstractHeapType::Extern | AbstractHeapType::NoFunc,
                ) => WasmFeature::FunctionReferences,
            };
            require_feature(features, feature, context, &[])
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
fn validate_expression_features(
    expression: &[Instruction],
    features: WasmFeatures,
    context: ValidationContext,
    path: &mut Vec<usize>,
) -> Result<()> {
    for (index, instruction) in expression.iter().enumerate() {
        path.push(index);
        if let Some(feature) = instruction_feature(instruction) {
            require_feature(features, feature, context.clone(), path)?;
        }
        match instruction {
            Instruction::AtomicMemory { argument, .. }
            | Instruction::AtomicWait { argument, .. }
            | Instruction::AtomicNotify(argument)
                if argument.memory_index_explicit || argument.memory.as_u32() != 0 =>
            {
                require_feature(features, WasmFeature::MultiMemory, context.clone(), path)?;
            }
            Instruction::Block(_, body) | Instruction::Loop(_, body) => {
                validate_expression_features(body, features, context.clone(), path)?;
            }
            Instruction::If {
                then_instructions,
                else_instructions,
                ..
            } => {
                validate_expression_features(then_instructions, features, context.clone(), path)?;
                validate_expression_features(else_instructions, features, context.clone(), path)?;
            }
            Instruction::TryTable { body, .. } => {
                validate_expression_features(body, features, context.clone(), path)?;
            }
            _ => {}
        }
        path.pop();
    }
    Ok(())
}

#[allow(clippy::match_same_arms)]
fn instruction_feature(instruction: &Instruction) -> Option<WasmFeature> {
    match instruction {
        Instruction::AtomicMemory { .. } | Instruction::AtomicFence => Some(WasmFeature::Atomics),
        Instruction::AtomicWait { .. } | Instruction::AtomicNotify(_) => {
            Some(WasmFeature::AtomicWaitNotify)
        }
        Instruction::Simple(opcode) if matches!(opcode.byte(), 0xc0..=0xc4) => {
            Some(WasmFeature::SignExtension)
        }
        Instruction::Block(BlockType::Type(_), _)
        | Instruction::Loop(BlockType::Type(_), _)
        | Instruction::If {
            block_type: BlockType::Type(_),
            ..
        } => Some(WasmFeature::MultiValue),
        Instruction::ReturnCall(_)
        | Instruction::ReturnCallIndirect { .. }
        | Instruction::ReturnCallReference(_) => Some(WasmFeature::TailCall),
        Instruction::Throw(_) | Instruction::ThrowReference | Instruction::TryTable { .. } => {
            Some(WasmFeature::Exceptions)
        }
        Instruction::TypedSelect(_)
        | Instruction::TableGet(_)
        | Instruction::TableSet(_)
        | Instruction::ReferenceNull(_)
        | Instruction::ReferenceIsNull
        | Instruction::ReferenceFunction(_) => Some(WasmFeature::ReferenceTypes),
        Instruction::CallReference(_)
        | Instruction::ReferenceAsNonNull
        | Instruction::BranchOnNull(_)
        | Instruction::BranchOnNonNull(_) => Some(WasmFeature::FunctionReferences),
        Instruction::MemoryAccess { argument, .. }
            if argument.memory_index_explicit || argument.memory.as_u32() != 0 =>
        {
            Some(WasmFeature::MultiMemory)
        }
        Instruction::MemorySize(memory)
        | Instruction::MemoryGrow(memory)
        | Instruction::MemoryFill(memory)
            if memory.as_u32() != 0 =>
        {
            Some(WasmFeature::MultiMemory)
        }
        Instruction::MemoryCopy {
            destination,
            source,
        } if destination.as_u32() != 0 || source.as_u32() != 0 => Some(WasmFeature::MultiMemory),
        Instruction::MemoryInit { memory, .. } if memory.as_u32() != 0 => {
            Some(WasmFeature::MultiMemory)
        }
        Instruction::MemoryCopy { .. }
        | Instruction::MemoryFill(_)
        | Instruction::MemoryInit { .. }
        | Instruction::DataDrop(_)
        | Instruction::TableCopy { .. }
        | Instruction::TableFill(_)
        | Instruction::TableGrow(_)
        | Instruction::TableSize(_)
        | Instruction::TableInit { .. }
        | Instruction::ElementDrop(_) => Some(WasmFeature::BulkMemory),
        Instruction::TruncateSaturating(_) => Some(WasmFeature::SaturatingFloatToInt),
        Instruction::ReferenceEqual
        | Instruction::ReferenceTest(_)
        | Instruction::ReferenceCast(_)
        | Instruction::BranchOnCast { .. }
        | Instruction::StructNew(_)
        | Instruction::StructNewDefault(_)
        | Instruction::StructGet { .. }
        | Instruction::StructSet { .. }
        | Instruction::ArrayNew(_)
        | Instruction::ArrayNewDefault(_)
        | Instruction::ArrayNewFixed { .. }
        | Instruction::ArrayNewData { .. }
        | Instruction::ArrayNewElement { .. }
        | Instruction::ArrayGet { .. }
        | Instruction::ArraySet(_)
        | Instruction::ArrayLength
        | Instruction::ArrayFill(_)
        | Instruction::ArrayCopy { .. }
        | Instruction::ArrayInitData { .. }
        | Instruction::ArrayInitElement { .. }
        | Instruction::ReferenceI31
        | Instruction::I31Get(_)
        | Instruction::AnyConvertExtern
        | Instruction::ExternConvertAny => Some(WasmFeature::Gc),
        Instruction::Vector { opcode, .. } if *opcode >= 0x100 => Some(WasmFeature::RelaxedSimd),
        Instruction::Vector { .. } => Some(WasmFeature::Simd),
        _ => None,
    }
}

fn require_feature(
    features: WasmFeatures,
    feature: WasmFeature,
    context: ValidationContext,
    instruction_path: &[usize],
) -> Result<()> {
    if features.contains(feature) {
        return Ok(());
    }
    let mut error = ValidationError::new(context, ValidationErrorKind::FeatureDisabled { feature });
    for index in instruction_path.iter().rev() {
        error.prepend_instruction(*index);
    }
    Err(error)
}

fn validate_sub_type(
    sub_type: &SubType,
    index: usize,
    group_end: usize,
    types: &[SubType],
    type_ids: &[String],
) -> core::result::Result<(), ValidationErrorKind> {
    for supertype in &sub_type.supertypes {
        let Some(parent) = types.get(to_usize(supertype.as_u32())) else {
            return Err(ValidationErrorKind::UnknownIndex {
                space: IndexSpace::Type,
                index: supertype.as_u32(),
            });
        };
        if to_usize(supertype.as_u32()) >= index || parent.final_type {
            return Err(ValidationErrorKind::InvalidSubtype);
        }
        if !composite_subtype(
            &sub_type.composite_type,
            &parent.composite_type,
            types,
            type_ids,
        ) {
            return Err(ValidationErrorKind::InvalidSubtype);
        }
    }
    let result = match &sub_type.composite_type {
        CompositeType::Function(function) => function
            .parameters
            .iter()
            .chain(&function.results)
            .try_for_each(|value| validate_value_type_in(*value, types)),
        CompositeType::Struct(fields) => fields
            .iter()
            .try_for_each(|field| validate_field_type(*field, types)),
        CompositeType::Array(field) => validate_field_type(*field, types),
    };
    result?;
    if subtype_references(sub_type)
        .into_iter()
        .any(|referenced| to_usize(referenced.as_u32()) >= group_end)
    {
        return Err(ValidationErrorKind::UnknownIndex {
            space: IndexSpace::Type,
            index: u32::try_from(group_end).unwrap_or(u32::MAX),
        });
    }
    Ok(())
}

fn type_group_end(module: &Module, index: usize) -> usize {
    module
        .recursive_type_groups
        .iter()
        .find_map(|group| {
            let start = to_usize(group.start.as_u32());
            let end = start.saturating_add(to_usize(group.len));
            (start <= index && index < end).then_some(end)
        })
        .unwrap_or(index + 1)
}

fn subtype_references(subtype: &SubType) -> Vec<TypeIndex> {
    let mut references = Vec::new();
    let mut value = |value: ValueType| {
        if let ValueType::Reference(reference) = value {
            if let HeapType::Concrete(index) = reference.heap_type() {
                references.push(index);
            }
        }
    };
    match &subtype.composite_type {
        CompositeType::Function(function) => {
            function
                .parameters
                .iter()
                .chain(&function.results)
                .copied()
                .for_each(&mut value);
        }
        CompositeType::Struct(fields) => fields.iter().for_each(|field| {
            if let StorageType::Value(item) = field.storage_type {
                value(item);
            }
        }),
        CompositeType::Array(field) => {
            if let StorageType::Value(item) = field.storage_type {
                value(item);
            }
        }
    }
    references
}

fn validate_field_type(
    field: FieldType,
    types: &[SubType],
) -> core::result::Result<(), ValidationErrorKind> {
    if let StorageType::Value(value_type) = field.storage_type {
        validate_value_type_in(value_type, types)?;
    }
    Ok(())
}

fn function_type_at(types: &[SubType], index: u32) -> Option<&FunctionType> {
    types.get(to_usize(index)).and_then(SubType::as_function)
}

fn validate_value_type(value_type: ValueType) -> core::result::Result<(), ValidationErrorKind> {
    match value_type {
        ValueType::Number(_) | ValueType::Vector(VectorType::V128) => Ok(()),
        ValueType::Reference(reference)
            if matches!(
                reference.heap_type(),
                HeapType::Abstract(
                    AbstractHeapType::Any
                        | AbstractHeapType::Eq
                        | AbstractHeapType::I31
                        | AbstractHeapType::Struct
                        | AbstractHeapType::Array
                        | AbstractHeapType::Func
                        | AbstractHeapType::Exn
                        | AbstractHeapType::Extern
                        | AbstractHeapType::None
                        | AbstractHeapType::NoFunc
                        | AbstractHeapType::NoExn
                        | AbstractHeapType::NoExtern
                ) | HeapType::Concrete(_)
            ) =>
        {
            Ok(())
        }
        _ => Err(ValidationErrorKind::UnsupportedValueType(value_type)),
    }
}

fn validate_value_type_in(
    value_type: ValueType,
    types: &[SubType],
) -> core::result::Result<(), ValidationErrorKind> {
    if let ValueType::Reference(reference) = value_type {
        if let HeapType::Concrete(index) = reference.heap_type() {
            if types.get(to_usize(index.as_u32())).is_none() {
                return Err(ValidationErrorKind::UnknownIndex {
                    space: IndexSpace::Type,
                    index: index.as_u32(),
                });
            }
            return Ok(());
        }
        return Ok(());
    }
    validate_value_type(value_type)
}

fn composite_subtype(
    actual: &CompositeType,
    expected: &CompositeType,
    types: &[SubType],
    type_ids: &[String],
) -> bool {
    match (actual, expected) {
        (CompositeType::Function(actual), CompositeType::Function(expected)) => {
            actual.parameters.len() == expected.parameters.len()
                && actual.results.len() == expected.results.len()
                && actual
                    .parameters
                    .iter()
                    .zip(&expected.parameters)
                    .all(|(a, e)| value_subtype(types, type_ids, *e, *a))
                && actual
                    .results
                    .iter()
                    .zip(&expected.results)
                    .all(|(a, e)| value_subtype(types, type_ids, *a, *e))
        }
        (CompositeType::Struct(actual), CompositeType::Struct(expected)) => {
            actual.len() >= expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(a, e)| field_subtype(types, type_ids, *a, *e))
        }
        (CompositeType::Array(actual), CompositeType::Array(expected)) => {
            field_subtype(types, type_ids, *actual, *expected)
        }
        _ => false,
    }
}

fn field_subtype(
    types: &[SubType],
    type_ids: &[String],
    actual: FieldType,
    expected: FieldType,
) -> bool {
    if actual.mutable != expected.mutable {
        return false;
    }
    match (actual.storage_type, expected.storage_type) {
        (StorageType::Value(actual_value), StorageType::Value(expected_value))
            if !actual.mutable =>
        {
            value_subtype(types, type_ids, actual_value, expected_value)
        }
        (actual, expected) => actual == expected,
    }
}

fn storage_subtype(
    types: &[SubType],
    type_ids: &[String],
    actual: StorageType,
    expected: StorageType,
) -> bool {
    match (actual, expected) {
        (StorageType::Value(actual), StorageType::Value(expected)) => {
            value_subtype(types, type_ids, actual, expected)
        }
        _ => actual == expected,
    }
}

fn validate_limits(limits: Limits, maximum: u64) -> core::result::Result<(), ValidationErrorKind> {
    if limits.min > maximum
        || limits
            .max
            .is_some_and(|max| max > maximum || limits.min > max)
    {
        Err(ValidationErrorKind::InvalidLimits)
    } else {
        Ok(())
    }
}

fn validate_table_type(table: &TableType) -> core::result::Result<(), ValidationErrorKind> {
    if validate_value_type(ValueType::Reference(table.element_type)).is_err() {
        return Err(ValidationErrorKind::InvalidTableElementType);
    }
    validate_limits(
        table.limits,
        match table.index_type {
            IndexType::I32 => u64::from(u32::MAX),
            IndexType::I64 => u64::MAX,
        },
    )
}

fn validate_table_type_in(
    table: &TableType,
    types: &[SubType],
) -> core::result::Result<(), ValidationErrorKind> {
    validate_value_type_in(ValueType::Reference(table.element_type), types)
        .map_err(|_| ValidationErrorKind::InvalidTableElementType)?;
    validate_table_type(table)
}

fn validate_memory_type(memory: &MemoryType) -> core::result::Result<(), ValidationErrorKind> {
    if (memory.shared && memory.limits.max.is_none()) || memory.page_size_log2.is_some() {
        return Err(ValidationErrorKind::InvalidLimits);
    }
    validate_limits(
        memory.limits,
        match memory.index_type {
            IndexType::I32 => MAX_MEMORY_PAGES,
            IndexType::I64 => MAX_MEMORY64_PAGES,
        },
    )
}

fn validate_tag_type(
    types: &[SubType],
    index: u32,
) -> core::result::Result<FunctionType, ValidationErrorKind> {
    let Some(function_type) = function_type_at(types, index).cloned() else {
        return Err(ValidationErrorKind::UnknownIndex {
            space: IndexSpace::Type,
            index,
        });
    };
    if !function_type.results.is_empty() {
        return Err(ValidationErrorKind::InvalidTagType);
    }
    Ok(function_type)
}

fn validate_global_type_in(
    global: &GlobalType,
    types: &[SubType],
) -> core::result::Result<(), ValidationErrorKind> {
    validate_value_type_in(global.value_type, types)
}

fn validate_function(
    function: &Function,
    context: &ModuleContext,
    function_index: usize,
) -> Result<()> {
    let validation_context = ValidationContext::Function(to_u32(function_index));
    let function_type =
        function_type_at(&context.types, function.type_index.as_u32()).ok_or_else(|| {
            unknown(
                validation_context.clone(),
                IndexSpace::Type,
                function.type_index.as_u32(),
            )
        })?;
    for declaration in &function.locals {
        validate_value_type_in(declaration.value_type, &context.types)
            .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
    }
    let locals = LocalContext::new(&function_type.parameters, &function.locals)
        .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
    let mut validator =
        InstructionValidator::new(context, locals, &function_type.results, validation_context);
    validator.validate_instructions(&function.body)?;
    validator.finish_function()
}

struct LocalContext<'a> {
    parameters: &'a [ValueType],
    declarations: &'a [LocalDeclaration],
}

impl<'a> LocalContext<'a> {
    fn new(
        parameters: &'a [ValueType],
        declarations: &'a [LocalDeclaration],
    ) -> core::result::Result<Self, ValidationErrorKind> {
        for declaration in declarations {
            validate_value_type(declaration.value_type)?;
        }
        let parameter_count = u64::try_from(parameters.len()).unwrap_or(u64::MAX);
        let total = declarations
            .iter()
            .try_fold(parameter_count, |count, declaration| {
                count.checked_add(u64::from(declaration.count))
            });
        let Some(total) = total else {
            return Err(ValidationErrorKind::TooManyLocals);
        };
        if total > u64::from(u32::MAX) {
            return Err(ValidationErrorKind::TooManyLocals);
        }
        Ok(Self {
            parameters,
            declarations,
        })
    }

    fn get(&self, index: u32) -> Option<ValueType> {
        let parameter_count = u32::try_from(self.parameters.len()).ok()?;
        if index < parameter_count {
            return self.parameters.get(to_usize(index)).copied();
        }
        let mut remaining = u64::from(index) - u64::from(parameter_count);
        for declaration in self.declarations {
            if remaining < u64::from(declaration.count) {
                return Some(declaration.value_type);
            }
            remaining -= u64::from(declaration.count);
        }
        None
    }
}

#[derive(Clone, Copy)]
enum OperandType {
    Known(ValueType),
    Unknown,
}

#[derive(Clone)]
struct ControlFrame {
    height: usize,
    end_types: Vec<ValueType>,
    label_types: Vec<ValueType>,
    unreachable: bool,
}

struct InstructionValidator<'a> {
    module: &'a ModuleContext,
    locals: LocalContext<'a>,
    operands: Vec<OperandType>,
    controls: Vec<ControlFrame>,
    context: ValidationContext,
    initialized_locals: HashSet<u32>,
}

impl<'a> InstructionValidator<'a> {
    fn new(
        module: &'a ModuleContext,
        locals: LocalContext<'a>,
        results: &[ValueType],
        context: ValidationContext,
    ) -> Self {
        let mut initialized_locals = HashSet::new();
        for index in 0..locals.parameters.len() {
            initialized_locals.insert(to_u32(index));
        }
        let mut index = to_u32(locals.parameters.len());
        for declaration in locals.declarations {
            if is_defaultable(declaration.value_type) {
                for offset in 0..declaration.count {
                    initialized_locals.insert(index.saturating_add(offset));
                }
            }
            index = index.saturating_add(declaration.count);
        }
        Self {
            module,
            locals,
            operands: Vec::new(),
            controls: vec![ControlFrame {
                height: 0,
                end_types: results.to_vec(),
                label_types: results.to_vec(),
                unreachable: false,
            }],
            context,
            initialized_locals,
        }
    }

    fn validate_instructions(&mut self, instructions: &[Instruction]) -> Result<()> {
        for (index, instruction) in instructions.iter().enumerate() {
            if let Err(mut error) = self.validate_instruction(instruction) {
                error.prepend_instruction(index);
                return Err(error);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn validate_instruction(&mut self, instruction: &Instruction) -> Result<()> {
        match instruction {
            Instruction::Simple(opcode) => self.validate_simple(opcode.byte())?,
            Instruction::Block(block_type, body) => {
                let initialized = self.initialized_locals.clone();
                let signature = self.block_signature(*block_type)?;
                self.pop_types(&signature.parameters)?;
                self.push_control(signature.results.clone(), signature.results.clone());
                self.push_types(&signature.parameters);
                self.validate_instructions(body)?;
                self.pop_control()?;
                self.initialized_locals = initialized;
            }
            Instruction::Loop(block_type, body) => {
                let initialized = self.initialized_locals.clone();
                let signature = self.block_signature(*block_type)?;
                self.pop_types(&signature.parameters)?;
                self.push_control(signature.results.clone(), signature.parameters.clone());
                self.push_types(&signature.parameters);
                self.validate_instructions(body)?;
                self.pop_control()?;
                self.initialized_locals = initialized;
            }
            Instruction::If {
                block_type,
                then_instructions,
                else_instructions,
            } => {
                self.pop_expected(I32)?;
                let signature = self.block_signature(*block_type)?;
                self.pop_types(&signature.parameters)?;
                if else_instructions.is_empty() && signature.parameters != signature.results {
                    return self.error(ValidationErrorKind::MissingElse);
                }
                let base_operands = self.operands.clone();
                let base_controls = self.controls.clone();
                let base_initialized = self.initialized_locals.clone();
                self.push_control(signature.results.clone(), signature.results.clone());
                self.push_types(&signature.parameters);
                self.validate_instructions(then_instructions)?;
                self.pop_control()?;
                let then_operands = self.operands.clone();

                self.operands = base_operands;
                self.controls = base_controls;
                self.initialized_locals = base_initialized.clone();
                self.push_control(signature.results.clone(), signature.results);
                self.push_types(&signature.parameters);
                self.validate_instructions(else_instructions)?;
                self.pop_control()?;
                self.operands = then_operands;
                self.initialized_locals = base_initialized;
            }
            Instruction::Branch(label) => {
                let label_types = self.label_types(label.as_u32())?;
                self.pop_types(&label_types)?;
                self.mark_unreachable();
            }
            Instruction::BranchIf(label) => {
                self.pop_expected(I32)?;
                let label_types = self.label_types(label.as_u32())?;
                self.pop_types(&label_types)?;
                self.push_types(&label_types);
            }
            Instruction::BranchTable { targets, default } => {
                let default_types = self.label_types(default.as_u32())?;
                self.pop_expected(I32)?;
                for target in targets {
                    let target_types = self.label_types(target.as_u32())?;
                    if target_types.len() != default_types.len() {
                        let expected = default_types.first().copied().unwrap_or(I32);
                        let actual = target_types.first().copied();
                        return self.error(ValidationErrorKind::TypeMismatch { expected, actual });
                    }
                    let values = self.pop_types_preserving_unknown(&target_types)?;
                    self.operands.extend(values);
                }
                self.pop_types(&default_types)?;
                self.mark_unreachable();
            }
            Instruction::Call(function) => {
                let function_type = self.function_type(function.as_u32())?.clone();
                self.pop_types(&function_type.parameters)?;
                self.push_types(&function_type.results);
            }
            Instruction::CallReference(type_index) => {
                let function_type = self.type_at(type_index.as_u32())?.clone();
                self.pop_expected(ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Concrete(*type_index),
                )))?;
                self.pop_types(&function_type.parameters)?;
                self.push_types(&function_type.results);
            }
            Instruction::CallIndirect {
                type_index,
                table_index,
            } => {
                let table = *self.table(table_index.as_u32())?;
                if !heap_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    table.element_type.heap_type(),
                    HeapType::Abstract(AbstractHeapType::Func),
                ) {
                    return self.error(ValidationErrorKind::InvalidTableElementType);
                }
                let table_index_type = table.index_type;
                let function_type = self.type_at(type_index.as_u32())?.clone();
                self.pop_expected(address_value_type(table_index_type))?;
                self.pop_types(&function_type.parameters)?;
                self.push_types(&function_type.results);
            }
            Instruction::ReturnCall(function) => {
                let function_type = self.function_type(function.as_u32())?.clone();
                self.validate_tail_results(&function_type.results)?;
                self.pop_types(&function_type.parameters)?;
                self.mark_unreachable();
            }
            Instruction::ReturnCallIndirect {
                type_index,
                table_index,
            } => {
                let table = *self.table(table_index.as_u32())?;
                if !heap_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    table.element_type.heap_type(),
                    HeapType::Abstract(AbstractHeapType::Func),
                ) {
                    return self.error(ValidationErrorKind::InvalidTableElementType);
                }
                let table_index_type = table.index_type;
                let function_type = self.type_at(type_index.as_u32())?.clone();
                self.validate_tail_results(&function_type.results)?;
                self.pop_expected(address_value_type(table_index_type))?;
                self.pop_types(&function_type.parameters)?;
                self.mark_unreachable();
            }
            Instruction::ReturnCallReference(type_index) => {
                let function_type = self.type_at(type_index.as_u32())?.clone();
                self.validate_tail_results(&function_type.results)?;
                self.pop_expected(ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Concrete(*type_index),
                )))?;
                self.pop_types(&function_type.parameters)?;
                self.mark_unreachable();
            }
            Instruction::Throw(tag) => {
                let tag_type = self.tag(tag.as_u32())?.clone();
                self.pop_types(&tag_type.parameters)?;
                self.mark_unreachable();
            }
            Instruction::ThrowReference => {
                self.pop_expected(EXNREF)?;
                self.mark_unreachable();
            }
            Instruction::TryTable {
                block_type,
                catches,
                body,
            } => {
                let initialized = self.initialized_locals.clone();
                let signature = self.block_signature(*block_type)?;
                self.pop_types(&signature.parameters)?;
                for catch in catches {
                    self.validate_catch(*catch)?;
                }
                self.push_control(signature.results.clone(), signature.results.clone());
                self.push_types(&signature.parameters);
                self.validate_instructions(body)?;
                self.pop_control()?;
                self.initialized_locals = initialized;
            }
            Instruction::LocalGet(index) => {
                if !self.initialized_locals.contains(&index.as_u32()) {
                    return self.error(ValidationErrorKind::UninitializedLocal {
                        index: index.as_u32(),
                    });
                }
                let value_type = self.local(index.as_u32())?;
                self.push(value_type);
            }
            Instruction::LocalSet(index) => {
                let value_type = self.local(index.as_u32())?;
                self.pop_expected(value_type)?;
                self.initialized_locals.insert(index.as_u32());
            }
            Instruction::LocalTee(index) => {
                let value_type = self.local(index.as_u32())?;
                self.pop_expected(value_type)?;
                self.push(value_type);
                self.initialized_locals.insert(index.as_u32());
            }
            Instruction::TypedSelect(types) => {
                let [value_type] = types.as_slice() else {
                    return self.error(ValidationErrorKind::InvalidTypedSelect);
                };
                validate_value_type_in(*value_type, &self.module.types)
                    .map_err(|kind| ValidationError::new(self.context.clone(), kind))?;
                self.pop_expected(I32)?;
                self.pop_expected(*value_type)?;
                self.pop_expected(*value_type)?;
                self.push(*value_type);
            }
            Instruction::GlobalGet(index) => {
                let global = self.global(index.as_u32())?;
                self.push(global.value_type);
            }
            Instruction::GlobalSet(index) => {
                let global = *self.global(index.as_u32())?;
                if global.mutability != Mutability::Variable {
                    return self.error(ValidationErrorKind::ImmutableGlobal {
                        index: index.as_u32(),
                    });
                }
                self.pop_expected(global.value_type)?;
            }
            Instruction::TableGet(index) => {
                let table = *self.table(index.as_u32())?;
                let value_type = ValueType::Reference(table.element_type);
                self.pop_expected(address_value_type(table.index_type))?;
                self.push(value_type);
            }
            Instruction::TableSet(index) => {
                let table = *self.table(index.as_u32())?;
                let value_type = ValueType::Reference(table.element_type);
                self.pop_expected(value_type)?;
                self.pop_expected(address_value_type(table.index_type))?;
            }
            Instruction::MemoryAccess { opcode, argument } => {
                self.validate_memory_access(*opcode, *argument)?;
            }
            Instruction::AtomicMemory { opcode, argument } => {
                self.validate_atomic_memory(*opcode, *argument)?;
            }
            Instruction::AtomicFence => {}
            Instruction::AtomicWait { wide, argument } => {
                self.validate_atomic_wait_notify(Some(*wide), *argument)?;
            }
            Instruction::AtomicNotify(argument) => {
                self.validate_atomic_wait_notify(None, *argument)?;
            }
            Instruction::MemorySize(index) => {
                let address_type = address_value_type(self.memory(index.as_u32())?.index_type);
                self.push(address_type);
            }
            Instruction::MemoryGrow(index) => {
                let address_type = address_value_type(self.memory(index.as_u32())?.index_type);
                self.pop_expected(address_type)?;
                self.push(address_type);
            }
            Instruction::MemoryCopy {
                destination,
                source,
            } => {
                let destination_type = self.memory(destination.as_u32())?.index_type;
                let source_type = self.memory(source.as_u32())?.index_type;
                let length_type =
                    if destination_type == IndexType::I64 && source_type == IndexType::I64 {
                        I64
                    } else {
                        I32
                    };
                self.pop_expected(length_type)?;
                self.pop_expected(address_value_type(source_type))?;
                self.pop_expected(address_value_type(destination_type))?;
            }
            Instruction::MemoryFill(index) => {
                let address_type = address_value_type(self.memory(index.as_u32())?.index_type);
                self.pop_expected(address_type)?;
                self.pop_expected(I32)?;
                self.pop_expected(address_type)?;
            }
            Instruction::MemoryInit { data, memory } => {
                let address_type = address_value_type(self.memory(memory.as_u32())?.index_type);
                self.data(data.as_u32())?;
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(address_type)?;
            }
            Instruction::DataDrop(index) => {
                self.data(index.as_u32())?;
            }
            Instruction::TableCopy {
                destination,
                source,
            } => {
                let destination_table = *self.table(destination.as_u32())?;
                let source_table = *self.table(source.as_u32())?;
                let destination_type = destination_table.element_type;
                let source_type = source_table.element_type;
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    ValueType::Reference(source_type),
                    ValueType::Reference(destination_type),
                ) {
                    return self.error(ValidationErrorKind::InvalidTableElementType);
                }
                let length_type = if destination_table.index_type == IndexType::I64
                    && source_table.index_type == IndexType::I64
                {
                    I64
                } else {
                    I32
                };
                self.pop_expected(length_type)?;
                self.pop_expected(address_value_type(source_table.index_type))?;
                self.pop_expected(address_value_type(destination_table.index_type))?;
            }
            Instruction::TableFill(index) => {
                let table = *self.table(index.as_u32())?;
                let value_type = ValueType::Reference(table.element_type);
                let address_type = address_value_type(table.index_type);
                self.pop_expected(address_type)?;
                self.pop_expected(value_type)?;
                self.pop_expected(address_type)?;
            }
            Instruction::TableGrow(index) => {
                let table = *self.table(index.as_u32())?;
                let value_type = ValueType::Reference(table.element_type);
                let address_type = address_value_type(table.index_type);
                self.pop_expected(address_type)?;
                self.pop_expected(value_type)?;
                self.push(address_type);
            }
            Instruction::TableSize(index) => {
                let index_type = self.table(index.as_u32())?.index_type;
                self.push(address_value_type(index_type));
            }
            Instruction::TableInit { element, table } => {
                let table = *self.table(table.as_u32())?;
                let table_type = table.element_type;
                let element_type = self.element(element.as_u32())?;
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    ValueType::Reference(element_type),
                    ValueType::Reference(table_type),
                ) {
                    return self.error(ValidationErrorKind::InvalidTableElementType);
                }
                let address_type = address_value_type(table.index_type);
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(address_type)?;
            }
            Instruction::ElementDrop(index) => {
                self.element(index.as_u32())?;
            }
            Instruction::TruncateSaturating(opcode) => match opcode {
                0..=1 => self.unary(F32, I32)?,
                2..=3 => self.unary(F64, I32)?,
                4..=5 => self.unary(F32, I64)?,
                6..=7 => self.unary(F64, I64)?,
                _ => return self.error(ValidationErrorKind::UnsupportedInstruction),
            },
            Instruction::ReferenceNull(heap_type) => {
                let reference = ReferenceType::new(true, *heap_type);
                validate_value_type_in(ValueType::Reference(reference), &self.module.types)
                    .map_err(|kind| ValidationError::new(self.context.clone(), kind))?;
                self.push(ValueType::Reference(reference));
            }
            Instruction::ReferenceIsNull => {
                let operand = self.pop_any()?;
                if let OperandType::Known(ValueType::Reference(_)) | OperandType::Unknown = operand
                {
                    self.push(I32);
                } else {
                    return self.error(ValidationErrorKind::UnsupportedInstruction);
                }
            }
            Instruction::ReferenceFunction(index) => {
                self.function_type(index.as_u32())?;
                if !self.module.declared_functions.contains(&index.as_u32()) {
                    return self.error(ValidationErrorKind::InvalidConstantExpression);
                }
                let type_index = self
                    .module
                    .function_type_indices
                    .get(to_usize(index.as_u32()))
                    .copied()
                    .ok_or_else(|| {
                        unknown(self.context.clone(), IndexSpace::Function, index.as_u32())
                    })?;
                self.push(ValueType::Reference(ReferenceType::new(
                    false,
                    HeapType::Concrete(type_index),
                )));
            }
            Instruction::ReferenceEqual => {
                let eq = ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Abstract(AbstractHeapType::Eq),
                ));
                self.pop_expected(eq)?;
                self.pop_expected(eq)?;
                self.push(I32);
            }
            Instruction::ReferenceAsNonNull => match self.pop_any()? {
                OperandType::Known(ValueType::Reference(reference)) => self.push(
                    ValueType::Reference(ReferenceType::new(false, reference.heap_type())),
                ),
                OperandType::Unknown => self.operands.push(OperandType::Unknown),
                OperandType::Known(actual) => {
                    return self.error(ValidationErrorKind::TypeMismatch {
                        expected: ValueType::Reference(ReferenceType::FUNC_REF),
                        actual: Some(actual),
                    });
                }
            },
            Instruction::BranchOnNull(label) | Instruction::BranchOnNonNull(label) => {
                let operand = self.pop_any()?;
                let reference = match operand {
                    OperandType::Known(ValueType::Reference(reference)) => Some(reference),
                    OperandType::Unknown => None,
                    OperandType::Known(actual) => {
                        return self.error(ValidationErrorKind::TypeMismatch {
                            expected: ValueType::Reference(ReferenceType::FUNC_REF),
                            actual: Some(actual),
                        });
                    }
                };
                let label_types = self.label_types(label.as_u32())?;
                if matches!(instruction, Instruction::BranchOnNull(_)) {
                    self.pop_types(&label_types)?;
                    self.push_types(&label_types);
                    if let Some(reference) = reference {
                        self.push(ValueType::Reference(ReferenceType::new(
                            false,
                            reference.heap_type(),
                        )));
                    } else {
                        self.operands.push(OperandType::Unknown);
                    }
                } else {
                    let Some((branch_reference, prefix)) = label_types.split_last() else {
                        return self.error(ValidationErrorKind::TypeMismatch {
                            expected: ValueType::Reference(
                                reference.unwrap_or(ReferenceType::FUNC_REF),
                            ),
                            actual: None,
                        });
                    };
                    if let Some(reference) = reference {
                        let required =
                            ValueType::Reference(ReferenceType::new(false, reference.heap_type()));
                        if !value_subtype(
                            &self.module.types,
                            &self.module.type_ids,
                            required,
                            *branch_reference,
                        ) {
                            return self.error(ValidationErrorKind::TypeMismatch {
                                expected: *branch_reference,
                                actual: Some(required),
                            });
                        }
                    }
                    self.pop_types(prefix)?;
                    self.push_types(prefix);
                }
            }
            Instruction::ReferenceTest(target) => {
                self.validate_reference_type(*target)?;
                self.pop_reference()?;
                self.push(I32);
            }
            Instruction::ReferenceCast(target) => {
                self.validate_reference_type(*target)?;
                self.pop_reference()?;
                self.push(ValueType::Reference(*target));
            }
            Instruction::BranchOnCast {
                label,
                source,
                target,
                on_failure,
            } => {
                self.validate_reference_type(*source)?;
                self.validate_reference_type(*target)?;
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    ValueType::Reference(*target),
                    ValueType::Reference(*source),
                ) {
                    return self.error(ValidationErrorKind::TypeMismatch {
                        expected: ValueType::Reference(*source),
                        actual: Some(ValueType::Reference(*target)),
                    });
                }
                self.pop_expected(ValueType::Reference(*source))?;
                let label_types = self.label_types(label.as_u32())?;
                let Some((branch_reference, prefix)) = label_types.split_last() else {
                    return self.error(ValidationErrorKind::TypeMismatch {
                        expected: ValueType::Reference(*target),
                        actual: None,
                    });
                };
                let difference = ReferenceType::new(
                    source.is_nullable() && !target.is_nullable(),
                    source.heap_type(),
                );
                let branch_type = if *on_failure { difference } else { *target };
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    ValueType::Reference(branch_type),
                    *branch_reference,
                ) {
                    return self.error(ValidationErrorKind::TypeMismatch {
                        expected: *branch_reference,
                        actual: Some(ValueType::Reference(branch_type)),
                    });
                }
                self.pop_types(prefix)?;
                self.push_types(prefix);
                self.push(ValueType::Reference(if *on_failure {
                    *target
                } else {
                    difference
                }));
            }
            Instruction::StructNew(type_index) => {
                let fields = self.struct_fields(type_index.as_u32())?.to_vec();
                for field in fields.iter().rev() {
                    self.pop_expected(storage_value_type(field.storage_type))?;
                }
                self.push(concrete_reference(*type_index));
            }
            Instruction::StructNewDefault(type_index) => {
                let fields = self.struct_fields(type_index.as_u32())?;
                if fields
                    .iter()
                    .any(|field| !storage_defaultable(field.storage_type))
                {
                    return self.error(ValidationErrorKind::NonDefaultableField);
                }
                self.push(concrete_reference(*type_index));
            }
            Instruction::StructGet {
                type_index,
                field_index,
                signedness,
            } => {
                let field = self.struct_field(type_index.as_u32(), *field_index)?;
                validate_packed_access(field.storage_type, *signedness)
                    .map_err(|kind| ValidationError::new(self.context.clone(), kind))?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
                self.push(storage_value_type(field.storage_type));
            }
            Instruction::StructSet {
                type_index,
                field_index,
            } => {
                let field = self.struct_field(type_index.as_u32(), *field_index)?;
                if !field.mutable {
                    return self.error(ValidationErrorKind::ImmutableField);
                }
                self.pop_expected(storage_value_type(field.storage_type))?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
            }
            Instruction::ArrayNew(type_index) => {
                let field = self.array_field(type_index.as_u32())?;
                self.pop_expected(I32)?;
                self.pop_expected(storage_value_type(field.storage_type))?;
                self.push(concrete_reference(*type_index));
            }
            Instruction::ArrayNewDefault(type_index) => {
                let field = self.array_field(type_index.as_u32())?;
                if !storage_defaultable(field.storage_type) {
                    return self.error(ValidationErrorKind::NonDefaultableField);
                }
                self.pop_expected(I32)?;
                self.push(concrete_reference(*type_index));
            }
            Instruction::ArrayNewFixed { type_index, length } => {
                let field = self.array_field(type_index.as_u32())?;
                for _ in 0..*length {
                    self.pop_expected(storage_value_type(field.storage_type))?;
                }
                self.push(concrete_reference(*type_index));
            }
            Instruction::ArrayGet {
                type_index,
                signedness,
            } => {
                let field = self.array_field(type_index.as_u32())?;
                validate_packed_access(field.storage_type, *signedness)
                    .map_err(|kind| ValidationError::new(self.context.clone(), kind))?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
                self.push(storage_value_type(field.storage_type));
            }
            Instruction::ArraySet(type_index) => {
                let field = self.array_field(type_index.as_u32())?;
                if !field.mutable {
                    return self.error(ValidationErrorKind::ImmutableField);
                }
                self.pop_expected(storage_value_type(field.storage_type))?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
            }
            Instruction::ArrayLength => {
                self.pop_reference()?;
                self.push(I32);
            }
            Instruction::ArrayFill(type_index) => {
                let field = self.array_field(type_index.as_u32())?;
                if !field.mutable {
                    return self.error(ValidationErrorKind::ImmutableField);
                }
                self.pop_expected(I32)?;
                self.pop_expected(storage_value_type(field.storage_type))?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
            }
            Instruction::ArrayCopy {
                destination,
                source,
            } => {
                let destination_field = self.array_field(destination.as_u32())?;
                let source_field = self.array_field(source.as_u32())?;
                if !destination_field.mutable
                    || !storage_subtype(
                        &self.module.types,
                        &self.module.type_ids,
                        source_field.storage_type,
                        destination_field.storage_type,
                    )
                {
                    return self.error(ValidationErrorKind::ImmutableField);
                }
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*source))?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*destination))?;
            }
            Instruction::ArrayNewData { type_index, data } => {
                let field = self.array_field(type_index.as_u32())?;
                if !storage_allows_data(field.storage_type) {
                    return self.error(ValidationErrorKind::InvalidCompositeType);
                }
                self.data(data.as_u32())?;
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.push(concrete_reference(*type_index));
            }
            Instruction::ArrayNewElement {
                type_index,
                element,
            } => {
                let field = self.array_field(type_index.as_u32())?;
                let element_type = self.element(element.as_u32())?;
                let StorageType::Value(ValueType::Reference(field_type)) = field.storage_type
                else {
                    return self.error(ValidationErrorKind::InvalidCompositeType);
                };
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    ValueType::Reference(element_type),
                    ValueType::Reference(field_type),
                ) {
                    return self.error(ValidationErrorKind::InvalidCompositeType);
                }
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.push(concrete_reference(*type_index));
            }
            Instruction::ArrayInitData { type_index, data } => {
                let field = self.array_field(type_index.as_u32())?;
                if !field.mutable {
                    return self.error(ValidationErrorKind::ImmutableField);
                }
                if !storage_allows_data(field.storage_type) {
                    return self.error(ValidationErrorKind::InvalidCompositeType);
                }
                self.data(data.as_u32())?;
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
            }
            Instruction::ArrayInitElement {
                type_index,
                element,
            } => {
                let field = self.array_field(type_index.as_u32())?;
                if !field.mutable {
                    return self.error(ValidationErrorKind::ImmutableField);
                }
                let element_type = self.element(element.as_u32())?;
                let StorageType::Value(ValueType::Reference(field_type)) = field.storage_type
                else {
                    return self.error(ValidationErrorKind::InvalidCompositeType);
                };
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    ValueType::Reference(element_type),
                    ValueType::Reference(field_type),
                ) {
                    return self.error(ValidationErrorKind::InvalidCompositeType);
                }
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(I32)?;
                self.pop_expected(nullable_concrete_reference(*type_index))?;
            }
            Instruction::ReferenceI31 => self.unary(
                I32,
                ValueType::Reference(ReferenceType::new(
                    false,
                    HeapType::Abstract(AbstractHeapType::I31),
                )),
            )?,
            Instruction::I31Get(_) => self.unary(
                ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Abstract(AbstractHeapType::I31),
                )),
                I32,
            )?,
            Instruction::AnyConvertExtern => {
                self.pop_expected(ValueType::Reference(ReferenceType::EXTERN_REF))?;
                self.push(ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Abstract(AbstractHeapType::Any),
                )));
            }
            Instruction::ExternConvertAny => {
                self.pop_expected(ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Abstract(AbstractHeapType::Any),
                )))?;
                self.push(ValueType::Reference(ReferenceType::EXTERN_REF));
            }
            Instruction::I32Constant(_) => self.push(I32),
            Instruction::I64Constant(_) => self.push(I64),
            Instruction::F32Constant(_) => self.push(F32),
            Instruction::F64Constant(_) => self.push(F64),
            Instruction::Vector { opcode, immediate } => {
                self.validate_vector(*opcode, immediate)?;
            }
            _ => return self.error(ValidationErrorKind::UnsupportedInstruction),
        }
        Ok(())
    }

    fn validate_simple(&mut self, opcode: u8) -> Result<()> {
        match opcode {
            0x00 => self.mark_unreachable(),
            0x01 => {}
            0x0f => {
                let results = self.controls[0].label_types.clone();
                self.pop_types(&results)?;
                self.mark_unreachable();
            }
            0x1a => {
                self.pop_any()?;
            }
            0x1b => self.validate_select()?,
            0x45 => self.unary(I32, I32)?,
            0x46..=0x4f => self.binary(I32, I32)?,
            0x50 => self.unary(I64, I32)?,
            0x51..=0x5a => self.binary(I64, I32)?,
            0x5b..=0x60 => self.binary(F32, I32)?,
            0x61..=0x66 => self.binary(F64, I32)?,
            0x67..=0x69 => self.unary(I32, I32)?,
            0x6a..=0x78 => self.binary(I32, I32)?,
            0x79..=0x7b => self.unary(I64, I64)?,
            0x7c..=0x8a => self.binary(I64, I64)?,
            0x8b..=0x91 => self.unary(F32, F32)?,
            0x92..=0x98 => self.binary(F32, F32)?,
            0x99..=0x9f => self.unary(F64, F64)?,
            0xa0..=0xa6 => self.binary(F64, F64)?,
            0xa7 => self.unary(I64, I32)?,
            0xa8..=0xa9 => self.unary(F32, I32)?,
            0xaa..=0xab => self.unary(F64, I32)?,
            0xac..=0xad => self.unary(I32, I64)?,
            0xae..=0xaf => self.unary(F32, I64)?,
            0xb0..=0xb1 => self.unary(F64, I64)?,
            0xb2..=0xb3 => self.unary(I32, F32)?,
            0xb4..=0xb5 => self.unary(I64, F32)?,
            0xb6 => self.unary(F64, F32)?,
            0xb7..=0xb8 => self.unary(I32, F64)?,
            0xb9..=0xba => self.unary(I64, F64)?,
            0xbb => self.unary(F32, F64)?,
            0xbc => self.unary(F32, I32)?,
            0xbd => self.unary(F64, I64)?,
            0xbe => self.unary(I32, F32)?,
            0xbf => self.unary(I64, F64)?,
            0xc0..=0xc1 => self.unary(I32, I32)?,
            0xc2..=0xc4 => self.unary(I64, I64)?,
            _ => unreachable!("SimpleOpcode guarantees a supported opcode"),
        }
        Ok(())
    }

    fn validate_select(&mut self) -> Result<()> {
        self.pop_expected(I32)?;
        let right = self.pop_any()?;
        let left = self.pop_any()?;
        let result = match (left, right) {
            (OperandType::Known(left), OperandType::Known(right))
                if left == right && matches!(left, ValueType::Number(_) | ValueType::Vector(_)) =>
            {
                OperandType::Known(left)
            }
            (OperandType::Known(left), OperandType::Unknown)
            | (OperandType::Unknown, OperandType::Known(left)) => OperandType::Known(left),
            (OperandType::Unknown, OperandType::Unknown) => OperandType::Unknown,
            (OperandType::Known(expected), OperandType::Known(actual)) => {
                return self.error(ValidationErrorKind::TypeMismatch {
                    expected,
                    actual: Some(actual),
                });
            }
        };
        self.operands.push(result);
        Ok(())
    }

    fn validate_memory_access(&mut self, opcode: u8, argument: MemoryArgument) -> Result<()> {
        if !(0x28..=0x3e).contains(&opcode) {
            return self.error(ValidationErrorKind::UnsupportedInstruction);
        }
        let memory_type = *self.memory(argument.memory.as_u32())?;
        if memory_type.index_type == IndexType::I32 && argument.offset > u64::from(u32::MAX) {
            return self.error(ValidationErrorKind::MemoryOffsetTooLarge {
                offset: argument.offset,
            });
        }
        let address_type = address_value_type(memory_type.index_type);
        let maximum = natural_alignment(opcode);
        if argument.align > maximum {
            return self.error(ValidationErrorKind::AlignmentTooLarge {
                align: argument.align,
                maximum,
            });
        }
        let value_type = memory_value_type(opcode);
        if opcode >= 0x36 {
            self.pop_expected(value_type)?;
            self.pop_expected(address_type)?;
        } else {
            self.pop_expected(address_type)?;
            self.push(value_type);
        }
        Ok(())
    }

    fn validate_atomic_wait_notify(
        &mut self,
        wide: Option<bool>,
        argument: MemoryArgument,
    ) -> Result<()> {
        let memory = *self.memory(argument.memory.as_u32())?;
        if memory.index_type == IndexType::I32 && argument.offset > u64::from(u32::MAX) {
            return self.error(ValidationErrorKind::MemoryOffsetTooLarge {
                offset: argument.offset,
            });
        }
        let required = if wide == Some(true) { 3 } else { 2 };
        if argument.align != required {
            return self.error(ValidationErrorKind::InvalidAtomicAlignment {
                align: argument.align,
                required,
            });
        }
        if let Some(wide) = wide {
            self.pop_expected(I64)?;
            self.pop_expected(if wide { I64 } else { I32 })?;
        } else {
            self.pop_expected(I32)?;
        }
        self.pop_expected(address_value_type(memory.index_type))?;
        self.push(I32);
        Ok(())
    }

    fn validate_atomic_memory(
        &mut self,
        opcode: wasmd_types::AtomicOpcode,
        argument: MemoryArgument,
    ) -> Result<()> {
        use wasmd_types::AtomicOperation;
        let memory = *self.memory(argument.memory.as_u32())?;
        if memory.index_type == IndexType::I32 && argument.offset > u64::from(u32::MAX) {
            return self.error(ValidationErrorKind::MemoryOffsetTooLarge {
                offset: argument.offset,
            });
        }
        let natural = opcode.width().trailing_zeros();
        if argument.align != natural {
            return self.error(ValidationErrorKind::InvalidAtomicAlignment {
                align: argument.align,
                required: natural,
            });
        }
        if opcode.operation() != AtomicOperation::Load {
            self.pop_expected(opcode.value_type())?;
        }
        if opcode.operation() == AtomicOperation::CompareExchange {
            self.pop_expected(opcode.value_type())?;
        }
        self.pop_expected(address_value_type(memory.index_type))?;
        if opcode.operation() != AtomicOperation::Store {
            self.push(opcode.value_type());
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn validate_vector(&mut self, opcode: u32, immediate: &VectorImmediate) -> Result<()> {
        self.validate_vector_immediate(opcode, immediate)?;
        match opcode {
            0x00..=0x0a | 0x5c..=0x5d => {
                let address = self.vector_address_type(immediate)?;
                self.unary(address, V128)?;
            }
            0x0b => {
                let address = self.vector_address_type(immediate)?;
                self.pop_expected(V128)?;
                self.pop_expected(address)?;
            }
            0x0c => self.push(V128),
            0x0d..=0x0e
            | 0x23..=0x4c
            | 0x4e..=0x51
            | 0x65..=0x66
            | 0x6e..=0x73
            | 0x76..=0x79
            | 0x7b
            | 0x82
            | 0x85..=0x86
            | 0x8e..=0x93
            | 0x95..=0x9f
            | 0xae
            | 0xb1
            | 0xb5..=0xba
            | 0xbc..=0xbf
            | 0xce
            | 0xd1
            | 0xd5..=0xdf
            | 0xe4..=0xeb
            | 0xf0..=0xf7
            | 0x100
            | 0x10d..=0x112 => {
                self.binary(V128, V128)?;
            }
            0x0f..=0x11 => self.unary(I32, V128)?,
            0x12 => self.unary(I64, V128)?,
            0x13 => self.unary(F32, V128)?,
            0x14 => self.unary(F64, V128)?,
            0x15..=0x16 | 0x18..=0x19 | 0x1b => self.unary(V128, I32)?,
            0x17 | 0x1a | 0x1c => {
                self.pop_expected(I32)?;
                self.pop_expected(V128)?;
                self.push(V128);
            }
            0x1d => self.unary(V128, I64)?,
            0x1e => {
                self.pop_expected(I64)?;
                self.pop_expected(V128)?;
                self.push(V128);
            }
            0x1f => self.unary(V128, F32)?,
            0x20 => {
                self.pop_expected(F32)?;
                self.pop_expected(V128)?;
                self.push(V128);
            }
            0x21 => self.unary(V128, F64)?,
            0x22 => {
                self.pop_expected(F64)?;
                self.pop_expected(V128)?;
                self.push(V128);
            }
            0x4d
            | 0x5e..=0x62
            | 0x67..=0x6a
            | 0x74..=0x75
            | 0x7a
            | 0x7c..=0x81
            | 0x87..=0x8a
            | 0x94
            | 0xa0..=0xa1
            | 0xa7..=0xaa
            | 0xc0..=0xc1
            | 0xc7..=0xca
            | 0xe0..=0xe1
            | 0xe3
            | 0xec..=0xed
            | 0xef
            | 0xf8..=0xff
            | 0x101..=0x104 => self.unary(V128, V128)?,
            0x52 | 0x105..=0x10c | 0x113 => {
                self.pop_expected(V128)?;
                self.pop_expected(V128)?;
                self.pop_expected(V128)?;
                self.push(V128);
            }
            0x53 | 0x63..=0x64 | 0x83..=0x84 | 0xa3..=0xa4 | 0xc3..=0xc4 => {
                self.unary(V128, I32)?;
            }
            0x54..=0x57 => {
                let address = self.vector_address_type(immediate)?;
                self.pop_expected(V128)?;
                self.pop_expected(address)?;
                self.push(V128);
            }
            0x58..=0x5b => {
                let address = self.vector_address_type(immediate)?;
                self.pop_expected(V128)?;
                self.pop_expected(address)?;
            }
            0x6b..=0x6d | 0x8b..=0x8d | 0xab..=0xad | 0xcb..=0xcd => {
                self.pop_expected(I32)?;
                self.pop_expected(V128)?;
                self.push(V128);
            }
            _ => return self.error(ValidationErrorKind::UnsupportedInstruction),
        }
        Ok(())
    }

    fn validate_vector_immediate(&self, opcode: u32, immediate: &VectorImmediate) -> Result<()> {
        match (opcode, immediate) {
            (0x00..=0x0b | 0x5c..=0x5d, VectorImmediate::Memory(argument)) => {
                self.validate_vector_memory(opcode, *argument)?;
            }
            (0x0c, VectorImmediate::Bytes(_)) => {}
            (0x0d, VectorImmediate::Shuffle(lanes)) => {
                if let Some(lane) = lanes.iter().copied().find(|lane| *lane >= 32) {
                    return self.error(ValidationErrorKind::InvalidLaneIndex { lane, maximum: 32 });
                }
            }
            (0x15..=0x22, VectorImmediate::Lane(lane)) => {
                validate_lane(*lane, vector_lane_count(opcode), &self.context)?;
            }
            (0x54..=0x5b, VectorImmediate::MemoryLane { argument, lane }) => {
                self.validate_vector_memory(opcode, *argument)?;
                validate_lane(*lane, vector_lane_count(opcode), &self.context)?;
            }
            (_, VectorImmediate::None) if !matches!(opcode, 0x00..=0x0d | 0x15..=0x22 | 0x54..=0x5d) =>
                {}
            _ => return self.error(ValidationErrorKind::InvalidVectorImmediate),
        }
        Ok(())
    }

    fn validate_vector_memory(&self, opcode: u32, argument: MemoryArgument) -> Result<()> {
        let memory_type = self.memory(argument.memory.as_u32())?;
        if memory_type.index_type == IndexType::I32 && argument.offset > u64::from(u32::MAX) {
            return self.error(ValidationErrorKind::MemoryOffsetTooLarge {
                offset: argument.offset,
            });
        }
        let maximum = vector_natural_alignment(opcode);
        if argument.align > maximum {
            return self.error(ValidationErrorKind::AlignmentTooLarge {
                align: argument.align,
                maximum,
            });
        }
        Ok(())
    }

    fn vector_address_type(&self, immediate: &VectorImmediate) -> Result<ValueType> {
        let (VectorImmediate::Memory(argument) | VectorImmediate::MemoryLane { argument, .. }) =
            immediate
        else {
            return self.error(ValidationErrorKind::InvalidVectorImmediate);
        };
        Ok(address_value_type(
            self.memory(argument.memory.as_u32())?.index_type,
        ))
    }

    fn block_signature(&self, block_type: BlockType) -> Result<FunctionType> {
        match block_type {
            BlockType::Empty => Ok(FunctionType {
                parameters: Vec::new(),
                results: Vec::new(),
            }),
            BlockType::Value(value_type) => {
                validate_value_type_in(value_type, &self.module.types)
                    .map_err(|kind| ValidationError::new(self.context.clone(), kind))?;
                Ok(FunctionType {
                    parameters: Vec::new(),
                    results: vec![value_type],
                })
            }
            BlockType::Type(index) => self.type_at(index.as_u32()).cloned(),
        }
    }

    fn unary(&mut self, input: ValueType, output: ValueType) -> Result<()> {
        self.pop_expected(input)?;
        self.push(output);
        Ok(())
    }

    fn binary(&mut self, input: ValueType, output: ValueType) -> Result<()> {
        self.pop_expected(input)?;
        self.pop_expected(input)?;
        self.push(output);
        Ok(())
    }

    fn push_control(&mut self, end_types: Vec<ValueType>, label_types: Vec<ValueType>) {
        self.controls.push(ControlFrame {
            height: self.operands.len(),
            end_types,
            label_types,
            unreachable: false,
        });
    }

    fn pop_control(&mut self) -> Result<()> {
        let frame = self
            .controls
            .last()
            .cloned()
            .expect("function frame always exists");
        self.pop_types(&frame.end_types)?;
        if self.operands.len() != frame.height {
            return self.error(ValidationErrorKind::UnexpectedOperands {
                count: self.operands.len().saturating_sub(frame.height),
            });
        }
        self.controls.pop();
        self.operands.truncate(frame.height);
        self.push_types(&frame.end_types);
        Ok(())
    }

    fn finish_function(&mut self) -> Result<()> {
        self.pop_control()?;
        debug_assert!(self.controls.is_empty());
        Ok(())
    }

    fn mark_unreachable(&mut self) {
        let frame = self
            .controls
            .last_mut()
            .expect("function frame always exists");
        self.operands.truncate(frame.height);
        frame.unreachable = true;
    }

    fn pop_any(&mut self) -> Result<OperandType> {
        let frame = self.controls.last().expect("function frame always exists");
        if self.operands.len() == frame.height {
            if frame.unreachable {
                return Ok(OperandType::Unknown);
            }
            return Err(ValidationError::new(
                self.context.clone(),
                ValidationErrorKind::TypeMismatch {
                    expected: I32,
                    actual: None,
                },
            ));
        }
        self.operands.pop().ok_or_else(|| {
            ValidationError::new(
                self.context.clone(),
                ValidationErrorKind::TypeMismatch {
                    expected: I32,
                    actual: None,
                },
            )
        })
    }

    fn pop_expected(&mut self, expected: ValueType) -> Result<()> {
        if let OperandType::Known(actual) = self.pop_any()? {
            if !value_subtype(&self.module.types, &self.module.type_ids, actual, expected) {
                return self.error(ValidationErrorKind::TypeMismatch {
                    expected,
                    actual: Some(actual),
                });
            }
        }
        Ok(())
    }

    fn pop_reference(&mut self) -> Result<ReferenceType> {
        match self.pop_any()? {
            OperandType::Known(ValueType::Reference(reference)) => Ok(reference),
            OperandType::Unknown => Ok(ReferenceType::FUNC_REF),
            OperandType::Known(actual) => self.error(ValidationErrorKind::TypeMismatch {
                expected: ValueType::Reference(ReferenceType::new(
                    true,
                    HeapType::Abstract(AbstractHeapType::Any),
                )),
                actual: Some(actual),
            }),
        }
    }

    fn validate_reference_type(&self, reference: ReferenceType) -> Result<()> {
        validate_value_type_in(ValueType::Reference(reference), &self.module.types)
            .map_err(|kind| ValidationError::new(self.context.clone(), kind))
    }

    fn struct_fields(&self, index: u32) -> Result<&[FieldType]> {
        match self.sub_type(index)?.composite_type {
            CompositeType::Struct(ref fields) => Ok(fields),
            _ => self.error(ValidationErrorKind::InvalidCompositeType),
        }
    }

    fn struct_field(&self, index: u32, field: u32) -> Result<FieldType> {
        self.struct_fields(index)?
            .get(to_usize(field))
            .copied()
            .ok_or_else(|| {
                ValidationError::new(
                    self.context.clone(),
                    ValidationErrorKind::UnknownField { index: field },
                )
            })
    }

    fn array_field(&self, index: u32) -> Result<FieldType> {
        match self.sub_type(index)?.composite_type {
            CompositeType::Array(field) => Ok(field),
            _ => self.error(ValidationErrorKind::InvalidCompositeType),
        }
    }

    fn sub_type(&self, index: u32) -> Result<&SubType> {
        self.module
            .types
            .get(to_usize(index))
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Type, index))
    }

    fn pop_types(&mut self, types: &[ValueType]) -> Result<()> {
        for value_type in types.iter().rev() {
            self.pop_expected(*value_type)?;
        }
        Ok(())
    }

    fn pop_types_preserving_unknown(&mut self, types: &[ValueType]) -> Result<Vec<OperandType>> {
        let mut values = Vec::with_capacity(types.len());
        for expected in types.iter().rev() {
            let actual = self.pop_any()?;
            if let OperandType::Known(actual_type) = actual {
                if !value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    actual_type,
                    *expected,
                ) {
                    return self.error(ValidationErrorKind::TypeMismatch {
                        expected: *expected,
                        actual: Some(actual_type),
                    });
                }
            }
            values.push(actual);
        }
        values.reverse();
        Ok(values)
    }

    fn push(&mut self, value_type: ValueType) {
        self.operands.push(OperandType::Known(value_type));
    }

    fn push_types(&mut self, types: &[ValueType]) {
        for value_type in types {
            self.push(*value_type);
        }
    }

    fn local(&self, index: u32) -> Result<ValueType> {
        self.locals
            .get(index)
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Local, index))
    }

    fn type_at(&self, index: u32) -> Result<&FunctionType> {
        function_type_at(&self.module.types, index)
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Type, index))
    }

    fn function_type(&self, index: u32) -> Result<&FunctionType> {
        self.module
            .functions
            .get(to_usize(index))
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Function, index))
    }

    fn tag(&self, index: u32) -> Result<&FunctionType> {
        self.module
            .tags
            .get(to_usize(index))
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Tag, index))
    }

    fn validate_tail_results(&self, results: &[ValueType]) -> Result<()> {
        let expected = &self.controls[0].end_types;
        if results.len() == expected.len()
            && results.iter().zip(expected).all(|(actual, expected)| {
                value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    *actual,
                    *expected,
                )
            })
        {
            Ok(())
        } else {
            self.error(ValidationErrorKind::TypeMismatch {
                expected: expected.first().copied().unwrap_or(I32),
                actual: results.first().copied(),
            })
        }
    }

    fn validate_catch(&self, catch: CatchClause) -> Result<()> {
        let (payload, label) = match catch {
            CatchClause::Catch { tag, label } => {
                (self.tag(tag.as_u32())?.parameters.clone(), label)
            }
            CatchClause::CatchRef { tag, label } => {
                let mut payload = self.tag(tag.as_u32())?.parameters.clone();
                payload.push(ValueType::Reference(ReferenceType::new(
                    false,
                    HeapType::Abstract(AbstractHeapType::Exn),
                )));
                (payload, label)
            }
            CatchClause::CatchAll { label } => (Vec::new(), label),
            CatchClause::CatchAllRef { label } => (
                vec![ValueType::Reference(ReferenceType::new(
                    false,
                    HeapType::Abstract(AbstractHeapType::Exn),
                ))],
                label,
            ),
        };
        let target = self.label_types(label.as_u32())?;
        if payload.len() == target.len()
            && payload.iter().zip(&target).all(|(actual, expected)| {
                value_subtype(
                    &self.module.types,
                    &self.module.type_ids,
                    *actual,
                    *expected,
                )
            })
        {
            Ok(())
        } else {
            self.error(ValidationErrorKind::TypeMismatch {
                expected: target.first().copied().unwrap_or(I32),
                actual: payload.first().copied(),
            })
        }
    }

    fn table(&self, index: u32) -> Result<&TableType> {
        if index == 0 && self.module.tables.is_empty() {
            return self.error(ValidationErrorKind::MissingTable);
        }
        self.module
            .tables
            .get(to_usize(index))
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Table, index))
    }

    fn memory(&self, index: u32) -> Result<&MemoryType> {
        if index == 0 && self.module.memories.is_empty() {
            return self.error(ValidationErrorKind::MissingMemory);
        }
        self.module
            .memories
            .get(to_usize(index))
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Memory, index))
    }

    fn global(&self, index: u32) -> Result<&GlobalType> {
        self.module
            .globals
            .get(to_usize(index))
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Global, index))
    }

    fn element(&self, index: u32) -> Result<ReferenceType> {
        self.module
            .elements
            .get(to_usize(index))
            .copied()
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Element, index))
    }

    fn data(&self, index: u32) -> Result<()> {
        if to_usize(index) < self.module.data_count {
            Ok(())
        } else {
            Err(unknown(self.context.clone(), IndexSpace::Data, index))
        }
    }

    fn label_types(&self, index: u32) -> Result<Vec<ValueType>> {
        let depth = to_usize(index);
        let frame_index = self
            .controls
            .len()
            .checked_sub(depth + 1)
            .ok_or_else(|| unknown(self.context.clone(), IndexSpace::Label, index))?;
        Ok(self.controls[frame_index].label_types.clone())
    }

    fn error<T>(&self, kind: ValidationErrorKind) -> Result<T> {
        Err(ValidationError::new(self.context.clone(), kind))
    }
}

const fn concrete_reference(index: TypeIndex) -> ValueType {
    ValueType::Reference(ReferenceType::new(false, HeapType::Concrete(index)))
}

const fn nullable_concrete_reference(index: TypeIndex) -> ValueType {
    ValueType::Reference(ReferenceType::new(true, HeapType::Concrete(index)))
}

const fn storage_value_type(storage: StorageType) -> ValueType {
    match storage {
        StorageType::Value(value) => value,
        StorageType::I8 | StorageType::I16 => I32,
    }
}

const fn storage_defaultable(storage: StorageType) -> bool {
    match storage {
        StorageType::I8
        | StorageType::I16
        | StorageType::Value(ValueType::Number(_) | ValueType::Vector(_)) => true,
        StorageType::Value(ValueType::Reference(reference)) => reference.is_nullable(),
    }
}

const fn storage_allows_data(storage: StorageType) -> bool {
    matches!(
        storage,
        StorageType::I8 | StorageType::I16 | StorageType::Value(ValueType::Number(_))
    )
}

fn validate_packed_access(
    storage: StorageType,
    signedness: Option<wasmd_types::Signedness>,
) -> core::result::Result<(), ValidationErrorKind> {
    if matches!(storage, StorageType::I8 | StorageType::I16) == signedness.is_some() {
        Ok(())
    } else {
        Err(ValidationErrorKind::InvalidCompositeType)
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

fn declared_functions(module: &Module) -> HashSet<u32> {
    let mut declared = HashSet::new();
    for export in &module.exports {
        if let ExportDescription::Function(index) = export.description {
            declared.insert(index.as_u32());
        }
    }
    let expressions = module
        .globals
        .iter()
        .map(|global| &global.initializer)
        .chain(module.table_initializers.iter().filter_map(Option::as_ref))
        .chain(
            module
                .elements
                .iter()
                .flat_map(|element| element.initializers.iter()),
        );
    for expression in expressions {
        for instruction in expression {
            if let Instruction::ReferenceFunction(index) = instruction {
                declared.insert(index.as_u32());
            }
        }
    }
    declared
}

fn value_subtype(
    types: &[SubType],
    type_ids: &[String],
    actual: ValueType,
    expected: ValueType,
) -> bool {
    if actual == expected {
        return true;
    }
    match (actual, expected) {
        (ValueType::Reference(actual), ValueType::Reference(expected)) => {
            (!actual.is_nullable() || expected.is_nullable())
                && heap_subtype(types, type_ids, actual.heap_type(), expected.heap_type())
        }
        _ => false,
    }
}

fn heap_subtype(
    types: &[SubType],
    type_ids: &[String],
    actual: HeapType,
    expected: HeapType,
) -> bool {
    if actual == expected {
        return true;
    }
    match (actual, expected) {
        (HeapType::Abstract(AbstractHeapType::NoFunc), HeapType::Concrete(index)) => types
            .get(to_usize(index.as_u32()))
            .is_some_and(|subtype| matches!(subtype.composite_type, CompositeType::Function(_))),
        (HeapType::Abstract(AbstractHeapType::None), HeapType::Concrete(index)) => {
            types.get(to_usize(index.as_u32())).is_some_and(|subtype| {
                matches!(
                    subtype.composite_type,
                    CompositeType::Struct(_) | CompositeType::Array(_)
                )
            })
        }
        (HeapType::Concrete(actual), HeapType::Concrete(expected)) => {
            if type_ids.get(to_usize(actual.as_u32())) == type_ids.get(to_usize(expected.as_u32()))
            {
                return true;
            }
            let mut work = vec![actual];
            let mut seen = HashSet::new();
            while let Some(index) = work.pop() {
                if type_ids.get(to_usize(index.as_u32()))
                    == type_ids.get(to_usize(expected.as_u32()))
                {
                    return true;
                }
                if seen.insert(index.as_u32()) {
                    if let Some(subtype) = types.get(to_usize(index.as_u32())) {
                        work.extend(subtype.supertypes.iter().copied());
                    }
                }
            }
            false
        }
        (HeapType::Concrete(index), HeapType::Abstract(expected)) => match types
            .get(to_usize(index.as_u32()))
            .map(|t| &t.composite_type)
        {
            Some(CompositeType::Function(_)) => expected == AbstractHeapType::Func,
            Some(CompositeType::Struct(_)) => matches!(
                expected,
                AbstractHeapType::Struct | AbstractHeapType::Eq | AbstractHeapType::Any
            ),
            Some(CompositeType::Array(_)) => matches!(
                expected,
                AbstractHeapType::Array | AbstractHeapType::Eq | AbstractHeapType::Any
            ),
            None => false,
        },
        (HeapType::Abstract(actual), HeapType::Abstract(expected)) => match actual {
            AbstractHeapType::None => matches!(
                expected,
                AbstractHeapType::None
                    | AbstractHeapType::I31
                    | AbstractHeapType::Struct
                    | AbstractHeapType::Array
                    | AbstractHeapType::Eq
                    | AbstractHeapType::Any
            ),
            AbstractHeapType::NoFunc => expected == AbstractHeapType::Func,
            AbstractHeapType::NoExn => expected == AbstractHeapType::Exn,
            AbstractHeapType::NoExtern => expected == AbstractHeapType::Extern,
            AbstractHeapType::I31 => {
                matches!(expected, AbstractHeapType::Eq | AbstractHeapType::Any)
            }
            AbstractHeapType::Struct | AbstractHeapType::Array => {
                matches!(expected, AbstractHeapType::Eq | AbstractHeapType::Any)
            }
            AbstractHeapType::Eq => expected == AbstractHeapType::Any,
            _ => false,
        },
        _ => false,
    }
}

#[allow(clippy::too_many_lines)]
fn validate_constant_expression(
    expression: &[Instruction],
    expected: ValueType,
    context: &ModuleContext,
    validation_context: ValidationContext,
    allowed_globals: usize,
) -> Result<()> {
    let mut stack = Vec::new();
    for instruction in expression {
        match instruction {
            Instruction::I32Constant(_) => stack.push(I32),
            Instruction::I64Constant(_) => stack.push(I64),
            Instruction::F32Constant(_) => stack.push(F32),
            Instruction::F64Constant(_) => stack.push(F64),
            Instruction::Vector {
                opcode: 0x0c,
                immediate: VectorImmediate::Bytes(_),
            } => stack.push(V128),
            Instruction::ReferenceNull(heap_type) => {
                validate_value_type_in(
                    ValueType::Reference(ReferenceType::new(true, *heap_type)),
                    &context.types,
                )
                .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
                stack.push(ValueType::Reference(ReferenceType::new(true, *heap_type)));
            }
            Instruction::ReferenceFunction(index) => {
                require_index(
                    context.functions.len(),
                    index.as_u32(),
                    IndexSpace::Function,
                    validation_context.clone(),
                )?;
                if !context.declared_functions.contains(&index.as_u32()) {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                let type_index = context.function_type_indices[to_usize(index.as_u32())];
                stack.push(ValueType::Reference(ReferenceType::new(
                    false,
                    HeapType::Concrete(type_index),
                )));
            }
            Instruction::ExternConvertAny => {
                let Some(ValueType::Reference(reference)) = stack.pop() else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                if !heap_subtype(
                    &context.types,
                    &context.type_ids,
                    reference.heap_type(),
                    HeapType::Abstract(AbstractHeapType::Any),
                ) {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                stack.push(ValueType::Reference(ReferenceType::new(
                    reference.is_nullable(),
                    HeapType::Abstract(AbstractHeapType::Extern),
                )));
            }
            Instruction::ReferenceI31 => {
                if stack.pop() != Some(I32) {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                stack.push(ValueType::Reference(ReferenceType::new(
                    false,
                    HeapType::Abstract(AbstractHeapType::I31),
                )));
            }
            Instruction::StructNew(type_index) => {
                let Some(SubType {
                    composite_type: CompositeType::Struct(fields),
                    ..
                }) = context.types.get(to_usize(type_index.as_u32()))
                else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                for field in fields.iter().rev() {
                    if stack.pop() != Some(storage_value_type(field.storage_type)) {
                        return Err(ValidationError::new(
                            validation_context,
                            ValidationErrorKind::InvalidConstantExpression,
                        ));
                    }
                }
                stack.push(concrete_reference(*type_index));
            }
            Instruction::StructNewDefault(type_index) => {
                let Some(SubType {
                    composite_type: CompositeType::Struct(fields),
                    ..
                }) = context.types.get(to_usize(type_index.as_u32()))
                else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                if fields
                    .iter()
                    .any(|field| !storage_defaultable(field.storage_type))
                {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                stack.push(concrete_reference(*type_index));
            }
            Instruction::ArrayNew(type_index) => {
                let Some(SubType {
                    composite_type: CompositeType::Array(field),
                    ..
                }) = context.types.get(to_usize(type_index.as_u32()))
                else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                if stack.pop() != Some(I32)
                    || stack.pop() != Some(storage_value_type(field.storage_type))
                {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                stack.push(concrete_reference(*type_index));
            }
            Instruction::ArrayNewDefault(type_index) => {
                let Some(SubType {
                    composite_type: CompositeType::Array(field),
                    ..
                }) = context.types.get(to_usize(type_index.as_u32()))
                else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                if !storage_defaultable(field.storage_type) || stack.pop() != Some(I32) {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                stack.push(concrete_reference(*type_index));
            }
            Instruction::ArrayNewFixed { type_index, length } => {
                let Some(SubType {
                    composite_type: CompositeType::Array(field),
                    ..
                }) = context.types.get(to_usize(type_index.as_u32()))
                else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                for _ in 0..*length {
                    if stack.pop() != Some(storage_value_type(field.storage_type)) {
                        return Err(ValidationError::new(
                            validation_context,
                            ValidationErrorKind::InvalidConstantExpression,
                        ));
                    }
                }
                stack.push(concrete_reference(*type_index));
            }
            Instruction::AnyConvertExtern => {
                let Some(ValueType::Reference(reference)) = stack.pop() else {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                };
                if reference.heap_type() != HeapType::Abstract(AbstractHeapType::Extern) {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantExpression,
                    ));
                }
                stack.push(ValueType::Reference(ReferenceType::new(
                    reference.is_nullable(),
                    HeapType::Abstract(AbstractHeapType::Any),
                )));
            }
            Instruction::GlobalGet(index) => {
                let raw = index.as_u32();
                let Some(global) = context.globals.get(to_usize(raw)) else {
                    return Err(unknown(validation_context, IndexSpace::Global, raw));
                };
                if to_usize(raw) >= allowed_globals || global.mutability != Mutability::Constant {
                    return Err(ValidationError::new(
                        validation_context,
                        ValidationErrorKind::InvalidConstantGlobal { index: raw },
                    ));
                }
                stack.push(global.value_type);
            }
            Instruction::Simple(opcode) if matches!(opcode.byte(), 0x6a..=0x6c) => {
                constant_binary(&mut stack, I32, &validation_context)?;
            }
            Instruction::Simple(opcode) if matches!(opcode.byte(), 0x7c..=0x7e) => {
                constant_binary(&mut stack, I64, &validation_context)?;
            }
            _ => {
                return Err(ValidationError::new(
                    validation_context,
                    ValidationErrorKind::InvalidConstantExpression,
                ));
            }
        }
    }
    if stack.len() != 1 || !value_subtype(&context.types, &context.type_ids, stack[0], expected) {
        return Err(ValidationError::new(
            validation_context,
            ValidationErrorKind::TypeMismatch {
                expected,
                actual: stack.last().copied(),
            },
        ));
    }
    Ok(())
}

fn constant_binary(
    stack: &mut Vec<ValueType>,
    expected: ValueType,
    context: &ValidationContext,
) -> Result<()> {
    let right = stack.pop();
    let left = stack.pop();
    if left != Some(expected) || right != Some(expected) {
        return Err(ValidationError::new(
            context.clone(),
            ValidationErrorKind::InvalidConstantExpression,
        ));
    }
    stack.push(expected);
    Ok(())
}

fn validate_exports(module: &Module, context: &ModuleContext) -> Result<()> {
    let mut names = HashSet::new();
    for (index, export) in module.exports.iter().enumerate() {
        let validation_context = ValidationContext::Export(to_u32(index));
        if !names.insert(export.name.as_str()) {
            return Err(ValidationError::new(
                validation_context,
                ValidationErrorKind::DuplicateExport {
                    name: export.name.clone(),
                },
            ));
        }
        match export.description {
            ExportDescription::Function(index) => {
                require_index(
                    context.functions.len(),
                    index.as_u32(),
                    IndexSpace::Function,
                    validation_context,
                )?;
            }
            ExportDescription::Table(index) => {
                require_index(
                    context.tables.len(),
                    index.as_u32(),
                    IndexSpace::Table,
                    validation_context,
                )?;
            }
            ExportDescription::Memory(index) => {
                require_index(
                    context.memories.len(),
                    index.as_u32(),
                    IndexSpace::Memory,
                    validation_context,
                )?;
            }
            ExportDescription::Global(index) => {
                require_index(
                    context.globals.len(),
                    index.as_u32(),
                    IndexSpace::Global,
                    validation_context,
                )?;
            }
            ExportDescription::Tag(index) => {
                require_index(
                    context.tags.len(),
                    index.as_u32(),
                    IndexSpace::Tag,
                    validation_context,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_start(module: &Module, context: &ModuleContext) -> Result<()> {
    let Some(start) = module.start else {
        return Ok(());
    };
    let Some(function_type) = context.functions.get(to_usize(start.as_u32())) else {
        return Err(unknown(
            ValidationContext::Start,
            IndexSpace::Function,
            start.as_u32(),
        ));
    };
    if !function_type.parameters.is_empty() || !function_type.results.is_empty() {
        return Err(ValidationError::new(
            ValidationContext::Start,
            ValidationErrorKind::InvalidStartType,
        ));
    }
    Ok(())
}

fn validate_elements(module: &Module, context: &ModuleContext) -> Result<()> {
    for (index, element) in module.elements.iter().enumerate() {
        let validation_context = ValidationContext::Element(to_u32(index));
        validate_value_type_in(ValueType::Reference(element.reference_type), &context.types)
            .map_err(|kind| ValidationError::new(validation_context.clone(), kind))?;
        if let ElementMode::Active { table, offset } = &element.mode {
            let table_type = context
                .tables
                .get(to_usize(table.as_u32()))
                .ok_or_else(|| {
                    unknown(
                        validation_context.clone(),
                        IndexSpace::Table,
                        table.as_u32(),
                    )
                })?;
            let segment_type = if element.legacy_function_indices {
                ReferenceType::new(false, element.reference_type.heap_type())
            } else {
                element.reference_type
            };
            if !value_subtype(
                &context.types,
                &context.type_ids,
                ValueType::Reference(segment_type),
                ValueType::Reference(table_type.element_type),
            ) {
                return Err(ValidationError::new(
                    validation_context.clone(),
                    ValidationErrorKind::InvalidTableElementType,
                ));
            }
            validate_constant_expression(
                offset,
                address_value_type(table_type.index_type),
                context,
                validation_context.clone(),
                context.globals.len(),
            )?;
        }
        for initializer in &element.initializers {
            let expected = match &element.mode {
                ElementMode::Active { table, .. } => {
                    ValueType::Reference(context.tables[to_usize(table.as_u32())].element_type)
                }
                _ => ValueType::Reference(element.reference_type),
            };
            validate_constant_expression(
                initializer,
                expected,
                context,
                validation_context.clone(),
                context.globals.len(),
            )?;
        }
    }
    Ok(())
}

fn validate_data(module: &Module, context: &ModuleContext) -> Result<()> {
    for (index, data) in module.data.iter().enumerate() {
        let validation_context = ValidationContext::Data(to_u32(index));
        if let DataMode::Active { memory, offset } = &data.mode {
            let memory_type = context
                .memories
                .get(to_usize(memory.as_u32()))
                .ok_or_else(|| {
                    unknown(
                        validation_context.clone(),
                        IndexSpace::Memory,
                        memory.as_u32(),
                    )
                })?;
            validate_constant_expression(
                offset,
                address_value_type(memory_type.index_type),
                context,
                validation_context,
                context.globals.len(),
            )?;
        }
    }
    Ok(())
}

fn require_index(
    length: usize,
    index: u32,
    space: IndexSpace,
    context: ValidationContext,
) -> Result<()> {
    if to_usize(index) < length {
        Ok(())
    } else {
        Err(unknown(context, space, index))
    }
}

fn unknown(context: ValidationContext, space: IndexSpace, index: u32) -> ValidationError {
    ValidationError::new(context, ValidationErrorKind::UnknownIndex { space, index })
}

fn memory_value_type(opcode: u8) -> ValueType {
    match opcode {
        0x28 | 0x2c..=0x2f | 0x36 | 0x3a..=0x3b => I32,
        0x29 | 0x30..=0x35 | 0x37 | 0x3c..=0x3e => I64,
        0x2a | 0x38 => F32,
        0x2b | 0x39 => F64,
        _ => unreachable!("memory opcode range is checked before signature lookup"),
    }
}

const fn address_value_type(index_type: IndexType) -> ValueType {
    match index_type {
        IndexType::I32 => I32,
        IndexType::I64 => I64,
    }
}

const fn is_defaultable(value_type: ValueType) -> bool {
    match value_type {
        ValueType::Number(_) | ValueType::Vector(_) => true,
        ValueType::Reference(reference) => reference.is_nullable(),
    }
}

fn natural_alignment(opcode: u8) -> u32 {
    match opcode {
        0x2c | 0x2d | 0x30 | 0x31 | 0x3a | 0x3c => 0,
        0x2e | 0x2f | 0x32 | 0x33 | 0x3b | 0x3d => 1,
        0x28 | 0x2a | 0x34 | 0x35 | 0x36 | 0x38 | 0x3e => 2,
        0x29 | 0x2b | 0x37 | 0x39 => 3,
        _ => unreachable!("memory opcode range is checked before alignment lookup"),
    }
}

fn vector_natural_alignment(opcode: u32) -> u32 {
    match opcode {
        0x08 | 0x55 | 0x59 => 1,
        0x09 | 0x56 | 0x5a | 0x5c => 2,
        0x01..=0x06 | 0x0a | 0x57 | 0x5b | 0x5d => 3,
        0x00 | 0x0b => 4,
        _ => 0,
    }
}

fn vector_lane_count(opcode: u32) -> u8 {
    match opcode {
        0x15..=0x17 | 0x54 | 0x58 => 16,
        0x18..=0x1a | 0x55 | 0x59 => 8,
        0x1b..=0x1c | 0x1f..=0x20 | 0x56 | 0x5a => 4,
        0x1d..=0x1e | 0x21..=0x22 | 0x57 | 0x5b => 2,
        _ => 0,
    }
}

fn validate_lane(lane: u8, maximum: u8, context: &ValidationContext) -> Result<()> {
    if lane < maximum {
        Ok(())
    } else {
        Err(ValidationError::new(
            context.clone(),
            ValidationErrorKind::InvalidLaneIndex { lane, maximum },
        ))
    }
}

fn to_usize(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

fn to_u32(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::{
        I32, I64, ValidatedModule, required_features, validate_module,
        validate_module_with_features,
    };
    use crate::{IndexSpace, ValidationContext, ValidationErrorKind};
    use wasmd_binary::decode_module;
    use wasmd_types::{
        BlockType, CatchClause, CompositeType, DataMode, DataSegment, Export, ExportDescription,
        FieldType, Function, FunctionIndex, FunctionType, Global, GlobalType, Import,
        ImportDescription, IndexType, Instruction, Limits, LocalDeclaration, MemoryArgument,
        MemoryIndex, MemoryType, Module, Mutability, ReferenceType, SimpleOpcode, StorageType,
        SubType, TableIndex, TableType, Tag, TagIndex, TypeIndex, ValueType, VectorImmediate,
        VectorType, WasmFeature, WasmFeatures,
    };

    fn function_type(parameters: Vec<ValueType>, results: Vec<ValueType>) -> SubType {
        FunctionType {
            parameters,
            results,
        }
        .into()
    }

    fn function(type_index: u32, body: Vec<Instruction>) -> Function {
        Function {
            type_index: TypeIndex::new(type_index),
            locals: Vec::new(),
            body,
        }
    }

    fn memory() -> MemoryType {
        MemoryType {
            limits: Limits {
                min: 1,
                max: Some(2),
            },
            index_type: IndexType::I32,
            shared: false,
            page_size_log2: None,
        }
    }

    #[test]
    fn required_feature_analysis_covers_every_stable_feature_id() {
        assert_eq!(required_features(&Module::default()), WasmFeatures::EMPTY);

        let mut explicit_memory_zero = Module::default();
        explicit_memory_zero.functions.push(function(
            0,
            vec![Instruction::MemoryAccess {
                opcode: 0x28,
                argument: MemoryArgument {
                    align: 2,
                    offset: 0,
                    memory: MemoryIndex::new(0),
                    memory_index_explicit: true,
                },
            }],
        ));
        assert_eq!(
            required_features(&explicit_memory_zero),
            WasmFeatures::EMPTY.with(WasmFeature::MultiMemory)
        );

        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), vec![I32, I32]));
        module
            .types
            .push(SubType::final_composite(CompositeType::Struct(Vec::new())));
        module.functions.push(Function {
            type_index: TypeIndex::new(0),
            locals: vec![LocalDeclaration {
                count: 1,
                value_type: ValueType::Vector(VectorType::V128),
            }],
            body: vec![
                Instruction::Simple(SimpleOpcode::new(0xc0).unwrap()),
                Instruction::TruncateSaturating(0),
                Instruction::TypedSelect(vec![I32]),
                Instruction::Vector {
                    opcode: 0x0c,
                    immediate: VectorImmediate::Bytes([0; 16]),
                },
                Instruction::Vector {
                    opcode: 0x100,
                    immediate: VectorImmediate::None,
                },
                Instruction::ReturnCall(0_u32.into()),
                Instruction::Throw(TagIndex::new(0)),
                Instruction::CallReference(TypeIndex::new(0)),
            ],
        });
        module.memories.push(MemoryType {
            index_type: IndexType::I64,
            ..memory()
        });
        module.memories.push(memory());
        module.tags.push(Tag {
            type_index: TypeIndex::new(0),
        });
        module.data.push(DataSegment {
            bytes: Vec::new(),
            mode: DataMode::Passive,
        });
        module.globals.push(Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            },
            initializer: vec![
                Instruction::I32Constant(1),
                Instruction::I32Constant(2),
                Instruction::Simple(SimpleOpcode::new(0x6a).unwrap()),
            ],
        });

        assert_eq!(required_features(&module), WasmFeatures::CORE_3);
    }

    #[test]
    fn disabled_features_preserve_declaration_and_nested_instruction_context() {
        let mut module = Module::default();
        module.imports.push(Import {
            module: "host".into(),
            name: "f".into(),
            description: ImportDescription::Function(TypeIndex::new(0)),
        });
        module.types.push(function_type(Vec::new(), Vec::new()));
        module.functions.push(function(
            0,
            vec![Instruction::Block(
                BlockType::Empty,
                vec![Instruction::Vector {
                    opcode: 0x0c,
                    immediate: VectorImmediate::Bytes([0; 16]),
                }],
            )],
        ));
        let error =
            validate_module_with_features(&module, WasmFeatures::CORE_3.without(WasmFeature::Simd))
                .unwrap_err();
        assert_eq!(error.context(), &ValidationContext::Function(1));
        assert_eq!(error.instruction_path(), &[0, 0]);
        assert_eq!(
            error.kind(),
            &ValidationErrorKind::FeatureDisabled {
                feature: WasmFeature::Simd
            }
        );

        let mut memory64 = Module::default();
        memory64.memories.push(MemoryType {
            index_type: IndexType::I64,
            ..memory()
        });
        let error = validate_module_with_features(
            &memory64,
            WasmFeatures::CORE_3.without(WasmFeature::Memory64),
        )
        .unwrap_err();
        assert_eq!(error.context(), &ValidationContext::Module);
        assert_eq!(
            error.kind(),
            &ValidationErrorKind::FeatureDisabled {
                feature: WasmFeature::Memory64
            }
        );

        let mut extended_const = Module::default();
        extended_const.globals.push(Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            },
            initializer: vec![
                Instruction::I32Constant(20),
                Instruction::I32Constant(22),
                Instruction::Simple(SimpleOpcode::new(0x6a).unwrap()),
            ],
        });
        let error = validate_module_with_features(
            &extended_const,
            WasmFeatures::CORE_3.without(WasmFeature::ExtendedConst),
        )
        .unwrap_err();
        assert_eq!(error.context(), &ValidationContext::Global(0));
        assert_eq!(
            error.kind(),
            &ValidationErrorKind::FeatureDisabled {
                feature: WasmFeature::ExtendedConst
            }
        );

        let mut data_offset = Module::default();
        data_offset.data.push(DataSegment {
            bytes: Vec::new(),
            mode: DataMode::Active {
                memory: MemoryIndex::new(0),
                offset: vec![
                    Instruction::I32Constant(1),
                    Instruction::I32Constant(2),
                    Instruction::Simple(SimpleOpcode::new(0x6a).unwrap()),
                ],
            },
        });
        let error = validate_module_with_features(
            &data_offset,
            WasmFeatures::CORE_3.without(WasmFeature::ExtendedConst),
        )
        .unwrap_err();
        assert_eq!(error.context(), &ValidationContext::Data(0));
        assert_eq!(
            error.kind(),
            &ValidationErrorKind::FeatureDisabled {
                feature: WasmFeature::ExtendedConst
            }
        );
    }

    #[test]
    fn validates_simd_types_immediates_and_constant_expressions() {
        let v128 = ValueType::Vector(VectorType::V128);
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), vec![v128]));
        module.functions.push(function(
            0,
            vec![Instruction::Vector {
                opcode: 0x0c,
                immediate: VectorImmediate::Bytes([0; 16]),
            }],
        ));
        module.globals.push(Global {
            global_type: GlobalType {
                value_type: v128,
                mutability: Mutability::Constant,
            },
            initializer: vec![Instruction::Vector {
                opcode: 0x0c,
                immediate: VectorImmediate::Bytes([1; 16]),
            }],
        });
        assert_eq!(validate_module(&module), Ok(()));

        module.functions[0].body = vec![
            Instruction::Vector {
                opcode: 0x0c,
                immediate: VectorImmediate::Bytes([0; 16]),
            },
            Instruction::Vector {
                opcode: 0x15,
                immediate: VectorImmediate::Lane(16),
            },
            Instruction::Simple(SimpleOpcode::new(0x1a).unwrap()),
        ];
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::InvalidLaneIndex {
                lane: 16,
                maximum: 16
            }
        ));
    }

    #[test]
    fn rejects_simd_memory_alignment_and_immediate_shape() {
        let v128 = ValueType::Vector(VectorType::V128);
        let mut module = Module::default();
        module.types.push(function_type(vec![I32], vec![v128]));
        module.memories.push(memory());
        module.functions.push(function(
            0,
            vec![
                Instruction::LocalGet(0_u32.into()),
                Instruction::Vector {
                    opcode: 0x00,
                    immediate: VectorImmediate::Memory(MemoryArgument {
                        align: 5,
                        offset: 0,
                        memory: MemoryIndex::new(0),
                        memory_index_explicit: false,
                    }),
                },
            ],
        ));
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::AlignmentTooLarge {
                align: 5,
                maximum: 4
            }
        ));

        module.functions[0].body = vec![Instruction::Vector {
            opcode: 0x0c,
            immediate: VectorImmediate::None,
        }];
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::InvalidVectorImmediate
        ));
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn validates_memory64_multiple_memories_tail_calls_and_exceptions() {
        let mut module = Module::default();
        module.types = vec![
            function_type(vec![I64], vec![I32]),
            function_type(vec![I32], Vec::new()),
            function_type(Vec::new(), vec![I32]),
        ];
        module.memories = vec![
            memory(),
            MemoryType {
                limits: Limits::new(1, Some(2)).unwrap(),
                index_type: IndexType::I64,
                shared: false,
                page_size_log2: None,
            },
        ];
        module.tags.push(Tag {
            type_index: TypeIndex::new(1),
        });
        module.functions = vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(0_u32.into()),
                    Instruction::MemoryAccess {
                        opcode: 0x28,
                        argument: MemoryArgument {
                            align: 2,
                            offset: u64::from(u32::MAX) + 1,
                            memory: MemoryIndex::new(1),
                            memory_index_explicit: true,
                        },
                    },
                ],
            ),
            function(
                2,
                vec![Instruction::TryTable {
                    block_type: BlockType::Value(I32),
                    catches: vec![CatchClause::Catch {
                        tag: TagIndex::new(0),
                        label: 0_u32.into(),
                    }],
                    body: vec![
                        Instruction::I32Constant(42),
                        Instruction::Throw(TagIndex::new(0)),
                    ],
                }],
            ),
        ];
        assert_eq!(validate_module(&module), Ok(()));

        module.functions[1].body = vec![Instruction::ReturnCall(FunctionIndex::new(0))];
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::TypeMismatch { .. }
        ));
    }

    fn table() -> TableType {
        TableType {
            limits: Limits {
                min: 1,
                max: Some(2),
            },
            index_type: IndexType::I32,
            element_type: ReferenceType::FUNC_REF,
        }
    }

    #[test]
    fn validates_a_well_typed_function_and_control_flow() {
        let mut module = Module::default();
        module.types.push(function_type(vec![I32], vec![I32]));
        module.functions.push(Function {
            type_index: 0_u32.into(),
            locals: vec![LocalDeclaration {
                count: 1,
                value_type: I32,
            }],
            body: vec![
                Instruction::LocalGet(0_u32.into()),
                Instruction::If {
                    block_type: BlockType::Value(I32),
                    then_instructions: vec![Instruction::I32Constant(1)],
                    else_instructions: vec![Instruction::LocalGet(1_u32.into())],
                },
            ],
        });
        assert_eq!(validate_module(&module), Ok(()));
    }

    #[test]
    fn unreachable_code_is_stack_polymorphic() {
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), vec![I64]));
        module.functions.push(function(
            0,
            vec![
                Instruction::Simple(SimpleOpcode::new(0x00).unwrap()),
                Instruction::Simple(SimpleOpcode::new(0x7c).unwrap()),
            ],
        ));
        assert_eq!(validate_module(&module), Ok(()));
    }

    #[test]
    fn reports_nested_instruction_type_mismatch_path() {
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), Vec::new()));
        module.functions.push(function(
            0,
            vec![Instruction::Block(
                BlockType::Empty,
                vec![
                    Instruction::I64Constant(1),
                    Instruction::Simple(SimpleOpcode::new(0x67).unwrap()),
                ],
            )],
        ));
        let error = validate_module(&module).unwrap_err();
        assert_eq!(error.context(), &ValidationContext::Function(0));
        assert_eq!(error.instruction_path(), &[0, 1]);
        assert!(matches!(
            error.kind(),
            ValidationErrorKind::TypeMismatch {
                expected: I32,
                actual: Some(I64)
            }
        ));
    }

    #[test]
    fn validates_memory_access_and_alignment() {
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), vec![I32]));
        module.memories.push(memory());
        module.functions.push(function(
            0,
            vec![
                Instruction::I32Constant(0),
                Instruction::MemoryAccess {
                    opcode: 0x28,
                    argument: MemoryArgument {
                        align: 2,
                        offset: 10,
                        memory: MemoryIndex::new(0),
                        memory_index_explicit: false,
                    },
                },
            ],
        ));
        assert_eq!(validate_module(&module), Ok(()));

        if let Instruction::MemoryAccess { argument, .. } = &mut module.functions[0].body[1] {
            argument.align = 3;
        }
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::AlignmentTooLarge {
                align: 3,
                maximum: 2
            }
        ));

        if let Instruction::MemoryAccess { argument, .. } = &mut module.functions[0].body[1] {
            argument.align = 2;
            argument.offset = u64::from(u32::MAX) + 1;
        }
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::MemoryOffsetTooLarge { offset }
                if *offset == u64::from(u32::MAX) + 1
        ));
    }

    #[test]
    fn extended_constants_accept_previous_globals_and_reject_forward_references() {
        let mut module = Module::default();
        module.globals.push(Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            },
            initializer: vec![Instruction::I32Constant(1)],
        });
        module.globals.push(Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            },
            initializer: vec![Instruction::GlobalGet(0_u32.into())],
        });
        assert_eq!(validate_module(&module), Ok(()));
        module.globals[0].initializer = vec![Instruction::GlobalGet(1_u32.into())];
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::InvalidConstantGlobal { index: 1 }
        ));
    }

    #[test]
    fn rejects_unknown_indices_duplicate_exports_and_bad_start() {
        let mut module = Module::default();
        module.exports.push(Export {
            name: "x".into(),
            description: ExportDescription::Function(FunctionIndex::new(0)),
        });
        let error = validate_module(&module).unwrap_err();
        assert_eq!(
            error.kind(),
            &ValidationErrorKind::UnknownIndex {
                space: IndexSpace::Function,
                index: 0
            }
        );

        module.types.push(function_type(vec![I32], Vec::new()));
        module.functions.push(function(0, Vec::new()));
        module.exports.push(Export {
            name: "x".into(),
            description: ExportDescription::Function(FunctionIndex::new(0)),
        });
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::DuplicateExport { .. }
        ));

        module.exports.pop();
        module.start = Some(FunctionIndex::new(0));
        assert_eq!(
            validate_module(&module).unwrap_err().kind(),
            &ValidationErrorKind::InvalidStartType
        );
    }

    #[test]
    fn rejects_invalid_limits_and_missing_table_but_accepts_multiple_memories() {
        let mut module = Module::default();
        let mut invalid = memory();
        invalid.limits.max = Some(0);
        module.memories.push(invalid);
        assert_eq!(
            validate_module(&module).unwrap_err().kind(),
            &ValidationErrorKind::InvalidLimits
        );

        module.memories = vec![memory(), memory()];
        assert_eq!(validate_module(&module), Ok(()));

        module.memories.clear();
        module.types.push(function_type(Vec::new(), Vec::new()));
        module.functions.push(function(
            0,
            vec![Instruction::CallIndirect {
                type_index: TypeIndex::new(0),
                table_index: TableIndex::new(0),
            }],
        ));
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::MissingTable
        ));
    }

    #[test]
    fn validates_direct_and_indirect_calls() {
        let mut module = Module::default();
        module.types.push(function_type(vec![I32], vec![I64]));
        module.types.push(function_type(Vec::new(), vec![I64]));
        module.imports.push(Import {
            module: "host".into(),
            name: "f".into(),
            description: ImportDescription::Function(TypeIndex::new(0)),
        });
        module.tables.push(table());
        module.functions.push(function(
            1,
            vec![
                Instruction::I32Constant(7),
                Instruction::Call(FunctionIndex::new(0)),
            ],
        ));
        module.functions.push(function(
            1,
            vec![
                Instruction::I32Constant(7),
                Instruction::I32Constant(0),
                Instruction::CallIndirect {
                    type_index: TypeIndex::new(0),
                    table_index: TableIndex::new(0),
                },
            ],
        ));
        assert_eq!(validate_module(&module), Ok(()));
    }

    #[test]
    fn validates_branch_result_and_explicit_return() {
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), vec![I32]));
        module.functions.push(function(
            0,
            vec![Instruction::Block(
                BlockType::Value(I32),
                vec![
                    Instruction::I32Constant(1),
                    Instruction::Branch(0_u32.into()),
                ],
            )],
        ));
        module.functions.push(function(
            0,
            vec![
                Instruction::I32Constant(2),
                Instruction::Simple(SimpleOpcode::new(0x0f).unwrap()),
            ],
        ));
        assert_eq!(validate_module(&module), Ok(()));
    }

    #[test]
    fn rejects_select_type_mismatch_and_result_if_without_else() {
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), vec![I32]));
        module.functions.push(function(
            0,
            vec![
                Instruction::I32Constant(1),
                Instruction::I64Constant(2),
                Instruction::I32Constant(1),
                Instruction::Simple(SimpleOpcode::new(0x1b).unwrap()),
            ],
        ));
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::TypeMismatch { .. }
        ));

        module.functions[0].body = vec![
            Instruction::I32Constant(1),
            Instruction::If {
                block_type: BlockType::Value(I32),
                then_instructions: vec![Instruction::I32Constant(1)],
                else_instructions: Vec::new(),
            },
        ];
        assert_eq!(
            validate_module(&module).unwrap_err().kind(),
            &ValidationErrorKind::MissingElse
        );
    }

    #[test]
    fn imported_immutable_global_is_valid_in_constant_expression() {
        let mut module = Module::default();
        module.imports.push(Import {
            module: "host".into(),
            name: "g".into(),
            description: ImportDescription::Global(GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            }),
        });
        module.globals.push(Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            },
            initializer: vec![Instruction::GlobalGet(0_u32.into())],
        });
        assert_eq!(validate_module(&module), Ok(()));
    }

    #[test]
    fn rejects_immutable_global_set_and_missing_memory() {
        let mut module = Module::default();
        module.types.push(function_type(Vec::new(), Vec::new()));
        module.globals.push(Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Constant,
            },
            initializer: vec![Instruction::I32Constant(0)],
        });
        module.functions.push(function(
            0,
            vec![
                Instruction::I32Constant(1),
                Instruction::GlobalSet(0_u32.into()),
            ],
        ));
        assert_eq!(
            validate_module(&module).unwrap_err().kind(),
            &ValidationErrorKind::ImmutableGlobal { index: 0 }
        );

        module.functions[0].body = vec![Instruction::MemorySize(MemoryIndex::new(0))];
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::MissingMemory
        ));
    }

    #[test]
    fn decoding_success_does_not_imply_validation_success() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 5, 1, 0x60, 0, 1, 0x7f, // type: () -> i32
            3, 2, 1, 0, // function
            10, 4, 1, 2, 0, 0x0b, // empty body
        ];
        let module = decode_module(&bytes).expect("binary syntax is well formed");
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::TypeMismatch {
                expected: I32,
                actual: None
            }
        ));
        assert!(ValidatedModule::new(module).is_err());
    }

    #[test]
    fn validated_module_wrapper_preserves_the_checked_ast() {
        let module = Module::default();
        let validated = ValidatedModule::new(module.clone()).unwrap();
        assert_eq!(validated.module(), &module);
        assert_eq!(validated.into_module(), module);
    }

    #[test]
    fn validates_multi_value_typed_select_and_bulk_memory() {
        let externref = ValueType::Reference(ReferenceType::EXTERN_REF);
        let mut module = Module {
            types: vec![
                function_type(Vec::new(), vec![I32, I32]),
                function_type(vec![I32], vec![I32, I32]),
                function_type(vec![externref, externref, I32], vec![externref]),
                function_type(Vec::new(), Vec::new()),
            ],
            functions: vec![
                function(
                    0,
                    vec![
                        Instruction::I32Constant(1),
                        Instruction::Block(
                            BlockType::Type(TypeIndex::new(1)),
                            vec![Instruction::I32Constant(2)],
                        ),
                    ],
                ),
                function(
                    2,
                    vec![
                        Instruction::LocalGet(0_u32.into()),
                        Instruction::LocalGet(1_u32.into()),
                        Instruction::LocalGet(2_u32.into()),
                        Instruction::TypedSelect(vec![externref]),
                    ],
                ),
                function(
                    3,
                    vec![
                        Instruction::I32Constant(0),
                        Instruction::I32Constant(0),
                        Instruction::I32Constant(0),
                        Instruction::MemoryInit {
                            data: 0_u32.into(),
                            memory: 0_u32.into(),
                        },
                        Instruction::DataDrop(0_u32.into()),
                    ],
                ),
            ],
            memories: vec![memory()],
            data: vec![DataSegment {
                bytes: vec![1],
                mode: DataMode::Passive,
            }],
            data_count: Some(1),
            ..Module::default()
        };
        assert_eq!(validate_module(&module), Ok(()));

        module.functions[1].body[3] = Instruction::TypedSelect(Vec::new());
        assert_eq!(
            validate_module(&module).unwrap_err().kind(),
            &ValidationErrorKind::InvalidTypedSelect
        );
    }

    #[test]
    fn rejects_missing_data_count_for_nested_data_instruction() {
        let module = Module {
            types: vec![function_type(Vec::new(), Vec::new())],
            functions: vec![function(
                0,
                vec![Instruction::Block(
                    BlockType::Empty,
                    vec![Instruction::DataDrop(0_u32.into())],
                )],
            )],
            data: vec![DataSegment {
                bytes: Vec::new(),
                mode: DataMode::Passive,
            }],
            ..Module::default()
        };
        assert_eq!(
            validate_module(&module).unwrap_err().kind(),
            &ValidationErrorKind::InvalidDataCount
        );
    }

    #[test]
    fn validates_gc_nominal_subtypes_and_rejects_final_supertypes() {
        let field = FieldType {
            storage_type: StorageType::Value(I32),
            mutable: false,
        };
        let mut module = Module {
            types: vec![
                SubType {
                    final_type: false,
                    supertypes: Vec::new(),
                    composite_type: CompositeType::Struct(vec![field]),
                },
                SubType {
                    final_type: true,
                    supertypes: vec![TypeIndex::new(0)],
                    composite_type: CompositeType::Struct(vec![field]),
                },
            ],
            ..Module::default()
        };
        assert_eq!(validate_module(&module), Ok(()));
        module.types[0].final_type = true;
        assert!(matches!(
            validate_module(&module).unwrap_err().kind(),
            ValidationErrorKind::InvalidSubtype
        ));
    }
}
