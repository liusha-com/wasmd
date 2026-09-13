use crate::{
    DataIndex, ElementIndex, FunctionIndex, GlobalIndex, HeapType, LabelIndex, LocalIndex,
    MemoryIndex, ReferenceType, TableIndex, TagIndex, TypeIndex, ValueType,
};

/// One handler entry attached to a `try_table` instruction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CatchClause {
    /// Catch a matching tag and branch with its payload.
    Catch {
        /// Tag to match.
        tag: TagIndex,
        /// Branch target receiving the payload.
        label: LabelIndex,
    },
    /// Catch a matching tag and branch with its payload plus an exception reference.
    CatchRef {
        /// Tag to match.
        tag: TagIndex,
        /// Branch target receiving payload and exception reference.
        label: LabelIndex,
    },
    /// Catch any exception and branch without values.
    CatchAll {
        /// Branch target.
        label: LabelIndex,
    },
    /// Catch any exception and branch with an exception reference.
    CatchAllRef {
        /// Branch target receiving the exception reference.
        label: LabelIndex,
    },
}

/// The type signature attached to a structured control instruction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BlockType {
    /// No result values.
    Empty,
    /// One inline result value, as used by Core 1.0.
    Value(ValueType),
    /// A type index, as introduced by multi-value.
    Type(TypeIndex),
}

/// Signed or unsigned interpretation of a packed integer field.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Signedness {
    /// Sign-extend the packed value.
    Signed,
    /// Zero-extend the packed value.
    Unsigned,
}

/// Alignment and offset immediates for a memory access.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MemoryArgument {
    /// Alignment exponent encoded by the module.
    pub align: u32,
    /// Static address offset.
    pub offset: u64,
    /// Target memory, encoded explicitly when non-zero.
    pub memory: MemoryIndex,
    /// Whether the multi-memory encoding carried an explicit memory index,
    /// including an explicitly encoded index zero.
    pub memory_index_explicit: bool,
}

/// Immediate payload carried by a `0xfd` SIMD instruction.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum VectorImmediate {
    /// The instruction has no immediate payload.
    None,
    /// A 128-bit constant encoded as exact bytes.
    Bytes([u8; 16]),
    /// Sixteen shuffle lane indices.
    Shuffle([u8; 16]),
    /// A lane index.
    Lane(u8),
    /// A vector memory argument.
    Memory(MemoryArgument),
    /// A vector memory argument followed by a lane index.
    MemoryLane {
        /// Memory access argument.
        argument: MemoryArgument,
        /// Lane selected by the instruction.
        lane: u8,
    },
}

/// An opcode with no immediate operand.
///
/// The contained byte is a supported simple control, parametric, numeric, or
/// sign-extension opcode accepted by the binary decoder.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub struct SimpleOpcode(u8);

impl SimpleOpcode {
    /// Creates a supported simple opcode when `byte` has no immediate operand.
    #[must_use]
    pub const fn new(byte: u8) -> Option<Self> {
        match byte {
            0x00 | 0x01 | 0x0f | 0x1a | 0x1b | 0x45..=0xc4 => Some(Self(byte)),
            _ => None,
        }
    }

    /// Returns the binary opcode byte.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self.0
    }
}

