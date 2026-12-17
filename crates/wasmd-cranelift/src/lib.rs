//! Optional native-code primitives for Wasmd's Cranelift backend.
//!
//! The crate accepts a small runtime-independent IR and lowers a bounded pure Wasm subset.
//! Resource semantics remain in the runtime adapter. Executable-memory invocation is
//! isolated in `call` and all other code denies unsafe operations.

#![deny(unsafe_code)]

mod call;
mod checkpointed;
mod signed_cache;
pub use call::NativeCacheTrust;
pub use signed_cache::{CacheSigningKey, compile_signed_module, load_signed_module};

use cranelift_codegen::ir::{AbiParam, Function, InstBuilder, Signature, types};
use cranelift_codegen::settings;
use cranelift_codegen::settings::Configurable;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use wasmd_types::{FunctionType, Instruction, NumberType, ValueType};

/// Cranelift compatibility version pinned by this backend.
pub const CRANELIFT_VERSION: &str = "0.116.1";
/// Stable execution-backend identifier reserved for Cranelift JIT/AOT.
pub const BACKEND_ID: u8 = 1;
/// Compatibility version for the native-code boundary and runtime adapter.
pub const BACKEND_VERSION: u32 = 3;

/// One instruction in the validated M19 native expression IR.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeOp {
    /// Pushes a zero-based i64 parameter.
    Parameter(u8),
    /// Pushes an i64 constant.
    Constant(i64),
    /// Pops two i64 values and pushes their wrapping sum.
    Add,
    /// Pops two i64 values and pushes their wrapping difference.
    Subtract,
    /// Pops two i64 values and pushes their wrapping product.
    Multiply,
}

/// A single-result, side-effect-free native function.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeFunction {
    /// Linker-safe function name.
    pub name: String,
    /// Number of i64 parameters, from zero through four.
    pub parameters: u8,
    /// Validated stack-machine expression producing one i64 result.
    pub operations: Vec<NativeOp>,
}

impl NativeFunction {
    fn validate(&self) -> Result<(), NativeError> {
        if self.name.is_empty()
            || !self
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        {
            return Err(NativeError::new("native function name is not linker-safe"));
        }
        if self.parameters > 4 {
            return Err(NativeError::new(
                "native functions support at most four parameters",
            ));
        }
        let mut height = 0_usize;
        for operation in &self.operations {
            match operation {
                NativeOp::Parameter(index) => {
                    if *index >= self.parameters {
                        return Err(NativeError::new("native parameter index is out of bounds"));
                    }
                    height += 1;
                }
                NativeOp::Constant(_) => height += 1,
                NativeOp::Add | NativeOp::Subtract | NativeOp::Multiply => {
                    if height < 2 {
                        return Err(NativeError::new("native expression stack underflow"));
                    }
                    height -= 1;
                }
            }
        }
        if height != 1 {
            return Err(NativeError::new(
                "native expression must leave exactly one result",
            ));
        }
        Ok(())
    }
}

/// A native backend compilation or invocation error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeError(String);

impl NativeError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for NativeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NativeError {}

/// Executable JIT code retained together with its owning memory manager.
pub struct JitFunction {
    _module: Arc<Mutex<call::JitMemory>>,
    address: usize,
    parameters: u8,
    checkpointed: bool,
}

/// Integer representation accepted by the initial Wasm lowering subset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WasmIntegerType {
    /// A WebAssembly `i32`, represented in the low 32 bits at the native boundary.
    I32,
    /// A WebAssembly `i64`.
    I64,
}

/// One successfully lowered defined WebAssembly function.
#[derive(Debug)]
pub struct WasmJitFunction {
    /// Zero-based index in the module's defined-function space.
    pub defined_index: usize,
    /// Parameter and result representation.
    pub integer_type: WasmIntegerType,
    /// Executable native code.
    pub function: Arc<JitFunction>,
}

/// Truthful per-module native-code coverage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WasmJitCoverage {
    total_functions: usize,
    native_functions: usize,
}

