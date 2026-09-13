use crate::{DecodeError, DecodeErrorKind, Reader, WASM_MAGIC, WASM_VERSION};
use wasmd_types::WasmFeatures;

/// Resource limits applied while decoding a module envelope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecoderConfig {
    /// WebAssembly Core proposals accepted by the decoder.
    pub features: WasmFeatures,
    /// Maximum payload length accepted for any one section.
    pub max_section_size: usize,
    /// Maximum number of entries in any encoded vector.
    pub max_vector_length: u32,
    /// Maximum UTF-8 byte length of a name.
    pub max_name_size: u32,
    /// Maximum byte length of one function body.
    pub max_function_body_size: u32,
    /// Maximum total locals declared by one function.
    pub max_locals: u32,
    /// Maximum structured-instruction nesting depth.
    pub max_nesting_depth: u32,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            features: WasmFeatures::CORE_3,
            max_section_size: 128 * 1024 * 1024,
            max_vector_length: 1_000_000,
            max_name_size: 1_048_576,
            max_function_body_size: 16 * 1024 * 1024,
            max_locals: 1_000_000,
            max_nesting_depth: 512,
        }
    }
}

/// A standard WebAssembly module section identifier.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum SectionId {
    /// A custom section; custom sections may appear anywhere and more than once.
    Custom = 0,
    /// Recursive type definitions.
    Type = 1,
    /// Imports.
    Import = 2,
    /// Function type indices.
    Function = 3,
    /// Tables.
    Table = 4,
    /// Linear memories.
    Memory = 5,
    /// Globals.
    Global = 6,
    /// Exports.
    Export = 7,
    /// Start function.
    Start = 8,
    /// Element segments.
    Element = 9,
    /// Function bodies.
    Code = 10,
    /// Data segments.
    Data = 11,
    /// Declared data-segment count.
    DataCount = 12,
    /// Exception tags.
    Tag = 13,
}

impl SectionId {
    const fn from_byte(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::Custom,
            1 => Self::Type,
            2 => Self::Import,
            3 => Self::Function,
            4 => Self::Table,
            5 => Self::Memory,
            6 => Self::Global,
            7 => Self::Export,
            8 => Self::Start,
            9 => Self::Element,
            10 => Self::Code,
            11 => Self::Data,
            12 => Self::DataCount,
            13 => Self::Tag,
            _ => return None,
        })
    }

    // Core 3.0 binary section order is semantic rather than numeric: the tag
    // section precedes globals and data-count precedes code.
    const fn rank(self) -> u8 {
        match self {
            Self::Custom => 0,
            Self::Type => 1,
            Self::Import => 2,
            Self::Function => 3,
            Self::Table => 4,
            Self::Memory => 5,
            Self::Tag => 6,
            Self::Global => 7,
            Self::Export => 8,
            Self::Start => 9,
            Self::Element => 10,
            Self::DataCount => 11,
            Self::Code => 12,
            Self::Data => 13,
        }
    }
}

/// A borrowed section payload with source locations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Section<'a> {
    /// Decoded section identifier.
    pub id: SectionId,
    /// Absolute offset of the section identifier byte.
    pub offset: usize,
    /// Absolute offset of the first payload byte.
    pub payload_offset: usize,
    /// Borrowed section payload, excluding id and encoded length.
    pub payload: &'a [u8],
}

/// A streaming, zero-copy decoder for a WebAssembly module envelope.
#[derive(Clone, Debug)]
pub struct ModuleDecoder<'a> {
    reader: Reader<'a>,
    config: DecoderConfig,
    seen_sections: u16,
    last_rank: u8,
}

impl<'a> ModuleDecoder<'a> {
    /// Validates the module header and constructs a decoder using default limits.
    ///
    /// # Errors
    ///
    /// Returns an error when the input is shorter than a header or has an
    /// invalid magic value or unsupported binary version.
    pub fn new(bytes: &'a [u8]) -> Result<Self, DecodeError> {
        Self::with_config(bytes, DecoderConfig::default())
    }

    /// Validates the module header and constructs a decoder with explicit limits.
    ///
    /// # Errors
    ///
    /// Returns an error when the input is shorter than a header or has an
    /// invalid magic value or unsupported binary version.
    pub fn with_config(bytes: &'a [u8], config: DecoderConfig) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let magic_offset = reader.offset();
        let magic = read_array_4(&mut reader)?;
        if magic != WASM_MAGIC {
            return Err(DecodeError::new(
                magic_offset,
                DecodeErrorKind::InvalidMagic { actual: magic },
            ));
        }

        let version_offset = reader.offset();
        let version = read_array_4(&mut reader)?;
        if version != WASM_VERSION {
            return Err(DecodeError::new(
                version_offset,
                DecodeErrorKind::UnsupportedVersion { actual: version },
            ));
        }

        Ok(Self {
            reader,
            config,
            seen_sections: 0,
            last_rank: 0,
        })
    }

    /// Returns the next section, or `None` after the complete module is consumed.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid section id, length, order, duplicate,
    /// configured size limit, or truncated payload.
    pub fn next_section(&mut self) -> Result<Option<Section<'a>>, DecodeError> {
        if self.reader.is_empty() {
            return Ok(None);
        }

        let offset = self.reader.offset();
        let raw_id = self.reader.read_u8()?;
        let id = SectionId::from_byte(raw_id).ok_or_else(|| {
            DecodeError::new(offset, DecodeErrorKind::UnknownSection { id: raw_id })
        })?;

