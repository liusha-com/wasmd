//! Bounds-checked structural decoder for WebAssembly Component Model binaries.

#![forbid(unsafe_code)]

use core::fmt;
use wasmd_binary::{DecoderConfig as CoreDecoderConfig, Reader, WASM_MAGIC};
use wasmd_component_types::{COMPONENT_VERSION, Component, ComponentSection, ComponentSectionId};

/// Hard limits for structural component decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ComponentDecoderConfig {
    /// Maximum complete component byte length.
    pub max_component_bytes: usize,
    /// Maximum payload length of one section.
    pub max_section_bytes: usize,
    /// Maximum total sections, including nested components.
    pub max_sections: usize,
    /// Maximum nested component depth.
    pub max_nesting_depth: u32,
    /// Maximum custom-section name length.
    pub max_name_bytes: usize,
    /// Limits used to decode embedded Core modules.
    pub core: CoreDecoderConfig,
}

impl Default for ComponentDecoderConfig {
    fn default() -> Self {
        Self {
            max_component_bytes: 64 * 1024 * 1024,
            max_section_bytes: 16 * 1024 * 1024,
            max_sections: 100_000,
            max_nesting_depth: 100,
            max_name_bytes: 64 * 1024,
            core: CoreDecoderConfig::default(),
        }
    }
}

/// Structured reason that component decoding failed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComponentDecodeErrorKind {
    /// The complete input exceeds the configured limit.
    ComponentTooLarge {
        /// Actual byte length.
        size: usize,
        /// Configured byte limit.
        limit: usize,
    },
    /// The input ended in the middle of a structure.
    UnexpectedEnd,
    /// The magic bytes are not `\0asm`.
    InvalidMagic {
        /// Bytes found in the magic position.
        actual: [u8; 4],
    },
    /// The version/layer does not identify the locked Component Model format.
    UnsupportedVersion {
        /// Version and layer bytes found in the input.
        actual: [u8; 4],
    },
    /// A section id is outside the Component Model range.
    UnknownSection {
        /// Unknown section byte.
        id: u8,
    },
    /// A section payload exceeds the configured limit.
    SectionTooLarge {
        /// Declared payload byte length.
        size: usize,
        /// Configured payload limit.
        limit: usize,
    },
    /// The component contains too many sections.
    TooManySections {
        /// Configured aggregate section-count limit.
        limit: usize,
    },
    /// Nested components exceed the configured depth.
    NestingTooDeep {
        /// Configured nesting limit.
        limit: u32,
    },
    /// A length or section-size integer is malformed.
    InvalidInteger,
    /// A custom-section name is too large.
    NameTooLong {
        /// Declared name byte length.
        size: usize,
        /// Configured name limit.
        limit: usize,
    },
    /// A custom-section name is not UTF-8.
    InvalidUtf8,
    /// An embedded Core module is malformed or invalid.
    InvalidCoreModule {
        /// Underlying Core decoder diagnostic.
        message: String,
    },
}

/// Component decoding failure with an absolute byte offset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentDecodeError {
    offset: usize,
    kind: ComponentDecodeErrorKind,
}

impl ComponentDecodeError {
    const fn new(offset: usize, kind: ComponentDecodeErrorKind) -> Self {
        Self { offset, kind }
    }

    /// Returns the absolute input offset associated with this error.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }

    /// Returns the structured error reason.
    #[must_use]
    pub const fn kind(&self) -> &ComponentDecodeErrorKind {
        &self.kind
    }
}

impl fmt::Display for ComponentDecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "component decode error at offset {}: ",
            self.offset
        )?;
        match &self.kind {
            ComponentDecodeErrorKind::ComponentTooLarge { size, limit } => {
                write!(formatter, "component size {size} exceeds limit {limit}")
            }
            ComponentDecodeErrorKind::UnexpectedEnd => formatter.write_str("unexpected end"),
            ComponentDecodeErrorKind::InvalidMagic { actual } => {
                write!(formatter, "invalid magic {actual:02x?}")
            }
            ComponentDecodeErrorKind::UnsupportedVersion { actual } => {
                write!(
                    formatter,
                    "unsupported component version/layer {actual:02x?}"
                )
            }
            ComponentDecodeErrorKind::UnknownSection { id } => {
                write!(formatter, "unknown component section {id}")
            }
            ComponentDecodeErrorKind::SectionTooLarge { size, limit } => {
                write!(formatter, "section size {size} exceeds limit {limit}")
            }
            ComponentDecodeErrorKind::TooManySections { limit } => {
                write!(formatter, "section count exceeds limit {limit}")
            }
            ComponentDecodeErrorKind::NestingTooDeep { limit } => {
                write!(formatter, "component nesting exceeds limit {limit}")
            }
            ComponentDecodeErrorKind::InvalidInteger => {
                formatter.write_str("invalid unsigned LEB128 integer")
            }
            ComponentDecodeErrorKind::NameTooLong { size, limit } => {
                write!(formatter, "custom name size {size} exceeds limit {limit}")
            }
            ComponentDecodeErrorKind::InvalidUtf8 => {
                formatter.write_str("custom name is not UTF-8")
            }
            ComponentDecodeErrorKind::InvalidCoreModule { message } => {
                write!(formatter, "invalid embedded Core module: {message}")
            }
        }
    }
}