impl WasmJitCoverage {
    /// Returns the number of module-defined functions.
    #[must_use]
    pub const fn total_functions(self) -> usize {
        self.total_functions
    }

    /// Returns the number of functions compiled to native code.
    #[must_use]
    pub const fn native_functions(self) -> usize {
        self.native_functions
    }

    /// Returns the number of functions that must use the portable interpreter.
    #[must_use]
    pub const fn interpreted_functions(self) -> usize {
        self.total_functions - self.native_functions
    }
}

/// Native functions and coverage produced from one validated Core module.
#[derive(Debug)]
pub struct WasmJitModule {
    functions: Vec<Option<WasmJitFunction>>,
    coverage: WasmJitCoverage,
}

impl WasmJitModule {
    /// Returns exact native/interpreter coverage for the module.
    #[must_use]
    pub const fn coverage(&self) -> WasmJitCoverage {
        self.coverage
    }

    /// Consumes the compiled table, preserving defined-function indices.
    #[must_use]
    pub fn into_functions(self) -> Vec<Option<WasmJitFunction>> {
        self.functions
    }
}

/// Compiles the strictly supported, side-effect-free subset of a validated Core module.
///
/// Unsupported functions are represented by `None` and must execute in the interpreter.
/// A supported function has zero through four same-typed integer parameters, one matching
/// integer result, no locals, and a straight-line expression containing only `local.get`,
/// constants, and wrapping add/subtract/multiply, bounded to 32 instructions.
///
/// # Errors
///
/// Returns a native compiler error only when an eligible function fails code generation.
pub fn compile_wasm_module(module: &wasmd_types::Module) -> Result<WasmJitModule, NativeError> {
    let mut native_functions = 0_usize;
    let mut functions = Vec::with_capacity(module.functions.len());
    for (defined_index, function) in module.functions.iter().enumerate() {
        let function_type = module
            .types
            .get(usize::try_from(function.type_index.as_u32()).unwrap_or(usize::MAX))
            .and_then(wasmd_types::SubType::as_function);
        let Some((integer_type, specification)) = function_type
            .and_then(|function_type| lower_wasm_function(defined_index, function_type, function))
        else {
            functions.push(None);
            continue;
        };
        let compiled = Arc::new(checkpointed::compile(&specification)?.0);
        functions.push(Some(WasmJitFunction {
            defined_index,
            integer_type,
            function: compiled,
        }));
        native_functions += 1;
    }
    Ok(WasmJitModule {
        coverage: WasmJitCoverage {
            total_functions: functions.len(),
            native_functions,
        },
        functions,
    })
}

fn lower_wasm_function(
    defined_index: usize,
    function_type: &FunctionType,
    function: &wasmd_types::Function,
) -> Option<(WasmIntegerType, NativeFunction)> {
    if !function.locals.is_empty() || function_type.parameters.len() > 4 || function.body.len() > 32
    {
        return None;
    }
    let [result_type] = function_type.results.as_slice() else {
        return None;
    };
    let integer_type = match result_type {
        ValueType::Number(NumberType::I32) => WasmIntegerType::I32,
        ValueType::Number(NumberType::I64) => WasmIntegerType::I64,
        _ => return None,
    };
    if !function_type
        .parameters
        .iter()
        .all(|parameter| *parameter == *result_type)
    {
        return None;
    }
    let mut operations = Vec::with_capacity(function.body.len());
    for instruction in &function.body {
        let operation = match (integer_type, instruction) {
            (_, Instruction::LocalGet(index)) => {
                let index = u8::try_from(index.as_u32()).ok()?;
                if usize::from(index) >= function_type.parameters.len() {
                    return None;
                }
                NativeOp::Parameter(index)
            }
            (WasmIntegerType::I32, Instruction::I32Constant(value)) => {
                NativeOp::Constant(i64::from(*value))
            }
            (WasmIntegerType::I64, Instruction::I64Constant(value)) => NativeOp::Constant(*value),
            (WasmIntegerType::I32, Instruction::Simple(opcode)) => match opcode.byte() {
                0x6a => NativeOp::Add,
                0x6b => NativeOp::Subtract,
                0x6c => NativeOp::Multiply,
                _ => return None,
            },
            (WasmIntegerType::I64, Instruction::Simple(opcode)) => match opcode.byte() {
                0x7c => NativeOp::Add,
                0x7d => NativeOp::Subtract,
                0x7e => NativeOp::Multiply,
                _ => return None,
            },
            _ => return None,
        };
        operations.push(operation);
    }
    let parameters = u8::try_from(function_type.parameters.len()).ok()?;
    let specification = NativeFunction {
        name: format!("wasmd_f_{defined_index}"),
        parameters,
        operations,
    };
    specification.validate().ok()?;
    Some((integer_type, specification))
}

