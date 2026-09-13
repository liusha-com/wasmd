use core::fmt;
use wasmd_types::WasmFeature;

/// Whether an integer encoding is signed or unsigned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IntegerEncoding {
    /// Unsigned LEB128.
    Unsigned,
    /// Signed LEB128.
    Signed,
}

/// The reason binary decoding failed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum DecodeErrorKind {
    /// The binary uses a proposal disabled by the selected engine profile.
    FeatureDisabled {
        /// Disabled proposal required at this offset.
        feature: WasmFeature,
    },
    /// The input ended before the requested number of bytes was available.
    UnexpectedEnd {
        /// Number of bytes requested.
        requested: usize,
        /// Number of bytes still available.
        remaining: usize,
    },
    /// The module magic did not match `\0asm`.
    InvalidMagic {
        /// Bytes encountered in the input.
        actual: [u8; 4],
    },
    /// The binary module version is not supported.
    UnsupportedVersion {
        /// Version bytes encountered in the input.
        actual: [u8; 4],
    },
    /// A LEB128 integer used more bytes than its bit width permits.
    IntegerTooLong {
        /// Integer bit width.
        bits: u8,
        /// Signed or unsigned representation.
        encoding: IntegerEncoding,
    },
    /// A LEB128 integer has non-zero or non-sign-extended unused bits.
    InvalidInteger {
        /// Integer bit width.
        bits: u8,
        /// Signed or unsigned representation.
        encoding: IntegerEncoding,
    },
    /// A byte is not the start of a Core 3.0 value type.
    InvalidValueType {
        /// Invalid leading byte.
        byte: u8,
    },
    /// A signed heap-type code is neither abstract nor a concrete type index.
    InvalidHeapType {
        /// Decoded signed 33-bit value.
        value: i64,
    },
    /// A limits flag byte is not defined by Core 3.0.
    InvalidLimitsFlag {
        /// Invalid flag byte.
        byte: u8,
    },
    /// A mutability byte is neither constant nor variable.
    InvalidMutability {
        /// Invalid mutability byte.
        byte: u8,
    },
    /// A length-prefixed name is not valid UTF-8.
    InvalidUtf8,
    /// A vector declares more elements than the configured decoder limit.
    VectorTooLong {
        /// Declared element count.
        count: u32,
        /// Configured maximum element count.
        limit: u32,
    },
    /// A name declares more bytes than the configured decoder limit.
    NameTooLong {
        /// Declared name byte length.
        length: u32,
        /// Configured maximum name byte length.
        limit: u32,
    },
    /// A type form byte is not valid in a Core 1.0 module.
    InvalidTypeForm {
        /// Invalid type form byte.
        byte: u8,
    },
    /// An external kind byte is not valid in a Core 1.0 module.
    InvalidExternalKind {
        /// Invalid external kind byte.
        byte: u8,
    },
    /// A reserved immediate byte was not zero.
    InvalidReservedByte {
        /// Non-zero reserved byte.
        byte: u8,
    },
    /// A memory argument uses undefined flag bits.
    InvalidMemoryArgumentFlags {
        /// Encoded flags value.
        flags: u32,
    },
    /// An opcode is not part of the Core 1.0 instruction set.
    InvalidOpcode {
        /// Invalid opcode byte.
        opcode: u8,
    },
    /// An `else` marker occurred outside an `if` then-arm.
    UnexpectedElse,
    /// Structured instructions exceed the configured nesting limit.
    NestingTooDeep {
        /// Configured maximum nesting depth.
        limit: u32,
    },
    /// A decoded section or function body contains unconsumed bytes.
    TrailingBytes {
        /// Number of unconsumed bytes.
        remaining: usize,
    },
    /// Function and code section lengths differ.
    FunctionCodeLengthMismatch {
        /// Number of function declarations.
        functions: usize,
        /// Number of code bodies.
        bodies: usize,
    },
    /// The data-count section does not match the data section length.
    DataCountMismatch {
        /// Declared data segment count.
        declared: u32,
        /// Decoded data segment count.
        actual: usize,
    },
    /// A data-index instruction occurs without a data-count section.
    MissingDataCount,
    /// A function body exceeds the configured byte limit.
    FunctionBodyTooLarge {
        /// Declared function body size.
        size: u32,
        /// Configured maximum function body size.
        limit: u32,
    },
    /// Compressed local declarations exceed the configured total-local limit.
    TooManyLocals {
        /// Total number of locals declared so far.
        count: u64,
        /// Configured maximum local count.
        limit: u32,
    },
    /// A segment encoding is valid only in a post-MVP profile.
    UnsupportedSegmentForm {
        /// Segment discriminant.
        flags: u32,
    },
    /// A standard section belongs to a later Core profile.
    UnsupportedSection {
        /// Unsupported standard section identifier.
        id: u8,
    },
    /// A section identifier is not defined by the selected Core profile.
    UnknownSection {
        /// Unknown section byte.
        id: u8,
    },
    /// A non-custom section occurred more than once.
    DuplicateSection {
        /// Repeated section byte.
        id: u8,
    },
    /// A standard section appeared after a section that must follow it.
    SectionOutOfOrder {
        /// Misplaced section byte.
        id: u8,
    },
    /// A declared section length exceeds the configured decoder limit.
    SectionTooLarge {
        /// Declared byte length.
        size: u64,
        /// Configured maximum byte length.
        limit: usize,
    },
}

/// A binary decoding failure and its absolute input offset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodeError {
    offset: usize,
    kind: DecodeErrorKind,
}

impl DecodeError {
    /// Creates an error at an absolute input offset.
    #[must_use]
    pub const fn new(offset: usize, kind: DecodeErrorKind) -> Self {
        Self { offset, kind }
    }

