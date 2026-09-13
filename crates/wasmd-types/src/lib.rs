//! Specification-level WebAssembly types.
//!
//! This crate deliberately has no dependency on a decoder, validator, execution
//! engine, or operating-system API. Keeping that boundary makes the types usable
//! by every later `Wasmd` layer without introducing dependency cycles.

#![forbid(unsafe_code)]

mod atomic;
mod canonical;
mod features;
mod index;
mod instruction;
mod limits;
mod module;
mod value;

pub use atomic::{AtomicOpcode, AtomicOperation};
pub use canonical::canonical_type_ids;
pub use features::{WasmFeature, WasmFeatures};
pub use index::{
    DataIndex, ElementIndex, FunctionIndex, GlobalIndex, LabelIndex, LocalIndex, MemoryIndex,
    TableIndex, TagIndex, TypeIndex,
};
pub use instruction::{
    BlockType, CatchClause, Expression, Instruction, MemoryArgument, Signedness, SimpleOpcode,
    VectorImmediate,
};
pub use limits::{GlobalType, IndexType, Limits, MemoryType, Mutability, TableType};
pub use module::{
    CompositeType, CustomSection, DataMode, DataSegment, ElementMode, ElementSegment, Export,
    ExportDescription, FieldType, Function, FunctionType, Global, Import, ImportDescription,
    LocalDeclaration, Module, RecursiveTypeGroup, StorageType, SubType, Tag,
};
pub use value::{AbstractHeapType, HeapType, NumberType, ReferenceType, ValueType, VectorType};
