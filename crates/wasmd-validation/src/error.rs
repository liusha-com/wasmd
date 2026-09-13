use core::fmt;
use wasmd_types::{ValueType, WasmFeature};

/// The module component being validated when an error occurred.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ValidationContext {
    /// Module-wide constraints.
    Module,
    /// A type-section entry.
    Type(u32),
    /// An import-section entry.
    Import(u32),
    /// A module-defined function.
    Function(u32),
    /// A module-defined global.
    Global(u32),
    /// An export-section entry.
    Export(u32),
    /// The start declaration.
    Start,
    /// An element segment.
    Element(u32),
    /// A data segment.
    Data(u32),
}

/// A WebAssembly index space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexSpace {
    /// Type indices.
    Type,
    /// Function indices.
    Function,
    /// Table indices.
    Table,
    /// Memory indices.
    Memory,
    /// Global indices.
    Global,
    /// Local indices.
    Local,
    /// Relative label indices.
    Label,
    /// Element segment indices.
    Element,
    /// Data segment indices.
    Data,
    /// Exception tag indices.
    Tag,
}

/// The reason validation failed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ValidationErrorKind {
    /// The module requires a proposal disabled by the selected profile.
    FeatureDisabled {
        /// Disabled proposal required by the module.
        feature: WasmFeature,
    },
    /// A type is not part of the Core 1.0 value-type set.
    UnsupportedValueType(ValueType),
    /// A function type has more results than Core 1.0 permits.
    TooManyResults {
        /// Actual result count.
        count: usize,
    },
    /// A typed select must declare exactly one result type.
    InvalidTypedSelect,
    /// A tag type must name a function type with no results.
    InvalidTagType,
    /// A declared supertype is final, cyclic, forward, or structurally incompatible.
    InvalidSubtype,
    /// An instruction requires a function/structure/array type of another kind.
    InvalidCompositeType,
    /// A GC field index is outside its structure type.
    UnknownField {
        /// Missing field index.
        index: u32,
    },
    /// A default constructor targets a non-defaultable field.
    NonDefaultableField,
    /// A write targets an immutable GC field or array element.
    ImmutableField,
    /// The optional data count does not match the data segment list.
    InvalidDataCount,
    /// A SIMD instruction has an immediate of the wrong form.
    InvalidVectorImmediate,
    /// A SIMD lane index is outside its lane shape.
    InvalidLaneIndex {
        /// Encoded lane index.
        lane: u8,
        /// Exclusive lane-count bound.
        maximum: u8,
    },
    /// An index does not exist in its index space.
    UnknownIndex {
        /// Index space queried.
        space: IndexSpace,
        /// Invalid index value.
        index: u32,
    },
    /// Operand types do not match an instruction signature.
    TypeMismatch {
        /// Required operand type.
        expected: ValueType,
        /// Actual operand, or `None` for a non-polymorphic empty stack.
        actual: Option<ValueType>,
    },
    /// A control construct left extra operands on its stack.
    UnexpectedOperands {
        /// Number of extra operands.
        count: usize,
    },
    /// An if expression with results has no else arm.
    MissingElse,
    /// Limits have an inverted or out-of-range bound.
    InvalidLimits,
    /// Core 1.0 permits at most one table per module instance.
    MultipleTables,
    /// Core 1.0 permits at most one memory per module instance.
    MultipleMemories,
    /// A table does not have the Core 1.0 `funcref` element type.
    InvalidTableElementType,
    /// A memory access alignment exponent exceeds its natural alignment.
    AlignmentTooLarge {
        /// Encoded exponent.
        align: u32,
        /// Maximum permitted exponent.
        maximum: u32,
    },
    /// Atomic alignment must equal the natural alignment, not merely be smaller.
    InvalidAtomicAlignment {
        /// Encoded exponent.
        align: u32,
        /// Required exponent.
        required: u32,
    },
    /// A Core 1.0 memory offset does not fit in 32 bits.
    MemoryOffsetTooLarge {
        /// Encoded or constructed offset.
        offset: u64,
    },
    /// An instruction requires a table but the module has none.
    MissingTable,
    /// An instruction requires a memory but the module has none.
    MissingMemory,
    /// An immutable global is the target of `global.set`.
    ImmutableGlobal {
        /// Global index.
        index: u32,
    },
    /// A constant expression contains a disallowed instruction or has bad type.
    InvalidConstantExpression,
    /// A constant expression references a non-imported or mutable global.
    InvalidConstantGlobal {
        /// Referenced global index.
        index: u32,
    },
    /// Two exports use the same name.
    DuplicateExport {
        /// Repeated export name.
        name: String,
    },
    /// The start function type is not `[] -> []`.
    InvalidStartType,
    /// Parameters and declared locals exceed the Core 1.0 index space.
    TooManyLocals,
    /// A non-defaultable local is read before initialization in its scope.
    UninitializedLocal {
        /// Local index.
        index: u32,
    },
    /// The AST contains an instruction outside the Core 1.0 profile.
    UnsupportedInstruction,
}

/// A validation failure with module and instruction context.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidationError {
    context: ValidationContext,
    instruction_path: Vec<usize>,
    kind: ValidationErrorKind,
}

impl ValidationError {
    /// Creates a validation error outside an instruction body.
    #[must_use]
    pub const fn new(context: ValidationContext, kind: ValidationErrorKind) -> Self {
        Self {
            context,
            instruction_path: Vec::new(),
            kind,
        }
    }

