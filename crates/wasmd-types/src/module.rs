use crate::{
    Expression, FunctionIndex, GlobalIndex, GlobalType, MemoryIndex, MemoryType, TableIndex,
    TableType, TagIndex, TypeIndex, ValueType,
};

/// A WebAssembly function type.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FunctionType {
    /// Parameter types in call order.
    pub parameters: Vec<ValueType>,
    /// Result types in return order.
    pub results: Vec<ValueType>,
}

/// Storage representation of a GC field or array element.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StorageType {
    /// A regular WebAssembly value.
    Value(ValueType),
    /// An unsigned 8-bit packed integer, unpacked to `i32` on reads.
    I8,
    /// An unsigned 16-bit packed integer, unpacked to `i32` on reads.
    I16,
}

/// A structure field or array element type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FieldType {
    /// Physical storage representation.
    pub storage_type: StorageType,
    /// Whether the field may be updated.
    pub mutable: bool,
}

/// One composite type in the Core type index space.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompositeType {
    /// Function parameters and results.
    Function(FunctionType),
    /// Ordered structure fields.
    Struct(Vec<FieldType>),
    /// Homogeneous array elements.
    Array(FieldType),
}

/// A possibly extensible type with declared nominal supertypes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubType {
    /// A final type cannot be named as another type's supertype.
    pub final_type: bool,
    /// Direct nominal supertypes.
    pub supertypes: Vec<TypeIndex>,
    /// Function, structure, or array definition.
    pub composite_type: CompositeType,
}

impl SubType {
    /// Creates the final, no-supertype shorthand used by legacy function types.
    #[must_use]
    pub const fn final_composite(composite_type: CompositeType) -> Self {
        Self {
            final_type: true,
            supertypes: Vec::new(),
            composite_type,
        }
    }

    /// Returns the function definition when this is a function subtype.
    #[must_use]
    pub const fn as_function(&self) -> Option<&FunctionType> {
        match &self.composite_type {
            CompositeType::Function(function) => Some(function),
            CompositeType::Struct(_) | CompositeType::Array(_) => None,
        }
    }
}

impl From<FunctionType> for SubType {
    fn from(function_type: FunctionType) -> Self {
        Self::final_composite(CompositeType::Function(function_type))
    }
}

/// The half-open flattened type-index range belonging to one recursive group.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RecursiveTypeGroup {
    /// First type index in the group.
    pub start: TypeIndex,
    /// Number of subtypes in the group.
    pub len: u32,
}

/// An exception tag whose payload is described by a function type's parameters.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Tag {
    /// Type index of a function type with no results.
    pub type_index: TypeIndex,
}

/// The external type supplied by an import.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportDescription {
    /// A function with a module type index.
    Function(TypeIndex),
    /// A table.
    Table(TableType),
    /// A linear memory.
    Memory(MemoryType),
    /// A global.
    Global(GlobalType),
    /// An exception tag.
    Tag(TypeIndex),
}

/// A module import.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Import {
    /// Import module name.
    pub module: String,
    /// Import field name.
    pub name: String,
    /// Expected external type.
    pub description: ImportDescription,
}

/// A run-length encoded local declaration in a function body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalDeclaration {
    /// Number of consecutive locals with this type.
    pub count: u32,
    /// Local value type.
    pub value_type: ValueType,
}

/// A module-defined function.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Function {
    /// Type index declared in the function section.
    pub type_index: TypeIndex,
    /// Compressed local declarations.
    pub locals: Vec<LocalDeclaration>,
    /// Function expression.
    pub body: Expression,
}

/// A module-defined global.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Global {
    /// Global type.
    pub global_type: GlobalType,
    /// Initialization expression.
    pub initializer: Expression,
}

/// An exported external value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportDescription {
    /// Exported function index.
    Function(FunctionIndex),
    /// Exported table index.
    Table(TableIndex),
    /// Exported memory index.
    Memory(MemoryIndex),
    /// Exported global index.
    Global(GlobalIndex),
    /// Exported exception tag index.
    Tag(TagIndex),
}

/// A module export.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Export {
    /// Export name.
    pub name: String,
    /// Exported item.
    pub description: ExportDescription,
}

/// The lifecycle and destination of an element segment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ElementMode {
    /// Copied into a table during instantiation and then dropped.
    Active {
        /// Destination table.
        table: TableIndex,
        /// Destination offset.
        offset: Expression,
    },
    /// Available to `table.init` until explicitly dropped.
    Passive,
    /// Unavailable at runtime, but declares referenced functions.
    Declarative,
}

/// A reference-types element segment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ElementSegment {
    /// Type of each initializer expression.
    pub reference_type: crate::ReferenceType,
    /// Reference-valued constant initializer expressions.
    pub initializers: Vec<Expression>,
    /// Whether this segment used the legacy function-index encoding.
    pub legacy_function_indices: bool,
    /// Segment mode.
    pub mode: ElementMode,
}

/// The lifecycle and destination of a data segment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataMode {
    /// Copied into memory during instantiation and then dropped.
    Active {
        /// Destination memory.
        memory: MemoryIndex,
        /// Destination offset.
        offset: Expression,
    },
    /// Available to `memory.init` until explicitly dropped.
    Passive,
}

/// A bulk-memory data segment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DataSegment {
    /// Bytes copied into memory.
    pub bytes: Vec<u8>,
    /// Segment mode.
    pub mode: DataMode,
}

/// A custom section retained by the decoder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CustomSection {
    /// UTF-8 custom-section name.
    pub name: String,
    /// Remaining custom payload.
    pub data: Vec<u8>,
}

/// An owned Core module syntax tree.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Module {
    /// Flattened function/structure/array subtypes in type-index order.
    pub types: Vec<SubType>,
    /// Recursive-group boundaries for canonicalization and validation.
    pub recursive_type_groups: Vec<RecursiveTypeGroup>,
    /// Imports in declaration order.
    pub imports: Vec<Import>,
    /// Module-defined functions.
    pub functions: Vec<Function>,
    /// Module-defined tables.
    pub tables: Vec<TableType>,
    /// Optional explicit initializer for each module-defined table.
    pub table_initializers: Vec<Option<Expression>>,
    /// Module-defined memories.
    pub memories: Vec<MemoryType>,
    /// Module-defined exception tags.
    pub tags: Vec<Tag>,
    /// Module-defined globals.
    pub globals: Vec<Global>,
    /// Exports.
    pub exports: Vec<Export>,
    /// Optional start function.
    pub start: Option<FunctionIndex>,
    /// Active element segments.
    pub elements: Vec<ElementSegment>,
    /// Active data segments.
    pub data: Vec<DataSegment>,
    /// Optional data-count section used by data-index instructions.
    pub data_count: Option<u32>,
    /// Custom sections in encounter order.
    pub custom_sections: Vec<CustomSection>,
}
