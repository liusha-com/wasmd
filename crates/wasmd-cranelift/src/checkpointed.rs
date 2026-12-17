//! Relocation-free machine code using an explicit checkpoint callback ABI.
use crate::{JitFunction, NativeError, NativeFunction, NativeOp, native_error};
use cranelift_codegen::{
    ir::{self, AbiParam, InstBuilder, MemFlags, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[cfg(test)]
thread_local! { pub(crate) static COMPILATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub triple: String,
    pub cpu: Vec<String>,
    pub flags: String,
}

pub(crate) fn module() -> Result<crate::call::JitMemory, NativeError> {
    let mut flags = settings::builder();
    // Cranelift 0.116's PIC JIT allocates PLT stubs only implemented on x86_64.
    // Our cached code has no relocations (checked below), and checkpoint calls
    // use explicit pointers, so ARM64 does not need these unsupported stubs.
    flags
        .set(
            "is_pic",
            if cfg!(target_arch = "x86_64") {
                "true"
            } else {
                "false"
            },
        )
        .map_err(native_error)?;
    flags
        .set("use_colocated_libcalls", "false")
        .map_err(native_error)?;
    let isa = cranelift_native::builder()
        .map_err(native_error)?
        .finish(settings::Flags::new(flags))
        .map_err(native_error)?;
    Ok(crate::call::JitMemory::new(JITModule::new(
        JITBuilder::with_isa(isa, default_libcall_names()),
    )))
}

pub(crate) fn target(module: &crate::call::JitMemory) -> Target {
    let mut cpu: Vec<_> = module
        .isa()
        .isa_flags()
        .iter()
        .map(ToString::to_string)
        .collect();
    cpu.sort();
    Target {
        triple: module.isa().triple().to_string(),
        cpu,
        flags: module.isa().flags().to_string(),
    }
}

#[test]
fn jit_flags_only_enable_plt_on_supported_hosts() {
    let module = module().unwrap();
    assert_eq!(module.isa().flags().is_pic(), cfg!(target_arch = "x86_64"));
}

fn signature(module: &JITModule) -> ir::Signature {
    let mut signature = module.make_signature();
    signature.params.extend([AbiParam::new(types::I64); 4]);
    signature
        .params
        .extend([AbiParam::new(module.target_config().pointer_type()); 3]);
    signature.returns.push(AbiParam::new(types::I32));
    signature
}

pub(crate) fn compile(spec: &NativeFunction) -> Result<(JitFunction, Vec<u8>), NativeError> {
    #[cfg(test)]
    COMPILATIONS.with(|count| count.set(count.get() + 1));
    spec.validate()?;
    let mut module = module()?;
    let sig = signature(&module);
    let id = module
        .declare_function(&spec.name, Linkage::Export, &sig)
        .map_err(native_error)?;
    let mut context = module.make_context();
    context.func = ir::Function::with_name_signature(ir::UserFuncName::user(0, id.as_u32()), sig);
    let ptr = module.target_config().pointer_type();
    let mut builder_context = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut context.func, &mut builder_context);
    let entry = b.create_block();
    let stop = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.seal_block(entry);
    let args = b.block_params(entry).to_vec();
    let mut check_sig = module.make_signature();
    check_sig.params.push(AbiParam::new(ptr));
    check_sig.returns.push(AbiParam::new(types::I32));
    let check_sig = b.import_signature(check_sig);
    let mut stack = Vec::new();
    for op in &spec.operations {
        let check = b.ins().call_indirect(check_sig, args[5], &[args[4]]);
        let status = b.inst_results(check)[0];
        let next = b.create_block();
        b.ins().brif(status, stop, &[], next, &[]);
        b.switch_to_block(next);
        b.seal_block(next);
        let value = match op {
            NativeOp::Parameter(index) => args[usize::from(*index)],
            NativeOp::Constant(value) => b.ins().iconst(types::I64, *value),
            NativeOp::Add | NativeOp::Subtract | NativeOp::Multiply => {
                let right = stack.pop().expect("validated expression");
                let left = stack.pop().expect("validated expression");
                match op {
                    NativeOp::Add => b.ins().iadd(left, right),
                    NativeOp::Subtract => b.ins().isub(left, right),
                    _ => b.ins().imul(left, right),
                }
            }
        };
        stack.push(value);
    }
    b.ins().store(MemFlags::new(), stack[0], args[6], 0);
    let ok = b.ins().iconst(types::I32, 0);
    b.ins().return_(&[ok]);
    b.switch_to_block(stop);
    b.seal_block(stop);
    let failed = b.ins().iconst(types::I32, 1);
    b.ins().return_(&[failed]);
    b.finalize();
    module
        .define_function(id, &mut context)
        .map_err(native_error)?;
    let compiled = context
        .compiled_code()
        .ok_or_else(|| NativeError::new("missing native code"))?;
    if !compiled.buffer.relocs().is_empty() {
        return Err(NativeError::new(
            "native cache requires relocation-free code",
        ));
    }
    let bytes = compiled.code_buffer().to_vec();
    module.finalize_definitions().map_err(native_error)?;
    let address = module.get_finalized_function(id) as usize;
    Ok((
        JitFunction {
            _module: Arc::new(Mutex::new(module)),
            address,
            parameters: spec.parameters,
            checkpointed: true,
        },
        bytes,
    ))
}

// Only signed_cache can reach this with bytes authenticated under an explicit unsafe trust grant.
pub(super) fn load(bytes: &[u8], parameters: u8) -> Result<JitFunction, NativeError> {
    let mut module = module()?;
    let sig = signature(&module);
    let id = module
        .declare_function("wasmd_cached", Linkage::Export, &sig)
        .map_err(native_error)?;
    let function = ir::Function::with_name_signature(ir::UserFuncName::user(0, id.as_u32()), sig);
    module
        .define_function_bytes(id, &function, 16, bytes, &[])
        .map_err(native_error)?;
    module.finalize_definitions().map_err(native_error)?;
    let address = module.get_finalized_function(id) as usize;
    Ok(JitFunction {
        _module: Arc::new(Mutex::new(module)),
        address,
        parameters,
        checkpointed: true,
    })
}