impl std::error::Error for ComponentDecodeError {}

/// Returns whether the first eight bytes identify a Component Model binary.
#[must_use]
pub fn is_component_binary(bytes: &[u8]) -> bool {
    bytes.get(..4) == Some(WASM_MAGIC.as_slice())
        && bytes.get(4..8) == Some(COMPONENT_VERSION.as_slice())
}

/// Structurally decodes a component using default limits.
///
/// # Errors
///
/// Returns a structured error for a malformed or oversized component.
pub fn decode_component(bytes: &[u8]) -> Result<Component, ComponentDecodeError> {
    decode_component_with_config(bytes, ComponentDecoderConfig::default())
}

/// Structurally decodes a component using explicit limits.
///
/// # Errors
///
/// Returns a structured error for a malformed or oversized component.
pub fn decode_component_with_config(
    bytes: &[u8],
    config: ComponentDecoderConfig,
) -> Result<Component, ComponentDecodeError> {
    if bytes.len() > config.max_component_bytes {
        return Err(ComponentDecodeError::new(
            0,
            ComponentDecodeErrorKind::ComponentTooLarge {
                size: bytes.len(),
                limit: config.max_component_bytes,
            },
        ));
    }
    let mut section_count = 0;
    decode_at(bytes, 0, 0, config, &mut section_count)
}

fn decode_at(
    bytes: &[u8],
    base_offset: usize,
    depth: u32,
    config: ComponentDecoderConfig,
    section_count: &mut usize,
) -> Result<Component, ComponentDecodeError> {
    if depth > config.max_nesting_depth {
        return Err(ComponentDecodeError::new(
            base_offset,
            ComponentDecodeErrorKind::NestingTooDeep {
                limit: config.max_nesting_depth,
            },
        ));
    }
    let mut reader = Reader::with_offset(bytes, base_offset);
    let magic = read_four(&mut reader)?;
    if magic != WASM_MAGIC {
        return Err(ComponentDecodeError::new(
            base_offset,
            ComponentDecodeErrorKind::InvalidMagic { actual: magic },
        ));
    }
    let version_offset = reader.offset();
    let version = read_four(&mut reader)?;
    if version != COMPONENT_VERSION {
        return Err(ComponentDecodeError::new(
            version_offset,
            ComponentDecodeErrorKind::UnsupportedVersion { actual: version },
        ));
    }
    let mut sections = Vec::new();
    while !reader.is_empty() {
        let offset = reader.offset();
        let raw_id = reader.read_u8().map_err(map_reader_error)?;
        let id = ComponentSectionId::from_byte(raw_id).ok_or_else(|| {
            ComponentDecodeError::new(
                offset,
                ComponentDecodeErrorKind::UnknownSection { id: raw_id },
            )
        })?;
        *section_count = section_count.checked_add(1).ok_or_else(|| {
            ComponentDecodeError::new(
                offset,
                ComponentDecodeErrorKind::TooManySections {
                    limit: config.max_sections,
                },
            )
        })?;
        if *section_count > config.max_sections {
            return Err(ComponentDecodeError::new(
                offset,
                ComponentDecodeErrorKind::TooManySections {
                    limit: config.max_sections,
                },
            ));
        }
        let size_offset = reader.offset();
        let size = usize::try_from(reader.read_u32().map_err(map_reader_error)?).map_err(|_| {
            ComponentDecodeError::new(size_offset, ComponentDecodeErrorKind::InvalidInteger)
        })?;
        if size > config.max_section_bytes {
            return Err(ComponentDecodeError::new(
                size_offset,
                ComponentDecodeErrorKind::SectionTooLarge {
                    size,
                    limit: config.max_section_bytes,
                },
            ));
        }
        let payload_offset = reader.offset();
        let payload = reader.read_exact(size).map_err(map_reader_error)?;
        let custom_name = (id == ComponentSectionId::Custom)
            .then(|| decode_custom_name(payload, payload_offset, config.max_name_bytes))
            .transpose()?;
        if id == ComponentSectionId::CoreModule {
            wasmd_binary::decode_module_with_config(payload, config.core).map_err(|error| {
                ComponentDecodeError::new(
                    payload_offset + error.offset(),
                    ComponentDecodeErrorKind::InvalidCoreModule {
                        message: error.to_string(),
                    },
                )
            })?;
        }
        let nested = if id == ComponentSectionId::Component {
            Some(Box::new(decode_at(
                payload,
                payload_offset,
                depth.saturating_add(1),
                config,
                section_count,
            )?))
        } else {
            None
        };
        sections.push(ComponentSection {
            id,
            offset,
            payload_offset,
            size,
            custom_name,
            nested,
        });
    }
    Ok(Component { sections })
}

