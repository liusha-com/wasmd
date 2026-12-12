//! Core script assertions that must distinguish decoding, validation, linking and execution.
use super::{CaseResult, Runner};
use std::path::Path;
use wasmd_runtime::{InstantiationError, Trap};
use wast::parser::{self, Parse, Parser};
use wast::token::Span;
use wast::{WastDirective, WastExecute, kw};

// wast 254 models only one supertype. Retry the enclosing assertion with
// Core's list grammar, preserving the original spans and the validator input.
pub(super) struct ExtendedScript<'a>(Vec<Directive<'a>>);

enum Directive<'a> {
    Standard(WastDirective<'a>),
    Invalid(Span, Vec<u8>),
}

impl<'a> Parse<'a> for ExtendedScript<'a> {
    fn parse(parser: Parser<'a>) -> parser::Result<Self> {
        let _annotations = [
            "custom",
            "producers",
            "name",
            "dylink.0",
            "metadata.code.branch_hint",
        ]
        .map(|name| parser.register_annotation(name));
        let mut directives = Vec::new();
        while !parser.is_empty() {
            // Parser::parens restores the cursor on failure.
            let directive = match parser.parens(Parser::parse) {
                Ok(d) => Directive::Standard(d),
                Err(_) if parser.peek2::<kw::assert_invalid>()? => parser.parens(|p| {
                    let span = p.parse::<kw::assert_invalid>()?.0;
                    let bytes = wasmd_text::parse_wast_module(p)?;
                    p.parse::<&str>()?;
                    Ok(Directive::Invalid(span, bytes))
                })?,
                Err(e) => return Err(e),
            };
            directives.push(directive);
        }
        Ok(Self(directives))
    }
}

impl ExtendedScript<'_> {
    pub(super) fn run(self, runner: &mut Runner, path: &Path, source: &str) -> Vec<CaseResult> {
        self.0
            .into_iter()
            .map(|d| match d {
                Directive::Standard(d) => runner.case(path, source, d),
                Directive::Invalid(span, bytes) => CaseResult {
                    line: span.linecol_in(source).0 + 1,
                    directive: "assert_invalid",
                    failure: runner.assert_invalid(&bytes).err(),
                },
            })
            .collect()
    }
}

impl Runner {
    pub(super) fn assert_invalid(&self, bytes: &[u8]) -> Result<(), String> {
        let decoded =
            wasmd_binary::decode_module_with_config(bytes, self.engine.config().decoder_config())
                .map_err(|error| format!("invalid module was malformed: {error}"))?;
        wasmd_validation::validate_module_with_features(
            &decoded,
            self.engine.config().wasm_features(),
        )
        .map_or(Ok(()), |()| Err("module validated successfully".into()))
    }

    pub(super) fn assert_core_trap(
        &mut self,
        exec: WastExecute<'_>,
        expected: &str,
    ) -> Result<(), String> {
        let trap = if let WastExecute::Wat(mut wat) = exec {
            let bytes = wasmd_text::encode_wat(&mut wat).map_err(|e| e.to_string())?;
            let module = self.compile(&bytes)?;
            let plan = self
                .engine
                .preinstantiate(&module, &self.linker)
                .map_err(|e| e.to_string())?;
            match plan.instantiate(&mut self.store) {
                Err(InstantiationError::Trap(trap)) => trap,
                Err(e) => return Err(e.to_string()),
                Ok(_) => return Err("expected an instantiation trap".into()),
            }
        } else {
            self.execute_trap(exec)
                .ok_or("expected an execution trap")?
        };
        // The reference interpreter uses different names for some traps.
        let matches = match trap {
            Trap::Unreachable => expected == "unreachable",
            Trap::CastFailure => expected == "cast failure",
            Trap::NullReference => matches!(
                expected,
                "null reference"
                    | "null array reference"
                    | "null function reference"
                    | "null i31 reference"
                    | "null structure reference"
            ),
            Trap::UndefinedElement => {
                expected == "uninitialized element"
                    || expected
                        .strip_prefix("uninitialized element ")
                        .is_some_and(|n| n.parse::<u64>().is_ok())
            }
            Trap::TableOutOfBounds => {
                matches!(expected, "out of bounds table access" | "undefined element")
            }
            Trap::IntegerDivisionByZero
            | Trap::IntegerOverflow
            | Trap::InvalidConversionToInteger
            | Trap::MemoryOutOfBounds
            | Trap::ArrayOutOfBounds
            | Trap::IndirectCallTypeMismatch => trap.to_string() == expected,
            _ => false,
        };
        if matches {
            Ok(())
        } else {
            Err(format!("expected trap {expected:?}, got {trap}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{ExecutionBackend, FileReport, run_source};
    use std::path::Path;

    fn run(source: &str) -> FileReport {
        run_source(
            Path::new("core3.wast"),
            source,
            ExecutionBackend::Interpreter,
        )
        .unwrap()
        .0
    }

    #[test]
    fn multiple_supertypes_reach_validation_without_losing_script_state() {
        let report = run(
            r#"(module (func (export "answer") (result i32) i32.const 42))
            (assert_invalid (module
              (type $a (sub (struct))) (type $b (sub (struct)))
              (type (sub $a $b (struct)))) "multiple supertypes")
            (assert_return (invoke "answer") (i32.const 42))"#,
        );
        assert_eq!(report.passed(), 3, "{report:?}");
        assert_eq!(report.cases[1].line, 2);
    }

    #[test]
    fn incorrect_traps_and_wrong_failure_phases_fail_the_assertion() {
        let report = run(r#"(module (func (export "trap") unreachable))
            (assert_trap (invoke "missing") "unreachable")
            (assert_trap (invoke "trap") "integer divide by zero")
            (assert_trap (module (import "missing" "f" (func))) "unreachable")
            (assert_unlinkable (module (func unreachable) (start 0)) "unknown import")
            (assert_exhaustion (invoke "stack") "call stack exhausted")"#);
        assert_eq!(report.failed(), 5, "{report:?}");
    }

    #[test]
    fn relaxed_dot_handles_the_only_signed_pair_that_overflows_i16() {
        let report = run(r#"(module
            (func (export "dot") (result i32)
              i32.const -128 i8x16.splat i32.const -128 i8x16.splat
              i16x8.relaxed_dot_i8x16_i7x16_s i16x8.extract_lane_s 0)
            (func (export "add") (result i32)
              i32.const -128 i8x16.splat i32.const -128 i8x16.splat
              i32.const 1 i32x4.splat i32x4.relaxed_dot_i8x16_i7x16_add_s
              i32x4.extract_lane 0))
            (assert_return (invoke "dot") (i32.const -32768))
            (assert_return (invoke "add") (either (i32.const -65535) (i32.const 65537)))"#);
        assert_eq!(report.passed(), 3, "{report:?}");
    }
}
