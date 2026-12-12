//! Core WebAssembly text-format parsing for `Wasmd`.

#![forbid(unsafe_code)]

mod supertypes;

#[doc(hidden)]
pub use supertypes::parse_wast_module;

use core::fmt;
use wasmd_types::Module;
use wast::Wat;
use wast::core::{InnerTypeKind, ModuleField, ModuleKind, Rec, Type};
use wast::lexer::TokenKind;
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
    if source.contains("__") && source.contains(r"\u{") {
        check_unicode_escapes(&lexer)?;
    }
    let buffer = ParseBuffer::new_with_lexer(lexer.clone()).map_err(|error| TextError {
        kind: TextErrorKind::Parse,
        message: error.to_string(),
    })?;
    let mut wat = match parser::parse::<Wat<'_>>(&buffer) {
        Ok(wat) => wat,
        // Core §6.6.13 permits omitting the module wrapper even for zero
        // declarations. Only accept complete tokens, never a lexical error.
        Err(_)
            if lexer.iter(0).all(|token| {
                token.is_ok_and(|t| {
                    matches!(
                        t.kind,
                        TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment
                    )
                })
            }) =>
        {
            return Ok([wasmd_binary::WASM_MAGIC, wasmd_binary::WASM_VERSION].concat());
        }
        Err(error) => {
            if source.contains("sub") {
                if let Some(result) = supertypes::encode(&lexer) {
                    return result;
                }
            }
            return Err(TextError {
                kind: TextErrorKind::Parse,
                message: error.to_string(),
            });
        }
    };
    encode_wat(&mut wat)
}

// Core §6.3.3 uses hexnum inside Unicode escapes. wast already checks
// leading/trailing separators but permits adjacent ones in this production.
fn check_unicode_escapes(lexer: &wast::lexer::Lexer<'_>) -> Result<(), TextError> {
    for token in lexer.iter(0).map_while(Result::ok) {
        if !matches!(
            token.kind,
            TokenKind::String | TokenKind::Id | TokenKind::Annotation | TokenKind::Reserved
        ) {
            continue;
        }
        let mut bytes = token.src(lexer.input()).bytes();
        while let Some(b) = bytes.next() {
            if b == b'\\' && bytes.next() == Some(b'u') {
                let mut separator = false;
                for digit in bytes.by_ref().take_while(|&c| c != b'}') {
                    if separator && digit == b'_' {
                        return Err(TextError {
                            kind: TextErrorKind::Parse,
                            message: format!(
                                "adjacent separators in Unicode escape at byte offset {}",
                                token.offset
                            ),
                        });
                    }
                    separator = digit == b'_';
                }
            }
        }
    }
    Ok(())
}

/// Encodes a parsed WAT module, including modules embedded in WAST scripts.
///
/// # Errors
///
/// Returns an error for invalid declarations, names or abbreviations.
pub fn encode_wat(wat: &mut Wat<'_>) -> Result<Vec<u8>, TextError> {
    if let Wat::Module(module) = wat {
        if let ModuleKind::Text(fields) = &mut module.kind {
            *fields = std::mem::take(fields)
                .into_iter()
                .map(normalize_type)
                .collect();
        }
    }
    let bytes = wat.encode().map_err(|error| TextError {
        kind: TextErrorKind::Encode,
        message: error.to_string(),
    })?;
    // Encoding expands inline imports. Check the resulting declaration
    // sequence before the caller uses the section-ordered binary (§6.6.13).
    if let Wat::Module(module) = wat {
        if let ModuleKind::Text(fields) = &module.kind {
            check_declarations(fields)?;
        }
    }
    Ok(bytes)
}