        if id != SectionId::Custom {
            let bit = 1_u16 << raw_id;
            if self.seen_sections & bit != 0 {
                return Err(DecodeError::new(
                    offset,
                    DecodeErrorKind::DuplicateSection { id: raw_id },
                ));
            }
            let rank = id.rank();
            if rank < self.last_rank {
                return Err(DecodeError::new(
                    offset,
                    DecodeErrorKind::SectionOutOfOrder { id: raw_id },
                ));
            }
            self.seen_sections |= bit;
            self.last_rank = rank;
        }

        let size = u64::from(self.reader.read_u32()?);
        let configured_limit = u64::try_from(self.config.max_section_size).unwrap_or(u64::MAX);
        if size > configured_limit {
            return Err(DecodeError::new(
                offset,
                DecodeErrorKind::SectionTooLarge {
                    size,
                    limit: self.config.max_section_size,
                },
            ));
        }
        let size = usize::try_from(size).map_err(|_| {
            DecodeError::new(
                offset,
                DecodeErrorKind::SectionTooLarge {
                    size,
                    limit: self.config.max_section_size,
                },
            )
        })?;
        let payload_offset = self.reader.offset();
        let payload = self.reader.read_exact(size)?;

        Ok(Some(Section {
            id,
            offset,
            payload_offset,
            payload,
        }))
    }
}

fn read_array_4(reader: &mut Reader<'_>) -> Result<[u8; 4], DecodeError> {
    let bytes = reader.read_exact(4)?;
    Ok([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
    use super::{DecoderConfig, ModuleDecoder, SectionId};
    use crate::DecodeErrorKind;

    const HEADER: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0];

    #[test]
    fn accepts_an_empty_module() {
        let mut decoder = ModuleDecoder::new(&HEADER).unwrap();
        assert_eq!(decoder.next_section().unwrap(), None);
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut bad_magic = HEADER;
        bad_magic[0] = 1;
        assert!(matches!(
            ModuleDecoder::new(&bad_magic).unwrap_err().kind(),
            DecodeErrorKind::InvalidMagic { .. }
        ));

        let mut bad_version = HEADER;
        bad_version[4] = 2;
        assert!(matches!(
            ModuleDecoder::new(&bad_version).unwrap_err().kind(),
            DecodeErrorKind::UnsupportedVersion { .. }
        ));
    }

    #[test]
    fn yields_borrowed_payloads_and_offsets() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            0, 1, 0xaa, // custom section
            1, 2, 0xbb, 0xcc, // type section
        ];
        let mut decoder = ModuleDecoder::new(&bytes).unwrap();
        let custom = decoder.next_section().unwrap().unwrap();
        assert_eq!(custom.id, SectionId::Custom);
        assert_eq!(custom.offset, 8);
        assert_eq!(custom.payload_offset, 10);
        assert_eq!(custom.payload, &[0xaa]);

        let types = decoder.next_section().unwrap().unwrap();
        assert_eq!(types.id, SectionId::Type);
        assert_eq!(types.payload, &[0xbb, 0xcc]);
        assert_eq!(decoder.next_section().unwrap(), None);
    }

    #[test]
    fn custom_sections_do_not_affect_standard_ordering() {
        let bytes = [
            0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
            1, 0, // type
            0, 0, // custom
            13, 0, // tag
            6, 0, // global
            12, 0, // data count
            10, 0, // code
        ];
        let mut decoder = ModuleDecoder::new(&bytes).unwrap();
        while decoder.next_section().unwrap().is_some() {}
    }

    #[test]
    fn rejects_duplicate_and_out_of_order_sections() {
        let duplicate = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 0, 1, 0];
        let mut decoder = ModuleDecoder::new(&duplicate).unwrap();
        decoder.next_section().unwrap();
        assert!(matches!(
            decoder.next_section().unwrap_err().kind(),
            DecodeErrorKind::DuplicateSection { id: 1 }
        ));

        let out_of_order = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 10, 0, 1, 0];
        let mut decoder = ModuleDecoder::new(&out_of_order).unwrap();
        decoder.next_section().unwrap();
        assert!(matches!(
            decoder.next_section().unwrap_err().kind(),
            DecodeErrorKind::SectionOutOfOrder { id: 1 }
        ));
    }

    #[test]
    fn enforces_section_length_and_configured_limit() {
        let truncated = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 2, 0];
        let mut decoder = ModuleDecoder::new(&truncated).unwrap();
        assert!(matches!(
            decoder.next_section().unwrap_err().kind(),
            DecodeErrorKind::UnexpectedEnd { .. }
        ));

        let too_large = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 2, 0, 0];
        let config = DecoderConfig {
            max_section_size: 1,
            ..DecoderConfig::default()
        };
        let mut decoder = ModuleDecoder::with_config(&too_large, config).unwrap();
        assert!(matches!(
            decoder.next_section().unwrap_err().kind(),
            DecodeErrorKind::SectionTooLarge { size: 2, limit: 1 }
        ));
    }

    #[test]
    fn rejects_unknown_section_ids() {
        let bytes = [0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 14, 0];
        let mut decoder = ModuleDecoder::new(&bytes).unwrap();
        assert!(matches!(
            decoder.next_section().unwrap_err().kind(),
            DecodeErrorKind::UnknownSection { id: 14 }
        ));
    }
}