    /// Returns the module component being checked.
    #[must_use]
    pub const fn context(&self) -> &ValidationContext {
        &self.context
    }

    /// Returns indices locating a nested instruction within its expression.
    #[must_use]
    pub fn instruction_path(&self) -> &[usize] {
        &self.instruction_path
    }

    /// Returns the structured validation reason.
    #[must_use]
    pub const fn kind(&self) -> &ValidationErrorKind {
        &self.kind
    }

    pub(crate) fn prepend_instruction(&mut self, index: usize) {
        self.instruction_path.insert(0, index);
    }
}

impl fmt::Display for ValidationError {
    #[allow(clippy::too_many_lines)]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "validation error in {:?}", self.context)?;
        if !self.instruction_path.is_empty() {
            write!(
                formatter,
                " at instruction path {:?}",
                self.instruction_path
            )?;
        }
        write!(formatter, ": ")?;
        match &self.kind {
            ValidationErrorKind::FeatureDisabled { feature } => {
                write!(
                    formatter,
                    "WebAssembly feature {} is disabled",
                    feature.as_str()
                )
            }
            ValidationErrorKind::UnsupportedValueType(value_type) => {
                write!(formatter, "value type {value_type:?} is not in Core 1.0")
            }
            ValidationErrorKind::TooManyResults { count } => {
                write!(
                    formatter,
                    "function type has {count} results; Core 1.0 permits one"
                )
            }
            ValidationErrorKind::InvalidTypedSelect => {
                write!(formatter, "typed select must declare exactly one type")
            }
            ValidationErrorKind::InvalidTagType => {
                write!(formatter, "exception tag type must have no results")
            }
            ValidationErrorKind::InvalidSubtype => write!(formatter, "invalid subtype declaration"),
            ValidationErrorKind::InvalidCompositeType => {
                write!(formatter, "wrong composite type for instruction")
            }
            ValidationErrorKind::UnknownField { index } => {
                write!(formatter, "unknown field index {index}")
            }
            ValidationErrorKind::NonDefaultableField => {
                write!(formatter, "field has no default value")
            }
            ValidationErrorKind::ImmutableField => write!(formatter, "GC field is immutable"),
            ValidationErrorKind::InvalidDataCount => {
                write!(
                    formatter,
                    "data count does not match data segments or is missing"
                )
            }
            ValidationErrorKind::InvalidVectorImmediate => {
                write!(formatter, "invalid SIMD immediate")
            }
            ValidationErrorKind::InvalidLaneIndex { lane, maximum } => {
                write!(formatter, "SIMD lane {lane} exceeds lane count {maximum}")
            }
            ValidationErrorKind::UnknownIndex { space, index } => {
                write!(formatter, "unknown {space:?} index {index}")
            }
            ValidationErrorKind::TypeMismatch { expected, actual } => {
                write!(formatter, "expected {expected:?}, found {actual:?}")
            }
            ValidationErrorKind::UnexpectedOperands { count } => {
                write!(formatter, "control construct leaves {count} extra operands")
            }
            ValidationErrorKind::MissingElse => {
                write!(
                    formatter,
                    "result-producing if instruction requires an else arm"
                )
            }
            ValidationErrorKind::InvalidLimits => write!(formatter, "invalid limits"),
            ValidationErrorKind::MultipleTables => write!(formatter, "multiple tables"),
            ValidationErrorKind::MultipleMemories => write!(formatter, "multiple memories"),
            ValidationErrorKind::InvalidTableElementType => {
                write!(formatter, "table element type must be funcref")
            }
            ValidationErrorKind::InvalidAtomicAlignment { align, required } => write!(
                formatter,
                "atomic alignment {align} must equal natural alignment {required}"
            ),
            ValidationErrorKind::AlignmentTooLarge { align, maximum } => write!(
                formatter,
                "memory alignment exponent {align} exceeds natural alignment {maximum}"
            ),
            ValidationErrorKind::MemoryOffsetTooLarge { offset } => {
                write!(
                    formatter,
                    "memory offset {offset} exceeds the Core 1.0 u32 range"
                )
            }
            ValidationErrorKind::MissingTable => write!(formatter, "table is required"),
            ValidationErrorKind::MissingMemory => write!(formatter, "memory is required"),
            ValidationErrorKind::ImmutableGlobal { index } => {
                write!(formatter, "global {index} is immutable")
            }
            ValidationErrorKind::InvalidConstantExpression => {
                write!(formatter, "invalid constant expression")
            }
            ValidationErrorKind::InvalidConstantGlobal { index } => write!(
                formatter,
                "constant expression global {index} is not an immutable imported global"
            ),
            ValidationErrorKind::DuplicateExport { name } => {
                write!(formatter, "duplicate export name {name:?}")
            }
            ValidationErrorKind::InvalidStartType => {
                write!(formatter, "start function must have type [] -> []")
            }
            ValidationErrorKind::TooManyLocals => {
                write!(formatter, "function locals exceed the u32 index space")
            }
            ValidationErrorKind::UninitializedLocal { index } => {
                write!(formatter, "local {index} is uninitialized")
            }
            ValidationErrorKind::UnsupportedInstruction => {
                write!(formatter, "instruction is not part of Core 1.0")
            }
        }
    }
}

impl std::error::Error for ValidationError {}