// Core §6.4.15 permits implicit reuse of a singular final function type
// without a supertype. wast interns bare type fields but skips explicit rec
// groups, so choose equivalent singleton spellings before name resolution.
fn normalize_type(field: ModuleField<'_>) -> ModuleField<'_> {
    fn eligible(ty: &Type<'_>) -> bool {
        matches!(ty.def.kind, InnerTypeKind::Func(_))
            && ty.def.final_type != Some(false)
            && ty.def.parent.is_none()
            && !ty.def.shared
    }
    match field {
        ModuleField::Type(ty)
            if matches!(ty.def.kind, InnerTypeKind::Func(_)) && !eligible(&ty) =>
        {
            ModuleField::Rec(Rec {
                span: ty.span,
                types: vec![ty],
            })
        }
        ModuleField::Rec(mut group) if group.types.len() == 1 && eligible(&group.types[0]) => {
            ModuleField::Type(group.types.remove(0))
        }
        field => field,
    }
}

fn check_declarations(fields: &[ModuleField<'_>]) -> Result<(), TextError> {
    let mut tag = false;
    let mut start = false;
    for field in fields {
        let (span, message) = match field {
            ModuleField::Import(import) if tag => (import.span, "import after tag"),
            ModuleField::Start(index) if start => (index.span(), "multiple start declarations"),
            ModuleField::Tag(_) => {
                tag = true;
                continue;
            }
            ModuleField::Start(_) => {
                start = true;
                continue;
            }
            _ => continue,
        };
        return Err(TextError {
            kind: TextErrorKind::Parse,
            message: format!("{message} at byte offset {}", span.offset()),
        });
    }
    Ok(())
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

    #[test]
    fn empty_abbreviated_modules_are_valid() {
        let expected = encode("(module)").unwrap();
        for source in [
            "",
            " \t\r\n",
            ";; comment\r(; (; nested ;) ;)",
            "(@ignored (nested))",
        ] {
            assert_eq!(encode(source).unwrap(), expected);
        }
        for source in ["(;", ")", "(@ignored", "( @ignored)"] {
            assert!(encode(source).is_err(), "{source}");
        }
    }

    #[test]
    fn implicit_type_use_picks_the_first_singular_final_function() {
        let module = parse_module(
            "(module
                (type $base (sub (func)))
                (type $child (sub final $base (func)))
                (rec (type (func)) (type (func)))
                (rec (type $first (func)))
                (type (func))
                (func)
                (func (type $child)))",
        )
        .unwrap();
        assert_eq!(module.functions[0].type_index.as_u32(), 4);
        assert_eq!(module.functions[1].type_index.as_u32(), 1);
        assert_eq!(module.types.len(), 6);
    }

    #[test]
    fn implicit_type_use_appends_one_final_signature_if_necessary() {
        let module = parse_module("(module (type (sub (func))) (func) (func))").unwrap();
        assert_eq!(module.types.len(), 2);
        assert!(module.types[1].final_type);
        assert_eq!(module.functions[0].type_index.as_u32(), 1);
        assert_eq!(module.functions[1].type_index.as_u32(), 1);
    }

    #[test]
    fn module_declarations_respect_tag_order_and_start_uniqueness() {
        for source in [
            r#"(module (tag) (import "m" "f" (func)))"#,
            r#"(tag) (type (func)) (tag (import "m" "t"))"#,
            "(module (func) (start 0) (start 0))",
        ] {
            assert!(encode(source).is_err(), "{source}");
        }
        encode(r#"(module (tag (import "m" "t")) (import "m" "f" (func)) (tag) (start 0))"#)
            .unwrap();
    }

    #[test]
    fn unicode_escape_separators_appear_only_between_digits() {
        for source in [
            r#"(func (export "\u{1__F600}"))"#,
            r#"(func $"\u{4__1}")"#,
            r#"(@"\u{4__1}") (func)"#,
        ] {
            assert!(encode(source).is_err(), "{source}");
        }
        let module = parse_module(
            r#"
            ;; \u{1__F600}
            (func (export "\u{1_F600}") (export "\\u{1__F600}"))
        "#,
        )
        .unwrap();
        assert_eq!(module.exports[0].name, "😀");
        assert_eq!(module.exports[1].name, r"\u{1__F600}");
    }

    #[test]
    fn supertype_lists_reach_validation_with_their_indices_intact() {
        let module = parse_module(
            r#"
            (module
                (type $parent1 (sub (struct)))
                (type $parent2 (sub (struct)))
                (type $child (sub $parent1 $parent2 (struct)))
                (rec
                    (type (sub final 0x1 (@ignored) 0 $parent2 (array i32)))
                    (type (sub (func))))
                (func (export "f")))"#,
        )
        .unwrap();
        let parents = |n: usize| {
            module.types[n]
                .supertypes
                .iter()
                .map(|x| x.as_u32())
                .collect::<Vec<_>>()
        };
        assert_eq!(parents(2), [0, 1]);
        assert_eq!(parents(3), [1, 0, 1]);
        assert!(!module.types[2].final_type);
        assert!(module.types[3].final_type);
        assert_eq!(module.exports[0].name, "f");
        let abbreviated = parse_module("(type (sub 128 4294967295 (func)))").unwrap();
        assert_eq!(abbreviated.types[0].supertypes[1].as_u32(), u32::MAX);
        assert!(encode("(type (sub 0 $missing (func)))").is_err());
        assert!(encode("(type (sub 0 1 (sub (func))))").is_err());
    }
}