fn decode_custom_name(
    payload: &[u8],
    payload_offset: usize,
    limit: usize,
) -> Result<String, ComponentDecodeError> {
    let mut reader = Reader::with_offset(payload, payload_offset);
    let size_offset = reader.offset();
    let size = usize::try_from(reader.read_u32().map_err(map_reader_error)?).map_err(|_| {
        ComponentDecodeError::new(size_offset, ComponentDecodeErrorKind::InvalidInteger)
    })?;
    if size > limit {
        return Err(ComponentDecodeError::new(
            size_offset,
            ComponentDecodeErrorKind::NameTooLong { size, limit },
        ));
    }
    let name_offset = reader.offset();
    let bytes = reader.read_exact(size).map_err(map_reader_error)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| ComponentDecodeError::new(name_offset, ComponentDecodeErrorKind::InvalidUtf8))
}

fn read_four(reader: &mut Reader<'_>) -> Result<[u8; 4], ComponentDecodeError> {
    let bytes = reader.read_exact(4).map_err(map_reader_error)?;
    Ok([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[allow(clippy::needless_pass_by_value)]
fn map_reader_error(error: wasmd_binary::DecodeError) -> ComponentDecodeError {
    let kind = if matches!(
        error.kind(),
        wasmd_binary::DecodeErrorKind::UnexpectedEnd { .. }
    ) {
        ComponentDecodeErrorKind::UnexpectedEnd
    } else {
        ComponentDecodeErrorKind::InvalidInteger
    };
    ComponentDecodeError::new(error.offset(), kind)
}

#[cfg(test)]
mod tests {
    use super::{
        ComponentDecodeErrorKind, ComponentDecoderConfig, decode_component,
        decode_component_with_config, is_component_binary,
    };
    use wasmd_component_types::ComponentSectionId;

    #[test]
    fn decodes_empty_custom_embedded_core_and_nested_components() {
        for source in [
            "(component)",
            "(component (@custom \"hello\" \"payload\"))",
            "(component (core module (func (export \"answer\") (result i32) i32.const 42)))",
            "(component (component))",
        ] {
            let bytes = wasmd_text::encode(source).unwrap();
            assert!(is_component_binary(&bytes));
            let component = decode_component(&bytes).unwrap();
            if source.contains("core module") {
                assert_eq!(component.section_count(ComponentSectionId::CoreModule), 1);
            }
            if source == "(component (component))" {
                assert_eq!(component.nested_component_count(), 1);
            }
        }
    }

    #[test]
    fn rejects_bad_headers_sections_lengths_names_core_and_nesting() {
        for bytes in [
            &b""[..],
            &b"\0asm\x01\0\0\0"[..],
            &b"\0asm\x0d\0\x01\0\x0d\0"[..],
            &b"\0asm\x0d\0\x01\0\0\x03\x05ab"[..],
            &b"\0asm\x0d\0\x01\0\0\x03\x02\xff\xfe"[..],
            &b"\0asm\x0d\0\x01\0\x01\x08\0asm\x01\0\0\x01"[..],
        ] {
            assert!(decode_component(bytes).is_err(), "{bytes:02x?}");
        }
        let nested = wasmd_text::encode("(component (component))").unwrap();
        let error = decode_component_with_config(
            &nested,
            ComponentDecoderConfig {
                max_nesting_depth: 0,
                ..ComponentDecoderConfig::default()
            },
        )
        .unwrap_err();
        assert!(matches!(
            error.kind(),
            ComponentDecodeErrorKind::NestingTooDeep { .. }
        ));
    }
}