impl std::fmt::Debug for JitFunction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("JitFunction")
            .field("parameters", &self.parameters)
            .finish_non_exhaustive()
    }
}

impl JitFunction {
    /// Whether generated code calls a checkpoint before every guest IR instruction.
    #[must_use]
    pub const fn is_checkpointed(&self) -> bool {
        self.checkpointed
    }

    /// Invokes checkpointed code. `false` stops before the next instruction and returns `None`.
    ///
    /// # Errors
    /// Returns an error for an incompatible function, wrong arity, or callback panic.
    pub fn call_checkpointed(
        &self,
        arguments: &[i64],
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Result<Option<i64>, NativeError> {
        if !self.checkpointed || arguments.len() != usize::from(self.parameters) {
            return Err(NativeError::new("checkpointed native signature mismatch"));
        }
        call::invoke_checkpointed(self.address, arguments, checkpoint)
    }
    /// Invokes the native function after checking its dynamic arity.
    ///
    /// # Errors
    ///
    /// Returns an error when the argument count does not match the compiled signature.
    pub fn call(&self, arguments: &[i64]) -> Result<i64, NativeError> {
        if arguments.len() != usize::from(self.parameters) {
            return Err(NativeError::new("native argument count mismatch"));
        }
        if self.checkpointed {
            self.call_checkpointed(arguments, &mut || true)?
                .ok_or_else(|| NativeError::new("native call stopped"))
        } else {
            call::invoke(self.address, arguments)
        }
    }
}

/// Target-bound AOT object bytes with integrity and compatibility metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AotObject {
    /// Native object-file bytes.
    pub bytes: Vec<u8>,
    /// SHA-256 of `bytes` as lowercase hexadecimal.
    pub sha256: String,
    /// Exact compilation target triple.
    pub target: String,
    /// Pinned Cranelift compatibility version.
    pub cranelift_version: &'static str,
}

/// Compiles one validated expression into executable host code.
///
/// # Errors
///
/// Returns validation, target construction, code generation, or finalization errors.
pub fn compile_jit(specification: &NativeFunction) -> Result<JitFunction, NativeError> {
    specification.validate()?;
    let mut module = checkpointed::module()?;
    let identifier = declare_and_define(&mut *module, specification)?;
    module.finalize_definitions().map_err(native_error)?;
    let address = module.get_finalized_function(identifier) as usize;
    Ok(JitFunction {
        _module: Arc::new(Mutex::new(module)),
        address,
        parameters: specification.parameters,
        checkpointed: false,
    })
}

/// Compiles one validated expression into a native object file.
///
/// # Errors
///
/// Returns validation, target construction, code generation, or object emission errors.
pub fn compile_aot(specification: &NativeFunction) -> Result<AotObject, NativeError> {
    specification.validate()?;
    let mut flag_builder = settings::builder();
    flag_builder.set("is_pic", "true").map_err(native_error)?;
    let flags = settings::Flags::new(flag_builder);
    let isa = cranelift_native::builder()
        .map_err(native_error)?
        .finish(flags)
        .map_err(native_error)?;
    let target = isa.triple().to_string();
    let builder =
        ObjectBuilder::new(isa, "wasmd-aot", default_libcall_names()).map_err(native_error)?;
    let mut module = ObjectModule::new(builder);
    declare_and_define(&mut module, specification)?;
    let bytes = module.finish().emit().map_err(native_error)?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    Ok(AotObject {
        bytes,
        sha256,
        target,
        cranelift_version: CRANELIFT_VERSION,
    })
}