    /// Returns the absolute byte offset at which decoding failed.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }

    /// Returns the structured error reason.
    #[must_use]
    pub const fn kind(&self) -> &DecodeErrorKind {
        &self.kind
    }
}

impl fmt::Display for DecodeError {
    // Keeping every structured error rendering in one exhaustive match makes
    // additions compiler-checked and avoids a second, drifting error taxonomy.
    #[allow(clippy::too_many_lines)]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "binary decode error at offset {}: ", self.offset)?;
        match &self.kind {
            DecodeErrorKind::FeatureDisabled { feature } => {
                write!(
                    formatter,
                    "WebAssembly feature {} is disabled",
                    feature.as_str()
                )
            }
            DecodeErrorKind::UnexpectedEnd {
                requested,
                remaining,
            } => write!(
                formatter,
                "unexpected end of input (requested {requested} bytes, {remaining} remain)"
            ),
            DecodeErrorKind::InvalidMagic { actual } => {
                write!(formatter, "invalid WebAssembly magic {actual:02x?}")
            }
            DecodeErrorKind::UnsupportedVersion { actual } => {
                write!(formatter, "unsupported WebAssembly version {actual:02x?}")
            }
            DecodeErrorKind::IntegerTooLong { bits, encoding } => {
                write!(formatter, "{encoding:?} LEB128 integer exceeds {bits} bits")
            }
            DecodeErrorKind::InvalidInteger { bits, encoding } => write!(
                formatter,
                "{encoding:?} LEB128 integer has invalid unused bits for {bits} bits"
            ),
            DecodeErrorKind::InvalidValueType { byte } => {
                write!(formatter, "invalid Core 3.0 value type byte 0x{byte:02x}")
            }
            DecodeErrorKind::InvalidHeapType { value } => {
                write!(formatter, "invalid Core 3.0 heap type encoding {value}")
            }
            DecodeErrorKind::InvalidLimitsFlag { byte } => {
                write!(formatter, "invalid Core 3.0 limits flag 0x{byte:02x}")
            }
            DecodeErrorKind::InvalidMutability { byte } => {
                write!(formatter, "invalid global mutability byte 0x{byte:02x}")
            }
            DecodeErrorKind::InvalidUtf8 => write!(formatter, "name is not valid UTF-8"),
            DecodeErrorKind::VectorTooLong { count, limit } => {
                write!(
                    formatter,
                    "vector length {count} exceeds configured limit {limit}"
                )
            }
            DecodeErrorKind::NameTooLong { length, limit } => {
                write!(
                    formatter,
                    "name length {length} exceeds configured limit {limit}"
                )
            }
            DecodeErrorKind::InvalidTypeForm { byte } => {
                write!(formatter, "invalid Core 1.0 type form 0x{byte:02x}")
            }
            DecodeErrorKind::InvalidExternalKind { byte } => {
                write!(formatter, "invalid Core 1.0 external kind 0x{byte:02x}")
            }
            DecodeErrorKind::InvalidReservedByte { byte } => {
                write!(
                    formatter,
                    "reserved immediate must be zero, found 0x{byte:02x}"
                )
            }
            DecodeErrorKind::InvalidMemoryArgumentFlags { flags } => {
                write!(formatter, "invalid memory argument flags 0x{flags:x}")
            }
            DecodeErrorKind::InvalidOpcode { opcode } => {
                write!(formatter, "invalid Core 1.0 opcode 0x{opcode:02x}")
            }
            DecodeErrorKind::UnexpectedElse => write!(formatter, "unexpected else opcode"),
            DecodeErrorKind::NestingTooDeep { limit } => {
                write!(
                    formatter,
                    "instruction nesting exceeds configured limit {limit}"
                )
            }
            DecodeErrorKind::TrailingBytes { remaining } => {
                write!(formatter, "decoded payload has {remaining} trailing bytes")
            }
            DecodeErrorKind::FunctionCodeLengthMismatch { functions, bodies } => write!(
                formatter,
                "function section has {functions} entries but code section has {bodies} bodies"
            ),
            DecodeErrorKind::DataCountMismatch { declared, actual } => write!(
                formatter,
                "data count declares {declared} segments but data section has {actual}"
            ),
            DecodeErrorKind::MissingDataCount => {
                write!(
                    formatter,
                    "data-index instruction requires a data-count section"
                )
            }
            DecodeErrorKind::FunctionBodyTooLarge { size, limit } => write!(
                formatter,
                "function body size {size} exceeds configured limit {limit}"
            ),
            DecodeErrorKind::TooManyLocals { count, limit } => {
                write!(
                    formatter,
                    "function declares {count} locals, exceeding limit {limit}"
                )
            }
            DecodeErrorKind::UnsupportedSegmentForm { flags } => write!(
                formatter,
                "segment form {flags} is not supported by the Core 1.0 decoder"
            ),
            DecodeErrorKind::UnsupportedSection { id } => {
                write!(formatter, "section id {id} is not part of Core 1.0")
            }
            DecodeErrorKind::UnknownSection { id } => {
                write!(formatter, "unknown standard section id {id}")
            }
            DecodeErrorKind::DuplicateSection { id } => {
                write!(formatter, "standard section id {id} occurs more than once")
            }
            DecodeErrorKind::SectionOutOfOrder { id } => {
                write!(formatter, "standard section id {id} is out of order")
            }
            DecodeErrorKind::SectionTooLarge { size, limit } => write!(
                formatter,
                "section declares {size} bytes, exceeding configured limit {limit}"
            ),
        }
    }
}

impl std::error::Error for DecodeError {}
