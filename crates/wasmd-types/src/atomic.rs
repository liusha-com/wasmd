//! Checked descriptors for the 63 non-waiting atomic memory opcodes.
use crate::{NumberType, ValueType};

/// The operation performed within one atomic memory transaction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AtomicOperation {
    /// Read and zero-extend.
    Load,
    /// Truncate and write, without a result.
    Store,
    /// Wrapping addition.
    Add,
    /// Wrapping subtraction.
    Sub,
    /// Bitwise AND.
    And,
    /// Bitwise OR.
    Or,
    /// Bitwise XOR.
    Xor,
    /// Unconditional exchange.
    Exchange,
    /// Compare truncated expected value and conditionally exchange.
    CompareExchange,
}

/// A validated `0xfe` memory subopcode in `0x10..=0x4e`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AtomicOpcode(u8);

impl AtomicOpcode {
    /// Rejects unknown, fence and waiting subopcodes.
    #[must_use]
    pub fn new(opcode: u32) -> Option<Self> {
        let byte = u8::try_from(opcode).ok()?;
        if (0x10..=0x4e).contains(&byte) {
            Some(Self(byte))
        } else {
            None
        }
    }

    /// Returns the binary subopcode.
    #[must_use]
    pub const fn byte(self) -> u8 {
        self.0
    }

    /// Returns the number of accessed bytes, not the result width.
    #[must_use]
    pub const fn width(self) -> u32 {
        match (self.0 - 0x10) % 7 {
            0 | 6 => 4,
            1 => 8,
            2 | 4 => 1,
            _ => 2,
        }
    }

    /// Returns the integer operand/result type.
    #[must_use]
    pub const fn value_type(self) -> ValueType {
        ValueType::Number(match (self.0 - 0x10) % 7 {
            0 | 2 | 3 => NumberType::I32,
            _ => NumberType::I64,
        })
    }

    /// Returns the atomic transaction kind.
    #[must_use]
    pub const fn operation(self) -> AtomicOperation {
        match (self.0 - 0x10) / 7 {
            0 => AtomicOperation::Load,
            1 => AtomicOperation::Store,
            2 => AtomicOperation::Add,
            3 => AtomicOperation::Sub,
            4 => AtomicOperation::And,
            5 => AtomicOperation::Or,
            6 => AtomicOperation::Xor,
            7 => AtomicOperation::Exchange,
            _ => AtomicOperation::CompareExchange,
        }
    }
}
