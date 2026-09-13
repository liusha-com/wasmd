//! Core WebAssembly text-format parsing for `Wasmd`.

#![forbid(unsafe_code)]

use core::fmt;
use wasmd_types::Module;
use wast::Wat;
use wast::parser::{self, ParseBuffer};

/// The stage at which text processing failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextErrorKind {
    /// Tokenization, grammar, abbreviation expansion, or name resolution failed.
    Parse,
    /// The expanded module could not be encoded as Core binary format.
    Encode,
    /// `Wasmd` rejected the resulting binary envelope or instruction encoding.
    Decode,
}

/// A source-oriented WAT processing error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextError {
    kind: TextErrorKind,
    message: String,
}

impl TextError {
    /// Returns the failed pipeline stage.
    #[must_use]
    pub const fn kind(&self) -> TextErrorKind {
        self.kind
    }

    /// Returns the diagnostic text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for TextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "WAT {:?} error: {}", self.kind, self.message)
    }
}

impl std::error::Error for TextError {}

/// Expands and encodes a textual Core module or component into Wasm bytes.
///
/// This handles comments, identifiers, folded instructions, inline
/// imports/exports, type uses, abbreviations, and exact numeric literals.
///
/// # Errors
///
/// Returns a structured error for invalid WebAssembly text.
pub fn encode(source: &str) -> Result<Vec<u8>, TextError> {
    let mut lexer = wast::lexer::Lexer::new(source);
    lexer.allow_confusing_unicode(true);
    let buffer = ParseBuffer::new_with_lexer(lexer).map_err(|error| TextError {
        kind: TextErrorKind::Parse,
        message: error.to_string(),
    })?;
    let mut wat = parser::parse::<Wat<'_>>(&buffer).map_err(|error| TextError {
        kind: TextErrorKind::Parse,
        message: error.to_string(),
    })?;
    wat.encode().map_err(|error| TextError {
        kind: TextErrorKind::Encode,
        message: error.to_string(),
    })
}

/// Parses a textual Core module into `Wasmd`'s owned syntax tree.
///
/// # Errors
///
/// Returns a text or binary decoding error.
pub fn parse_module(source: &str) -> Result<Module, TextError> {
    let bytes = encode(source)?;
    wasmd_binary::decode_module(&bytes).map_err(|error| TextError {
        kind: TextErrorKind::Decode,
        message: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::{encode, parse_module};

    #[test]
    fn expands_names_folded_instructions_and_numeric_literals() {
        let source = r#"(module
            (func $add (export "add") (param $x i32) (result i32)
                (i32.add (local.get $x) (i32.const 0x2a)))
        )"#;
        let bytes = encode(source).unwrap();
        assert_eq!(&bytes[..8], b"\0asm\x01\0\0\0");
        let module = parse_module(source).unwrap();
        assert_eq!(module.functions.len(), 1);
        assert_eq!(module.exports[0].name, "add");
    }

    #[test]
    fn rejects_bad_text_without_panicking() {
        assert!(parse_module("(module (func unknown))").is_err());
    }
}
