//! A bounds-checked decoder for the WebAssembly binary format.
//!
//! The low-level [`Reader`] never reads beyond its input. [`ModuleDecoder`]
//! additionally enforces the module header, section identity, uniqueness,
//! ordering, declared lengths, and a configurable allocation-independent size
//! limit. Decoding section payloads into a typed module is built on this layer.

#![forbid(unsafe_code)]

mod decode;
mod error;
mod instruction;
mod locations;
mod module;
mod reader;
mod types;

pub use error::{DecodeError, DecodeErrorKind, IntegerEncoding};
pub use locations::{
    ExecutionLocationConfig, ExecutionLocationError, ExecutionLocations, FunctionLocations,
};
pub use module::{DecoderConfig, ModuleDecoder, Section, SectionId};
pub use reader::Reader;
pub use types::{
    decode_global_type, decode_heap_type, decode_limits, decode_memory_type, decode_reference_type,
    decode_table_type, decode_value_type,
};

/// The four-byte WebAssembly module magic value.
pub const WASM_MAGIC: [u8; 4] = [0x00, 0x61, 0x73, 0x6d];

/// The binary version used by WebAssembly Core 1.0 through Core 3.0.
pub const WASM_VERSION: [u8; 4] = [0x01, 0x00, 0x00, 0x00];
pub use decode::{decode_module, decode_module_with_config, decode_module_with_locations};
