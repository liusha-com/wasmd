//! Core §6.4 accepts a list of supertypes. The one-supertype restriction
//! belongs to validation, whereas wast 254 represents only one parent.
//! Retry failed parses with the list grammar, and serialize those lists
//! into the type section without changing the type index space.

use super::{TextError, TextErrorKind, encode_wat};
use std::collections::HashMap;
use wasmd_binary::{ModuleDecoder, SectionId};
use wast::core::{Module, ModuleField, ModuleKind, Rec, Type, TypeDef};
use wast::lexer::Lexer;
use wast::parser::{self, Parse, ParseBuffer, Parser};
use wast::token::{Id, Index, Span};
use wast::{Wat, kw};

type Parents = HashMap<usize, Vec<u32>>;

struct WithParents<'a>(Wat<'a>, Parents);

pub(super) fn encode(lexer: &Lexer<'_>) -> Option<Result<Vec<u8>, TextError>> {
    let buffer = ParseBuffer::new_with_lexer(lexer.clone()).ok()?;
    let module = parser::parse::<WithParents<'_>>(&buffer).ok()?;
    (!module.1.is_empty()).then(|| module.encode())
}

/// Parses one parenthesized Core module with multiple supertypes in a script.
///
/// # Errors
///
/// Returns an error if the module has no such declaration or cannot be encoded.
pub fn parse_wast_module(parser: Parser<'_>) -> parser::Result<Vec<u8>> {
    if !parser.peek2::<kw::module>()? {
        return Err(parser.error("expected a module"));
    }
    let module = parser.parse::<WithParents<'_>>()?;
    if module.1.is_empty() {
        return Err(parser.error("expected a subtype with multiple supertypes"));
    }
    module.encode().map_err(|error| parser.error(error))
}

#[derive(Default)]
struct Types<'a> {
    count: usize,
    names: HashMap<Id<'a>, u32>,
    lists: HashMap<usize, Vec<Index<'a>>>,
}

impl<'a> Parse<'a> for WithParents<'a> {
    fn parse(parser: Parser<'a>) -> parser::Result<Self> {
        let _annotations = [
            "custom",
            "producers",
            "name",
            "dylink.0",
            "metadata.code.branch_hint",
        ]
        .map(|name| parser.register_annotation(name));
        if parser.peek2::<kw::module>()? {
            parser.parens(|p| Self::module(p, true))
        } else {
            Self::module(parser, false)
        }
    }
}

impl<'a> WithParents<'a> {
    fn encode(mut self) -> Result<Vec<u8>, TextError> {
        let bytes = encode_wat(&mut self.0)?;
        restore_lists(&bytes, &self.1).ok_or_else(|| TextError {
            kind: TextErrorKind::Encode,
            message: "cannot encode supertype lists".into(),
        })
    }

    fn module(parser: Parser<'a>, wrapped: bool) -> parser::Result<Self> {
        let (span, id, name) = if wrapped {
            (
                parser.parse::<kw::module>()?.0,
                parser.parse()?,
                parser.parse()?,
            )
        } else {
            (Span::from_offset(0), None, None)
        };
        let mut types = Types::default();
        let mut fields = Vec::new();
        while !parser.is_empty() {
            fields.push(parser.parens(|p| {
                if p.peek::<kw::r#type>()? {
                    return types.declaration(p).map(ModuleField::Type);
                }
                if p.peek::<kw::rec>()? {
                    let span = p.parse::<kw::rec>()?.0;
                    let mut group = Vec::new();
                    while !p.is_empty() {
                        group.push(p.parens(|p| types.declaration(p))?);
                    }
                    return Ok(ModuleField::Rec(Rec { span, types: group }));
                }
                p.parse()
            })?);
        }
        let mut parents = Parents::new();
        for (index, list) in types.lists {
            let mut indices = Vec::with_capacity(list.len());
            for parent in list {
                indices.push(match parent {
                    Index::Num(n, _) => n,
                    Index::Id(id) => *types
                        .names
                        .get(&id)
                        .ok_or_else(|| parser.error_at(id.span(), "unknown supertype"))?,
                });
            }
            parents.insert(index, indices);
        }
        let module = Module {
            span,
            id,
            name,
            kind: ModuleKind::Text(fields),
        };
        Ok(Self(Wat::Module(module), parents))
    }
}

impl<'a> Types<'a> {
    fn declaration(&mut self, parser: Parser<'a>) -> parser::Result<Type<'a>> {
        let span = parser.parse::<kw::r#type>()?.0;
        let id = parser.parse()?;
        let name = parser.parse()?;
        if let Some(id) = id {
            self.names.insert(
                id,
                u32::try_from(self.count).map_err(|_| parser.error("too many types"))?,
            );
        }
        let def = parser.parens(|p| {
            if !p.peek::<kw::sub>()? {
                return p.parse();
            }
            p.parse::<kw::sub>()?;
            let is_final = p.parse::<Option<kw::r#final>>()?.is_some();
            let mut parents = Vec::new();
            while p.peek::<Index<'_>>()? {
                parents.push(p.parse::<Index<'_>>()?);
            }
            let mut def: TypeDef<'_> = p.parens(Parser::parse)?;
            if def.final_type.is_some() {
                return Err(p.error("nested subtype"));
            }
            def.final_type = Some(is_final);
            def.parent = if parents.len() > 1 {
                self.lists.insert(self.count, parents);
                // A one-element vector containing zero has a fixed encoding.
                Some(Index::Num(0, span))
            } else {
                parents.pop()
            };
            Ok(def)
        })?;
        self.count += 1;
        Ok(Type {
            span,
            id,
            name,
            def,
        })
    }
}

fn restore_lists(bytes: &[u8], parents: &Parents) -> Option<Vec<u8>> {
    let mut module = ModuleDecoder::new(bytes).ok()?;
    let section = loop {
        let section = module.next_section().ok()??;
        if section.id == SectionId::Type {
            break section;
        }
    };
    let types =
        wasmparser::TypeSectionReader::new(wasmparser::BinaryReader::new(section.payload, 0))
            .ok()?;
    let mut payload = Vec::new();
    let mut pos = 0;
    let mut index = 0;
    let mut replaced = 0;
    for group in types {
        for (offset, _) in group.ok()?.into_types_and_offsets() {
            if let Some(list) = parents.get(&index) {
                if !matches!(
                    section.payload.get(offset..offset + 3)?,
                    [0x4f | 0x50, 1, 0]
                ) {
                    return None;
                }
                payload.extend_from_slice(&section.payload[pos..=offset]);
                write_u32(&mut payload, u32::try_from(list.len()).ok()?);
                for &parent in list {
                    write_u32(&mut payload, parent);
                }
                pos = offset + 3;
                replaced += 1;
            }
            index += 1;
        }
    }
    if replaced != parents.len() {
        return None;
    }
    payload.extend_from_slice(&section.payload[pos..]);
    let mut output = bytes[..=section.offset].to_vec();
    write_u32(&mut output, u32::try_from(payload.len()).ok()?);
    output.extend_from_slice(&payload);
    output.extend_from_slice(&bytes[section.payload_offset + section.payload.len()..]);
    Some(output)
}

fn write_u32(bytes: &mut Vec<u8>, mut value: u32) {
    while value >= 128 {
        bytes.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    bytes.push(value.to_le_bytes()[0]);
}
