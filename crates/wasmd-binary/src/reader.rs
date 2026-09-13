use crate::{DecodeError, DecodeErrorKind, IntegerEncoding};

/// A bounds-checked reader over a borrowed byte slice.
#[derive(Clone, Debug)]
pub struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
    base_offset: usize,
}

impl<'a> Reader<'a> {
    /// Creates a reader whose first byte has absolute offset zero.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self::with_offset(bytes, 0)
    }

    /// Creates a reader with an explicit absolute base offset.
    #[must_use]
    pub const fn with_offset(bytes: &'a [u8], base_offset: usize) -> Self {
        Self {
            bytes,
            position: 0,
            base_offset,
        }
    }

    /// Returns the current absolute input offset.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.base_offset + self.position
    }

    /// Returns the unread byte count.
    #[must_use]
    pub const fn remaining(&self) -> usize {
        self.bytes.len() - self.position
    }

    /// Returns whether all bytes have been consumed.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// Reads one byte.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::UnexpectedEnd`] when no byte remains.
    pub fn read_u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.read_exact(1)?[0])
    }

    /// Returns the next byte without consuming it.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::UnexpectedEnd`] when no byte remains.
    pub fn peek_u8(&self) -> Result<u8, DecodeError> {
        self.bytes.get(self.position).copied().ok_or_else(|| {
            DecodeError::new(
                self.offset(),
                DecodeErrorKind::UnexpectedEnd {
                    requested: 1,
                    remaining: 0,
                },
            )
        })
    }

    /// Reads exactly `length` bytes or returns an error without advancing.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::UnexpectedEnd`] when fewer than `length`
    /// bytes remain.
    pub fn read_exact(&mut self, length: usize) -> Result<&'a [u8], DecodeError> {
        let remaining = self.remaining();
        if length > remaining {
            return Err(DecodeError::new(
                self.offset(),
                DecodeErrorKind::UnexpectedEnd {
                    requested: length,
                    remaining,
                },
            ));
        }

        let start = self.position;
        self.position += length;
        Ok(&self.bytes[start..self.position])
    }

    /// Creates a length-limited child reader and advances past its bytes.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::UnexpectedEnd`] when fewer than `length`
    /// bytes remain.
    pub fn read_sub_reader(&mut self, length: usize) -> Result<Self, DecodeError> {
        let offset = self.offset();
        let bytes = self.read_exact(length)?;
        Ok(Self::with_offset(bytes, offset))
    }

    /// Reads a WebAssembly `u32` LEB128 integer.
    ///
    /// # Errors
    ///
    /// Returns a structured error for truncated, overlong, or out-of-range
    /// encodings.
    pub fn read_u32(&mut self) -> Result<u32, DecodeError> {
        let offset = self.offset();
        let value = self.read_unsigned(32)?;
        u32::try_from(value).map_err(|_| {
            DecodeError::new(
                offset,
                DecodeErrorKind::InvalidInteger {
                    bits: 32,
                    encoding: IntegerEncoding::Unsigned,
                },
            )
        })
    }

    /// Reads a WebAssembly `u64` LEB128 integer.
    ///
    /// # Errors
    ///
    /// Returns a structured error for truncated, overlong, or out-of-range
    /// encodings.
    pub fn read_u64(&mut self) -> Result<u64, DecodeError> {
        self.read_unsigned(64)
    }

    /// Reads a WebAssembly `i32` LEB128 integer.
    ///
    /// # Errors
    ///
    /// Returns a structured error for truncated, overlong, or incorrectly
    /// sign-extended encodings.
    pub fn read_i32(&mut self) -> Result<i32, DecodeError> {
        let offset = self.offset();
        let value = self.read_signed(32)?;
        i32::try_from(value).map_err(|_| {
            DecodeError::new(
                offset,
                DecodeErrorKind::InvalidInteger {
                    bits: 32,
                    encoding: IntegerEncoding::Signed,
                },
            )
        })
    }

    /// Reads a WebAssembly `i64` LEB128 integer.
    ///
    /// # Errors
    ///
    /// Returns a structured error for truncated, overlong, or incorrectly
    /// sign-extended encodings.
    pub fn read_i64(&mut self) -> Result<i64, DecodeError> {
        self.read_signed(64)
    }

    /// Reads the signed 33-bit LEB128 representation used by heap and block types.
    ///
    /// # Errors
    ///
    /// Returns a structured error for truncated, overlong, or incorrectly
    /// sign-extended encodings.
    pub fn read_s33(&mut self) -> Result<i64, DecodeError> {
        self.read_signed(33)
    }

    /// Reads four bytes in little-endian order without numeric LEB128 decoding.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::UnexpectedEnd`] when fewer than four bytes
    /// remain.
    pub fn read_u32_le(&mut self) -> Result<u32, DecodeError> {
        let bytes = self.read_exact(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Reads eight bytes in little-endian order without numeric LEB128 decoding.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::UnexpectedEnd`] when fewer than eight bytes
    /// remain.
    pub fn read_u64_le(&mut self) -> Result<u64, DecodeError> {
        let bytes = self.read_exact(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn read_unsigned(&mut self, bits: u8) -> Result<u64, DecodeError> {
        let start = self.offset();
        let max_bytes = usize::from(bits).div_ceil(7);
        let mut result = 0_u64;

        for index in 0..max_bytes {
            let byte = self.read_u8()?;
            let payload = byte & 0x7f;
            let shift = index * 7;
            let used_bits = usize::from(bits).saturating_sub(shift).min(7);

            if used_bits < 7 && (payload >> used_bits) != 0 {
                return Err(DecodeError::new(
                    start,
                    DecodeErrorKind::InvalidInteger {
                        bits,
                        encoding: IntegerEncoding::Unsigned,
                    },
                ));
            }

            result |= u64::from(payload) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
        }

        Err(DecodeError::new(
            start,
            DecodeErrorKind::IntegerTooLong {
                bits,
                encoding: IntegerEncoding::Unsigned,
            },
        ))
    }

    fn read_signed(&mut self, bits: u8) -> Result<i64, DecodeError> {
        let start = self.offset();
        let max_bytes = usize::from(bits).div_ceil(7);
        let mut result = 0_u64;

        for index in 0..max_bytes {
            let byte = self.read_u8()?;
            let payload = byte & 0x7f;
            let shift = index * 7;
            let used_bits = usize::from(bits).saturating_sub(shift).min(7);
            let value_mask = (1_u8 << used_bits) - 1;
            let sign_bit = 1_u8 << (used_bits - 1);

            if used_bits < 7 {
                let unused = payload & !value_mask;
                let expected = if payload & sign_bit == 0 {
                    0
                } else {
                    0x7f & !value_mask
                };
                if unused != expected {
                    return Err(DecodeError::new(
                        start,
                        DecodeErrorKind::InvalidInteger {
                            bits,
                            encoding: IntegerEncoding::Signed,
                        },
                    ));
                }
            }

            let significant = payload & value_mask;
            result |= u64::from(significant) << shift;
            if byte & 0x80 == 0 {
                let consumed_bits = shift + used_bits;
                if significant & sign_bit != 0 && consumed_bits < 64 {
                    result |= u64::MAX << consumed_bits;
                }
                return Ok(i64::from_ne_bytes(result.to_ne_bytes()));
            }
        }

        Err(DecodeError::new(
            start,
            DecodeErrorKind::IntegerTooLong {
                bits,
                encoding: IntegerEncoding::Signed,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::Reader;
    use crate::{DecodeErrorKind, IntegerEncoding};

    #[test]
    fn exact_read_does_not_advance_after_failure() {
        let mut reader = Reader::with_offset(&[1, 2], 10);
        let error = reader.read_exact(3).unwrap_err();
        assert_eq!(error.offset(), 10);
        assert_eq!(reader.offset(), 10);
        assert_eq!(reader.read_exact(2).unwrap(), &[1, 2]);
    }

    #[test]
    fn child_reader_preserves_absolute_offsets() {
        let mut reader = Reader::with_offset(&[1, 2, 3], 7);
        assert_eq!(reader.read_u8().unwrap(), 1);
        let child = reader.read_sub_reader(2).unwrap();
        assert_eq!(child.offset(), 8);
        assert!(reader.is_empty());
    }

    #[test]
    fn unsigned_leb128_accepts_spec_permitted_padding() {
        let mut reader = Reader::new(&[0xe5, 0x8e, 0x26]);
        assert_eq!(reader.read_u32().unwrap(), 624_485);

        let mut padded_zero = Reader::new(&[0x80, 0x00]);
        assert_eq!(padded_zero.read_u32().unwrap(), 0);
    }

    #[test]
    fn unsigned_leb128_rejects_bits_beyond_width() {
        let mut reader = Reader::new(&[0xff, 0xff, 0xff, 0xff, 0x10]);
        let error = reader.read_u32().unwrap_err();
        assert_eq!(
            error.kind(),
            &DecodeErrorKind::InvalidInteger {
                bits: 32,
                encoding: IntegerEncoding::Unsigned,
            }
        );
    }

    #[test]
    fn signed_leb128_decodes_positive_and_negative_values() {
        let mut negative = Reader::new(&[0x7e]);
        assert_eq!(negative.read_i32().unwrap(), -2);

        let mut positive = Reader::new(&[0xc0, 0x00]);
        assert_eq!(positive.read_i32().unwrap(), 64);

        let mut minimum = Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x78]);
        assert_eq!(minimum.read_i32().unwrap(), i32::MIN);
    }

    #[test]
    fn signed_leb128_rejects_invalid_sign_extension() {
        let mut reader = Reader::new(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
        let error = reader.read_i32().unwrap_err();
        assert_eq!(
            error.kind(),
            &DecodeErrorKind::InvalidInteger {
                bits: 32,
                encoding: IntegerEncoding::Signed,
            }
        );
    }

    #[test]
    fn continuation_after_maximum_length_is_rejected() {
        let mut reader = Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x80]);
        let error = reader.read_u32().unwrap_err();
        assert!(matches!(
            error.kind(),
            DecodeErrorKind::IntegerTooLong { bits: 32, .. }
        ));
    }
}
