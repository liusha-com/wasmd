//! Compact, flat interpreter bytecode lowered from validated structured instructions.

use wasmd_types::{BlockType, CatchClause, Function, Instruction, LocalDeclaration, SubType};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum ControlKind {
    Block,
    Loop,
    If,
    TryTable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CodeRange {
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ControlMetadata {
    pub kind: ControlKind,
    pub parameters: u32,
    pub results: u32,
    pub primary: CodeRange,
    pub alternate: CodeRange,
    pub catches: Box<[CatchClause]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum Opcode {
    Instruction,
    Control,
}

/// An eight-byte dispatch cell. Variable-sized immediates live in immutable side tables.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Bytecode {
    opcode: Opcode,
    operand: u32,
}

impl Bytecode {
    pub const fn opcode(self) -> Opcode {
        self.opcode
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CompiledFunction {
    pub defined_index: usize,
    pub function_index: usize,
    pub locals: Box<[LocalDeclaration]>,
    pub code: Box<[Bytecode]>,
    pub instructions: Box<[Instruction]>,
    pub controls: Box<[ControlMetadata]>,
}

impl CompiledFunction {
    pub fn lower(function: &Function, types: &[SubType]) -> Result<Self, &'static str> {
        let mut lowerer = Lowerer {
            types,
            ..Lowerer::default()
        };
        lowerer.sequence(&function.body)?;
        Ok(Self {
            defined_index: 0,
            function_index: 0,
            locals: function.locals.clone().into_boxed_slice(),
            code: lowerer.code.into_boxed_slice(),
            instructions: lowerer.instructions.into_boxed_slice(),
            controls: lowerer.controls.into_boxed_slice(),
        })
    }

    pub fn instruction(&self, cell: Bytecode) -> &Instruction {
        &self.instructions[cell.operand as usize]
    }

    pub fn control(&self, cell: Bytecode) -> &ControlMetadata {
        &self.controls[cell.operand as usize]
    }
}

#[derive(Default)]
struct Lowerer<'a> {
    types: &'a [SubType],
    code: Vec<Bytecode>,
    instructions: Vec<Instruction>,
    controls: Vec<ControlMetadata>,
}

impl Lowerer<'_> {
    fn offset(length: usize) -> Result<u32, &'static str> {
        u32::try_from(length).map_err(|_| "compact bytecode exceeds the u32 instruction limit")
    }

    fn sequence(&mut self, sequence: &[Instruction]) -> Result<(), &'static str> {
        for instruction in sequence {
            match instruction {
                Instruction::Block(block_type, body) => {
                    self.control(ControlKind::Block, *block_type, body, &[], &[])?;
                }
                Instruction::Loop(block_type, body) => {
                    self.control(ControlKind::Loop, *block_type, body, &[], &[])?;
                }
                Instruction::If {
                    block_type,
                    then_instructions,
                    else_instructions,
                } => {
                    self.control(
                        ControlKind::If,
                        *block_type,
                        then_instructions,
                        else_instructions,
                        &[],
                    )?;
                }
                Instruction::TryTable {
                    block_type,
                    catches,
                    body,
                } => {
                    self.control(ControlKind::TryTable, *block_type, body, &[], catches)?;
                }
                instruction => {
                    let operand = self.push_instruction(instruction.clone())?;
                    self.code.push(Bytecode {
                        opcode: Opcode::Instruction,
                        operand,
                    });
                }
            }
        }
        Ok(())
    }

    fn control(
        &mut self,
        kind: ControlKind,
        block_type: BlockType,
        primary: &[Instruction],
        alternate: &[Instruction],
        catches: &[CatchClause],
    ) -> Result<(), &'static str> {
        let control = Self::offset(self.controls.len())?;
        let (parameters, results) = self.block_arity(block_type)?;
        self.controls.push(ControlMetadata {
            kind,
            parameters,
            results,
            primary: CodeRange { start: 0, end: 0 },
            alternate: CodeRange { start: 0, end: 0 },
            catches: Box::new([]),
        });
        let cell = self.code.len();
        self.code.push(Bytecode {
            opcode: Opcode::Control,
            operand: control,
        });
        let primary_start = Self::offset(self.code.len())?;
        self.sequence(primary)?;
        let primary_end = Self::offset(self.code.len())?;
        let alternate_start = Self::offset(self.code.len())?;
        self.sequence(alternate)?;
        let alternate_end = Self::offset(self.code.len())?;
        self.controls[control as usize] = ControlMetadata {
            kind,
            parameters,
            results,
            primary: CodeRange {
                start: primary_start,
                end: primary_end,
            },
            alternate: CodeRange {
                start: alternate_start,
                end: alternate_end,
            },
            catches: catches.to_vec().into_boxed_slice(),
        };
        debug_assert_eq!(self.code[cell].operand, control);
        Ok(())
    }

    fn push_instruction(&mut self, instruction: Instruction) -> Result<u32, &'static str> {
        let index = self.instructions.len();
        self.instructions.push(instruction);
        Self::offset(index)
    }

    fn block_arity(&self, block_type: BlockType) -> Result<(u32, u32), &'static str> {
        match block_type {
            BlockType::Empty => Ok((0, 0)),
            BlockType::Value(_) => Ok((0, 1)),
            BlockType::Type(index) => {
                let signature = self
                    .types
                    .get(
                        usize::try_from(index.as_u32())
                            .map_err(|_| "block type index does not fit the host")?,
                    )
                    .and_then(SubType::as_function)
                    .ok_or("validated compact bytecode block type is missing")?;
                Ok((
                    Self::offset(signature.parameters.len())?,
                    Self::offset(signature.results.len())?,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmd_types::SimpleOpcode;

    #[test]
    fn lowering_flattens_control_and_precomputes_arm_ranges() {
        let function = Function {
            type_index: 0_u32.into(),
            locals: Vec::new(),
            body: vec![
                Instruction::I32Constant(1),
                Instruction::If {
                    block_type: BlockType::Empty,
                    then_instructions: vec![Instruction::I32Constant(2)],
                    else_instructions: vec![Instruction::I32Constant(3)],
                },
                Instruction::Simple(SimpleOpcode::new(0x1a).unwrap()),
            ],
        };
        let compiled = CompiledFunction::lower(&function, &[]).unwrap();
        assert_eq!(compiled.code.len(), 5);
        assert_eq!(compiled.instructions.len(), 4);
        assert_eq!(compiled.controls.len(), 1);
        assert_eq!(compiled.code[1].opcode(), Opcode::Control);
        assert_eq!(compiled.controls[0].primary, CodeRange { start: 2, end: 3 });
        assert_eq!(
            compiled.controls[0].alternate,
            CodeRange { start: 3, end: 4 }
        );
        assert_eq!(std::mem::size_of::<Bytecode>(), 8);
    }
}