/// A decoded WebAssembly instruction.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Instruction {
    /// Wait for notification at an address if the expected value matches.
    AtomicWait {
        /// Selects wait64 instead of wait32; timeout is always i64 nanoseconds.
        wide: bool,
        /// Naturally aligned address and selected memory.
        argument: MemoryArgument,
    },
    /// Notify up to an unsigned i32 count of waiters at an address.
    AtomicNotify(MemoryArgument),
    /// A naturally aligned atomic memory access or read-modify-write transaction.
    AtomicMemory {
        /// Checked memory subopcode (does not include wait/notify).
        opcode: crate::AtomicOpcode,
        /// Address, alignment and selected memory.
        argument: MemoryArgument,
    },
    /// Sequentially consistent fence; the reserved binary byte must be zero.
    AtomicFence,
    /// An instruction with no immediate operand.
    Simple(SimpleOpcode),
    /// A block and its nested instructions.
    Block(BlockType, Vec<Self>),
    /// A loop and its nested instructions.
    Loop(BlockType, Vec<Self>),
    /// An if instruction with then and else arms.
    If {
        /// Block signature.
        block_type: BlockType,
        /// Instructions executed when the condition is non-zero.
        then_instructions: Vec<Self>,
        /// Instructions executed otherwise.
        else_instructions: Vec<Self>,
    },
    /// An unconditional branch.
    Branch(LabelIndex),
    /// A conditional branch.
    BranchIf(LabelIndex),
    /// A branch table and its default target.
    BranchTable {
        /// Indexed branch targets.
        targets: Vec<LabelIndex>,
        /// Fallback target.
        default: LabelIndex,
    },
    /// A direct function call.
    Call(FunctionIndex),
    /// Calls a non-null concrete function reference.
    CallReference(TypeIndex),
    /// An indirect function call.
    CallIndirect {
        /// Expected function type.
        type_index: TypeIndex,
        /// Target table.
        table_index: TableIndex,
    },
    /// Tail-calls a function while reusing the current activation.
    ReturnCall(FunctionIndex),
    /// Tail-calls a function selected from a table.
    ReturnCallIndirect {
        /// Expected function type.
        type_index: TypeIndex,
        /// Function table.
        table_index: TableIndex,
    },
    /// Tail-calls a typed function reference.
    ReturnCallReference(TypeIndex),
    /// Throws a new exception carrying the tag's parameter values.
    Throw(TagIndex),
    /// Rethrows an exception reference.
    ThrowReference,
    /// Runs a block with table-based exception handlers.
    TryTable {
        /// Block signature.
        block_type: BlockType,
        /// Ordered catch clauses.
        catches: Vec<CatchClause>,
        /// Protected instruction sequence.
        body: Vec<Self>,
    },
    /// Reads a local variable.
    LocalGet(LocalIndex),
    /// Writes a local variable.
    LocalSet(LocalIndex),
    /// Writes and preserves a local variable value.
    LocalTee(LocalIndex),
    /// Selects one of two values using an explicit result type.
    TypedSelect(Vec<ValueType>),
    /// Reads a global variable.
    GlobalGet(GlobalIndex),
    /// Writes a global variable.
    GlobalSet(GlobalIndex),
    /// Reads a table element.
    TableGet(TableIndex),
    /// Writes a table element.
    TableSet(TableIndex),
    /// A load or store opcode with its memory argument.
    MemoryAccess {
        /// Opcode in the inclusive range `0x28..=0x3e`.
        opcode: u8,
        /// Decoded memory immediate.
        argument: MemoryArgument,
    },
    /// Returns the current memory size.
    MemorySize(MemoryIndex),
    /// Attempts to grow a memory.
    MemoryGrow(MemoryIndex),
    /// Copies bytes between memories.
    MemoryCopy {
        /// Destination memory.
        destination: MemoryIndex,
        /// Source memory.
        source: MemoryIndex,
    },
    /// Fills a memory range with a byte value.
    MemoryFill(MemoryIndex),
    /// Copies bytes from a data segment into memory.
    MemoryInit {
        /// Data segment.
        data: DataIndex,
        /// Destination memory.
        memory: MemoryIndex,
    },
    /// Makes a data segment unavailable.
    DataDrop(DataIndex),
    /// Copies references between tables.
    TableCopy {
        /// Destination table.
        destination: TableIndex,
        /// Source table.
        source: TableIndex,
    },
    /// Fills a table range with a reference.
    TableFill(TableIndex),
    /// Grows a table.
    TableGrow(TableIndex),
    /// Returns a table's current size.
    TableSize(TableIndex),
    /// Copies references from an element segment into a table.
    TableInit {
        /// Element segment.
        element: ElementIndex,
        /// Destination table.
        table: TableIndex,
    },
    /// Makes an element segment unavailable.
    ElementDrop(ElementIndex),
    /// A saturating float-to-integer conversion (`0..=7` subopcode).
    TruncateSaturating(u8),
    /// Creates a null reference of the specified heap type.
    ReferenceNull(HeapType),
    /// Tests whether a reference is null.
    ReferenceIsNull,
    /// Creates a reference to a module function.
    ReferenceFunction(FunctionIndex),
    /// Compares two equality references by identity/value.
    ReferenceEqual,
    /// Traps on null and refines a reference to non-null.
    ReferenceAsNonNull,
    /// Branches when a reference is null.
    BranchOnNull(LabelIndex),
    /// Branches when a reference is non-null.
    BranchOnNonNull(LabelIndex),
    /// Tests whether a reference has the requested runtime type.
    ReferenceTest(ReferenceType),
    /// Casts a reference or traps if the runtime type does not match.
    ReferenceCast(ReferenceType),
    /// Branches according to a runtime reference cast.
    BranchOnCast {
        /// Branch target.
        label: LabelIndex,
        /// Static source reference type.
        source: ReferenceType,
        /// Runtime target reference type.
        target: ReferenceType,
        /// Branch on failed instead of successful cast.
        on_failure: bool,
    },
    /// Allocates a structure from explicit field operands.
    StructNew(TypeIndex),
    /// Allocates a structure using defaultable field values.
    StructNewDefault(TypeIndex),
    /// Reads a structure field, optionally extending packed storage.
    StructGet {
        /// Structure type.
        type_index: TypeIndex,
        /// Field index.
        field_index: u32,
        /// Packed integer extension, absent for ordinary value fields.
        signedness: Option<Signedness>,
    },
    /// Updates a mutable structure field.
    StructSet {
        /// Structure type.
        type_index: TypeIndex,
        /// Field index.
        field_index: u32,
    },
    /// Allocates and repeats one explicit array element.
    ArrayNew(TypeIndex),
    /// Allocates an array using its default element value.
    ArrayNewDefault(TypeIndex),
    /// Allocates an array from a fixed number of stack operands.
    ArrayNewFixed {
        /// Array type.
        type_index: TypeIndex,
        /// Number of explicit elements.
        length: u32,
    },
    /// Allocates an array from a data segment.
    ArrayNewData {
        /// Array type.
        type_index: TypeIndex,
        /// Source data segment.
        data: DataIndex,
    },
    /// Allocates an array from an element segment.
    ArrayNewElement {
        /// Array type.
        type_index: TypeIndex,
        /// Source element segment.
        element: ElementIndex,
    },
    /// Reads an array element.
    ArrayGet {
        /// Array type.
        type_index: TypeIndex,
        /// Packed integer extension.
        signedness: Option<Signedness>,
    },
    /// Updates an array element.
    ArraySet(TypeIndex),
    /// Returns an array length.
    ArrayLength,
    /// Fills an array range.
    ArrayFill(TypeIndex),
    /// Copies an array range.
    ArrayCopy {
        /// Destination array type.
        destination: TypeIndex,
        /// Source array type.
        source: TypeIndex,
    },
    /// Initializes an array range from data.
    ArrayInitData {
        /// Array type.
        type_index: TypeIndex,
        /// Source data segment.
        data: DataIndex,
    },
    /// Initializes an array range from element values.
    ArrayInitElement {
        /// Array type.
        type_index: TypeIndex,
        /// Source element segment.
        element: ElementIndex,
    },
    /// Converts an `i32` to an unboxed signed 31-bit reference.
    ReferenceI31,
    /// Extracts an i31 payload.
    I31Get(Signedness),
    /// Converts an external reference to the internal `any` hierarchy.
    AnyConvertExtern,
    /// Converts an internal reference to an external reference.
    ExternConvertAny,
    /// A signed 32-bit integer constant.
    I32Constant(i32),
    /// A signed 64-bit integer constant.
    I64Constant(i64),
    /// Raw IEEE 754 binary32 bits.
    F32Constant(u32),
    /// Raw IEEE 754 binary64 bits.
    F64Constant(u64),
    /// A SIMD or Relaxed SIMD instruction identified by its `0xfd` subopcode.
    Vector {
        /// Unsigned LEB128 subopcode.
        opcode: u32,
        /// Opcode-specific immediate payload.
        immediate: VectorImmediate,
    },
}

/// A sequence terminated by an `end` opcode.
pub type Expression = Vec<Instruction>;

#[cfg(test)]
mod tests {
    use super::SimpleOpcode;

    #[test]
    fn simple_opcode_excludes_immediate_and_reserved_opcodes() {
        assert_eq!(SimpleOpcode::new(0x6a).map(SimpleOpcode::byte), Some(0x6a));
        assert_eq!(SimpleOpcode::new(0x10), None);
        assert_eq!(SimpleOpcode::new(0xc5), None);
    }
}