fn declare_and_define<M: Module>(
    module: &mut M,
    specification: &NativeFunction,
) -> Result<cranelift_module::FuncId, NativeError> {
    let mut signature = Signature::new(module.isa().default_call_conv());
    signature.params.extend(std::iter::repeat_n(
        AbiParam::new(types::I64),
        usize::from(specification.parameters),
    ));
    signature.returns.push(AbiParam::new(types::I64));
    let identifier = module
        .declare_function(&specification.name, Linkage::Export, &signature)
        .map_err(native_error)?;
    let mut context = module.make_context();
    context.func = Function::with_name_signature(
        cranelift_codegen::ir::UserFuncName::user(0, identifier.as_u32()),
        signature,
    );
    build_function(&mut context.func, specification)?;
    module
        .define_function(identifier, &mut context)
        .map_err(native_error)?;
    module.clear_context(&mut context);
    Ok(identifier)
}

fn build_function(
    function: &mut Function,
    specification: &NativeFunction,
) -> Result<(), NativeError> {
    let mut builder_context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(function, &mut builder_context);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let parameters = builder.block_params(entry).to_vec();
    let mut stack = Vec::with_capacity(specification.operations.len());
    for operation in &specification.operations {
        match operation {
            NativeOp::Parameter(index) => stack.push(parameters[usize::from(*index)]),
            NativeOp::Constant(value) => stack.push(builder.ins().iconst(types::I64, *value)),
            NativeOp::Add | NativeOp::Subtract | NativeOp::Multiply => {
                let right = stack
                    .pop()
                    .ok_or_else(|| NativeError::new("stack underflow"))?;
                let left = stack
                    .pop()
                    .ok_or_else(|| NativeError::new("stack underflow"))?;
                let value = match operation {
                    NativeOp::Add => builder.ins().iadd(left, right),
                    NativeOp::Subtract => builder.ins().isub(left, right),
                    NativeOp::Multiply => builder.ins().imul(left, right),
                    _ => unreachable!(),
                };
                stack.push(value);
            }
        }
    }
    builder.ins().return_(&[stack[0]]);
    builder.finalize();
    Ok(())
}

fn native_error(error: impl std::fmt::Display) -> NativeError {
    NativeError::new(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn multiply_add() -> NativeFunction {
        NativeFunction {
            name: "multiply_add".into(),
            parameters: 2,
            operations: vec![
                NativeOp::Parameter(0),
                NativeOp::Parameter(1),
                NativeOp::Multiply,
                NativeOp::Constant(7),
                NativeOp::Add,
            ],
        }
    }

    #[test]
    fn jit_compiles_validates_and_invokes_native_code() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<JitFunction>();
        let function = compile_jit(&multiply_add()).unwrap();
        assert_eq!(function.call(&[5, 9]).unwrap(), 52);
        assert!(
            function
                .call(&[5])
                .unwrap_err()
                .to_string()
                .contains("count")
        );
    }

    #[test]
    fn aot_object_has_target_version_and_integrity_identity() {
        let artifact = compile_aot(&multiply_add()).unwrap();
        assert!(!artifact.bytes.is_empty());
        assert_eq!(
            artifact.sha256,
            hex::encode(Sha256::digest(&artifact.bytes))
        );
        assert!(!artifact.target.is_empty());
        assert_eq!(artifact.cranelift_version, CRANELIFT_VERSION);
    }

    #[test]
    fn invalid_ir_is_rejected_before_code_generation() {
        let invalid = NativeFunction {
            name: "bad name".into(),
            parameters: 1,
            operations: vec![NativeOp::Parameter(1)],
        };
        assert!(compile_jit(&invalid).is_err());
        assert!(compile_aot(&invalid).is_err());
    }
}
