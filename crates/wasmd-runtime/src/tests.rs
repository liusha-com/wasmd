use crate::{
    AsyncConfig, AsyncExecutor, Extern, Instance, Linker, RuntimeConfig, Store, Trap, Value,
};
use std::future::Future;
use std::num::{NonZeroU64, NonZeroUsize};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Waker};
use wasmd_types::{
    BlockType, CatchClause, CompositeType, DataMode, DataSegment, ElementMode, ElementSegment,
    Export, ExportDescription, FieldType, Function, FunctionIndex, FunctionType, Global,
    GlobalIndex, GlobalType, HeapType, Import, ImportDescription, IndexType, Instruction,
    LabelIndex, Limits, LocalIndex, MemoryArgument, MemoryIndex, MemoryType, Module, Mutability,
    NumberType, ReferenceType, SimpleOpcode, StorageType, SubType, TableIndex, TableType, Tag,
    TagIndex, TypeIndex, ValueType, VectorImmediate, VectorType,
};
use wasmd_validation::ValidatedModule;

const I32: ValueType = ValueType::Number(NumberType::I32);
const F32: ValueType = ValueType::Number(NumberType::F32);
const I64: ValueType = ValueType::Number(NumberType::I64);
const F64: ValueType = ValueType::Number(NumberType::F64);
const V128: ValueType = ValueType::Vector(VectorType::V128);

mod reference_types;

#[test]
fn native_instruction_bridge_executes_once_and_contains_bad_callbacks() {
    let mut module = Module {
        types: vec![function_type(&[], &[I32])],
        functions: vec![function(
            0,
            vec![
                Instruction::I32Constant(19),
                Instruction::I32Constant(23),
                simple(0x6a),
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "run", 0);
    let prepared = crate::PreparedModule::new(ValidatedModule::new(module).unwrap()).unwrap();
    assert!(prepared.clone().with_native_functions(vec![]).is_err());
    for mode in 0..3 {
        let calls = Arc::new(AtomicU32::new(0));
        let seen = calls.clone();
        let kernel = crate::NativeFunction::new(move |values| {
            seen.fetch_add(1, Ordering::SeqCst);
            assert_eq!(values, &[Value::I32(19), Value::I32(23)]);
            match mode {
                0 => Ok(vec![Value::I32(42)]),
                1 => Ok(vec![Value::I64(42)]),
                _ => panic!("native callback failure"),
            }
        });
        assert!(crate::NativeInstructions::new(vec![(0x00, kernel.clone())]).is_err());
        assert!(
            crate::NativeInstructions::new(vec![(0x6a, kernel.clone()), (0x6a, kernel.clone())])
                .is_err()
        );
        let instructions = crate::NativeInstructions::new(vec![(0x6a, kernel)]).unwrap();
        let prepared = prepared.clone().with_native_instructions(instructions);
        assert_eq!(prepared.native_instruction_counts(), [1]);
        let mut store = Store::default();
        store.set_fuel(4);
        store.set_cooperative_yield_interval(NonZeroU64::new(1));
        let instance =
            Instance::instantiate_prepared(prepared, &Linker::new(), &mut store).unwrap();
        let result = instance.invoke(&mut store, "run", &[]);
        if mode == 0 {
            assert_eq!(result, Ok(vec![Value::I32(42)]));
        } else {
            assert!(matches!(result, Err(Trap::Host(_))));
        }
        assert_eq!(store.fuel(), Some(0));
        assert_eq!(store.cooperative_yield_count(), 4);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

fn vector(opcode: u32) -> Instruction {
    Instruction::Vector {
        opcode,
        immediate: VectorImmediate::None,
    }
}

const fn is_simd_opcode(opcode: u32) -> bool {
    matches!(
        opcode,
        0x00..=0x99
            | 0x9b..=0xa1
            | 0xa3..=0xa4
            | 0xa7..=0xae
            | 0xb1
            | 0xb5..=0xba
            | 0xbc..=0xc1
            | 0xc3..=0xc4
            | 0xc7..=0xce
            | 0xd1
            | 0xd5..=0xe1
            | 0xe3..=0xed
            | 0xef..=0x113
    )
}

#[allow(clippy::match_same_arms, clippy::too_many_lines)]
fn simd_signature(opcode: u32) -> (Vec<ValueType>, Vec<ValueType>) {
    let signature = match opcode {
        0x00..=0x0a | 0x5c..=0x5d => (&[I32][..], &[V128][..]),
        0x0b | 0x58..=0x5b => (&[I32, V128][..], &[][..]),
        0x0c => (&[][..], &[V128][..]),
        0x0d..=0x0e
        | 0x23..=0x4c
        | 0x4e..=0x51
        | 0x65..=0x66
        | 0x6e..=0x73
        | 0x76..=0x79
        | 0x7b
        | 0x82
        | 0x85..=0x86
        | 0x8e..=0x93
        | 0x95..=0x9f
        | 0xae
        | 0xb1
        | 0xb5..=0xba
        | 0xbc..=0xbf
        | 0xce
        | 0xd1
        | 0xd5..=0xdf
        | 0xe4..=0xeb
        | 0xf0..=0xf7
        | 0x100
        | 0x10d..=0x112 => (&[V128, V128][..], &[V128][..]),
        0x0f..=0x11 => (&[I32][..], &[V128][..]),
        0x12 => (&[I64][..], &[V128][..]),
        0x13 => (&[F32][..], &[V128][..]),
        0x14 => (&[F64][..], &[V128][..]),
        0x15..=0x16 | 0x18..=0x19 | 0x1b => (&[V128][..], &[I32][..]),
        0x17 | 0x1a | 0x1c => (&[V128, I32][..], &[V128][..]),
        0x1d => (&[V128][..], &[I64][..]),
        0x1e => (&[V128, I64][..], &[V128][..]),
        0x1f => (&[V128][..], &[F32][..]),
        0x20 => (&[V128, F32][..], &[V128][..]),
        0x21 => (&[V128][..], &[F64][..]),
        0x22 => (&[V128, F64][..], &[V128][..]),
        0x4d
        | 0x5e..=0x62
        | 0x67..=0x6a
        | 0x74..=0x75
        | 0x7a
        | 0x7c..=0x81
        | 0x87..=0x8a
        | 0x94
        | 0xa0..=0xa1
        | 0xa7..=0xaa
        | 0xc0..=0xc1
        | 0xc7..=0xca
        | 0xe0..=0xe1
        | 0xe3
        | 0xec..=0xed
        | 0xef
        | 0xf8..=0xff
        | 0x101..=0x104 => (&[V128][..], &[V128][..]),
        0x52 | 0x105..=0x10c | 0x113 => (&[V128, V128, V128][..], &[V128][..]),
        0x53 | 0x63..=0x64 | 0x83..=0x84 | 0xa3..=0xa4 | 0xc3..=0xc4 => (&[V128][..], &[I32][..]),
        0x54..=0x57 => (&[I32, V128][..], &[V128][..]),
        0x6b..=0x6d | 0x8b..=0x8d | 0xab..=0xad | 0xcb..=0xcd => (&[V128, I32][..], &[V128][..]),
        _ => panic!("missing signature for SIMD opcode 0x{opcode:x}"),
    };
    (signature.0.to_vec(), signature.1.to_vec())
}

fn simd_immediate(opcode: u32) -> VectorImmediate {
    let argument = MemoryArgument {
        align: 0,
        offset: 0,
        memory: MemoryIndex::new(0),
        memory_index_explicit: false,
    };
    match opcode {
        0x00..=0x0b | 0x5c..=0x5d => VectorImmediate::Memory(argument),
        0x0c => VectorImmediate::Bytes([0; 16]),
        0x0d => VectorImmediate::Shuffle([0; 16]),
        0x15..=0x22 => VectorImmediate::Lane(0),
        0x54..=0x5b => VectorImmediate::MemoryLane { argument, lane: 0 },
        _ => VectorImmediate::None,
    }
}

fn simple(byte: u8) -> Instruction {
    Instruction::Simple(SimpleOpcode::new(byte).expect("MVP simple opcode"))
}

fn function_type(parameters: &[ValueType], results: &[ValueType]) -> wasmd_types::SubType {
    FunctionType {
        parameters: parameters.to_vec(),
        results: results.to_vec(),
    }
    .into()
}

fn function(type_index: u32, body: Vec<Instruction>) -> Function {
    Function {
        type_index: TypeIndex::new(type_index),
        locals: Vec::new(),
        body,
    }
}

fn exported_function(module: &mut Module, name: &str, index: u32) {
    module.exports.push(Export {
        name: name.into(),
        description: ExportDescription::Function(FunctionIndex::new(index)),
    });
}

fn instantiate(module: Module, store: &mut Store) -> Instance {
    let validated = ValidatedModule::new(module).expect("test module must validate");
    Instance::instantiate(validated, &Linker::new(), store).expect("module must instantiate")
}

#[derive(Clone, Default)]
struct HostSignal(Arc<Mutex<HostSignalState>>);

#[derive(Default)]
struct HostSignalState {
    ready: bool,
    waker: Option<Waker>,
}

impl HostSignal {
    fn complete(&self) {
        let waker = {
            let mut state = self.0.lock().unwrap();
            state.ready = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

struct HostWait {
    signal: HostSignal,
    value: u32,
    pending: Option<mpsc::Sender<()>>,
}

fn i32_bits(value: &Value) -> u32 {
    let Value::I32(value) = value else {
        panic!("expected i32 test value");
    };
    *value
}

impl Future for HostWait {
    type Output = Result<Vec<Value>, Trap>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let ready = {
            let mut state = self.signal.0.lock().unwrap();
            if state.ready {
                true
            } else {
                state.waker = Some(context.waker().clone());
                false
            }
        };
        if ready {
            Poll::Ready(Ok(vec![Value::I32(self.value)]))
        } else {
            if let Some(pending) = self.pending.take() {
                pending.send(()).unwrap();
            }
            Poll::Pending
        }
    }
}

fn async_import_module() -> Module {
    let mut module = Module {
        types: vec![function_type(&[I32], &[I32])],
        imports: vec![Import {
            module: "host".into(),
            name: "wait".into(),
            description: ImportDescription::Function(TypeIndex::new(0)),
        }],
        functions: vec![function(
            0,
            vec![
                Instruction::LocalGet(LocalIndex::new(0)),
                Instruction::Call(FunctionIndex::new(0)),
                Instruction::I32Constant(1),
                simple(0x6a),
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "resume", 1);
    module
}

#[test]
fn async_executor_invokes_core_export_and_returns_store() {
    let mut module = Module {
        types: vec![function_type(&[], &[I32])],
        functions: vec![function(0, vec![Instruction::I32Constant(42)])],
        ..Module::default()
    };
    exported_function(&mut module, "answer", 0);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    let executor = AsyncExecutor::new(AsyncConfig {
        worker_threads: NonZeroUsize::new(1).unwrap(),
        cooperative_yield_interval: NonZeroU64::new(1).unwrap(),
        cancel_on_drop: true,
    });
    let (store, result) = executor
        .invoke(store, instance, "answer", Vec::new())
        .wait()
        .into_parts();
    assert_eq!(result, Ok(vec![Value::I32(42)]));
    assert!(store.cooperative_yield_count() > 0);
}

#[test]
fn async_host_import_suspends_and_resumes_the_core_frame() {
    let signal = HostSignal::default();
    let host_signal = signal.clone();
    let (pending_tx, pending_rx) = mpsc::channel();
    let mut linker = Linker::new();
    linker.define_async_host_function(
        "host",
        "wait",
        function_type(&[I32], &[I32]).as_function().unwrap().clone(),
        move |arguments| HostWait {
            signal: host_signal.clone(),
            value: i32_bits(&arguments[0]) * 2,
            pending: Some(pending_tx.clone()),
        },
    );
    let mut store = Store::default();
    let validated = ValidatedModule::new(async_import_module()).unwrap();
    let instance = Instance::instantiate(validated, &linker, &mut store).unwrap();
    assert!(matches!(
        instance.invoke(&mut store, "resume", &[Value::I32(20)]),
        Err(Trap::AsyncRequired)
    ));

    let call = AsyncExecutor::default().invoke(store, instance, "resume", vec![Value::I32(20)]);
    pending_rx.recv().unwrap();
    assert!(!call.is_finished());
    signal.complete();
    let (store, result) = call.wait().into_parts();
    assert_eq!(result, Ok(vec![Value::I32(41)]));
    assert_eq!(store.cooperative_yield_interval(), None);
}

#[test]
fn cancellation_wakes_a_suspended_async_host_import() {
    let signal = HostSignal::default();
    let (pending_tx, pending_rx) = mpsc::channel();
    let mut linker = Linker::new();
    linker.define_async_host_function(
        "host",
        "wait",
        function_type(&[I32], &[I32]).as_function().unwrap().clone(),
        move |arguments| HostWait {
            signal: signal.clone(),
            value: i32_bits(&arguments[0]),
            pending: Some(pending_tx.clone()),
        },
    );
    let mut store = Store::default();
    let instance = Instance::instantiate(
        ValidatedModule::new(async_import_module()).unwrap(),
        &linker,
        &mut store,
    )
    .unwrap();
    let call = AsyncExecutor::default().invoke(store, instance, "resume", vec![Value::I32(1)]);
    pending_rx.recv().unwrap();
    call.cancel();
    assert_eq!(call.wait().result(), &Err(Trap::Cancelled));
}

#[test]
fn epoch_deadline_wakes_a_suspended_async_host_import() {
    let signal = HostSignal::default();
    let (pending_tx, pending_rx) = mpsc::channel();
    let mut linker = Linker::new();
    linker.define_async_host_function(
        "host",
        "wait",
        function_type(&[I32], &[I32]).as_function().unwrap().clone(),
        move |arguments| HostWait {
            signal: signal.clone(),
            value: i32_bits(&arguments[0]),
            pending: Some(pending_tx.clone()),
        },
    );
    let mut store = Store::default();
    store.set_epoch_deadline(1);
    let epoch = store.epoch_handle();
    let instance = Instance::instantiate(
        ValidatedModule::new(async_import_module()).unwrap(),
        &linker,
        &mut store,
    )
    .unwrap();
    let call = AsyncExecutor::default().invoke(store, instance, "resume", vec![Value::I32(1)]);
    pending_rx.recv().unwrap();
    let _ = epoch.increment();
    assert_eq!(call.wait().result(), &Err(Trap::EpochDeadlineReached));
}

#[test]
fn async_host_with_caller_retains_the_calling_instance() {
    let mut linker = Linker::new();
    linker.define_async_host_function_with_caller(
        "host",
        "wait",
        function_type(&[I32], &[I32]).as_function().unwrap().clone(),
        |caller, arguments| async move {
            assert!(caller.export("resume").is_some());
            Ok(arguments)
        },
    );
    let mut store = Store::default();
    let instance = Instance::instantiate(
        ValidatedModule::new(async_import_module()).unwrap(),
        &linker,
        &mut store,
    )
    .unwrap();
    assert_eq!(
        AsyncExecutor::default()
            .invoke(store, instance, "resume", vec![Value::I32(9)])
            .wait()
            .result(),
        &Ok(vec![Value::I32(10)])
    );
}

#[test]
fn async_host_result_types_and_execution_mode_are_enforced() {
    let function_type = function_type(&[], &[I32]).as_function().unwrap().clone();
    let invalid = crate::FunctionHandle::host_async(function_type.clone(), |_| async {
        Ok(vec![Value::I64(1)])
    });
    assert!(invalid.is_async());
    let (mut store, result) = AsyncExecutor::default()
        .call(Store::default(), invalid.clone(), Vec::new())
        .wait()
        .into_parts();
    assert!(matches!(result, Err(Trap::Host(message)) if message.contains("type mismatch")));
    assert_eq!(
        invalid.call(&mut store, &[]),
        Err(Trap::AsyncRequired),
        "the Store must leave asynchronous execution mode after completion"
    );

    let panicking = crate::FunctionHandle::host_async(function_type, |_| async {
        panic!("async host panic");
    });
    assert_eq!(
        AsyncExecutor::default()
            .call(store, panicking, Vec::new())
            .wait()
            .result(),
        &Err(Trap::Host("async host function panicked".into()))
    );
}

#[test]
fn executes_arithmetic_if_and_branch_control_flow() {
    let mut module = Module {
        types: vec![
            function_type(&[I32, I32], &[I32]),
            function_type(&[I32], &[I32]),
        ],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    simple(0x6a),
                ],
            ),
            function(
                1,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::If {
                        block_type: BlockType::Value(I32),
                        then_instructions: vec![Instruction::I32Constant(7)],
                        else_instructions: vec![Instruction::I32Constant(9)],
                    },
                ],
            ),
            function(
                1,
                vec![Instruction::Block(
                    BlockType::Value(I32),
                    vec![
                        Instruction::I32Constant(42),
                        Instruction::Branch(LabelIndex::new(0)),
                        Instruction::I32Constant(0),
                    ],
                )],
            ),
        ],
        ..Module::default()
    };
    exported_function(&mut module, "add", 0);
    exported_function(&mut module, "choose", 1);
    exported_function(&mut module, "branch", 2);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);

    assert_eq!(
        instance.invoke(&mut store, "add", &[Value::I32(20), Value::I32(22)]),
        Ok(vec![Value::I32(42)])
    );
    assert_eq!(
        instance.invoke(&mut store, "choose", &[Value::I32(0)]),
        Ok(vec![Value::I32(9)])
    );
    assert_eq!(
        instance.invoke(&mut store, "choose", &[Value::I32(1)]),
        Ok(vec![Value::I32(7)])
    );
    assert_eq!(
        instance.invoke(&mut store, "branch", &[Value::I32(0)]),
        Ok(vec![Value::I32(42)])
    );
}

#[test]
fn reports_integer_and_unreachable_traps() {
    let mut module = Module {
        types: vec![function_type(&[I32, I32], &[I32]), function_type(&[], &[])],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    simple(0x6d),
                ],
            ),
            function(1, vec![simple(0x00)]),
        ],
        ..Module::default()
    };
    exported_function(&mut module, "div", 0);
    exported_function(&mut module, "unreachable", 1);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);

    assert_eq!(
        instance.invoke(&mut store, "div", &[Value::I32(1), Value::I32(0)]),
        Err(Trap::IntegerDivisionByZero)
    );
    assert_eq!(
        instance.invoke(
            &mut store,
            "div",
            &[Value::from_i32(i32::MIN), Value::from_i32(-1)],
        ),
        Err(Trap::IntegerOverflow)
    );
    assert_eq!(
        instance.invoke(&mut store, "unreachable", &[]),
        Err(Trap::Unreachable)
    );
}

#[test]
fn preserves_float_bits_and_webassembly_minimum_semantics() {
    let mut module = Module {
        types: vec![function_type(&[F32, F32], &[F32])],
        functions: vec![function(
            0,
            vec![
                Instruction::LocalGet(LocalIndex::new(0)),
                Instruction::LocalGet(LocalIndex::new(1)),
                simple(0x96),
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "min", 0);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);

    assert_eq!(
        instance.invoke(&mut store, "min", &[Value::F32(0), Value::F32(0x8000_0000)],),
        Ok(vec![Value::F32(0x8000_0000)])
    );
    let result = instance
        .invoke(
            &mut store,
            "min",
            &[Value::F32(f32::NAN.to_bits()), Value::from_f32(1.0)],
        )
        .expect("NaN minimum does not trap");
    assert!(matches!(result.as_slice(), [Value::F32(bits)] if f32::from_bits(*bits).is_nan()));
}

#[test]
fn scalar_stores_preserve_low_bytes_and_nan_payloads_and_trap_before_mutation() {
    let bits32 = 0xffc2_2211;
    let bits64 = 0xfff8_6655_ffc2_2211;
    for (opcode, value, width) in [
        (0x36, Value::I32(bits32), 4),
        (0x37, Value::I64(bits64), 8),
        (0x38, Value::F32(bits32), 4),
        (0x39, Value::F64(bits64), 8),
        (0x3a, Value::I32(bits32), 1),
        (0x3b, Value::I32(bits32), 2),
        (0x3c, Value::I64(bits64), 1),
        (0x3d, Value::I64(bits64), 2),
        (0x3e, Value::I64(bits64), 4),
    ] {
        let mut module = Module {
            types: vec![function_type(&[I32, value.value_type()], &[])],
            functions: vec![function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::MemoryAccess {
                        opcode,
                        argument: MemoryArgument {
                            align: 0,
                            offset: 1,
                            memory: MemoryIndex::new(0),
                            memory_index_explicit: false,
                        },
                    },
                ],
            )],
            memories: vec![MemoryType {
                limits: Limits::new(1, Some(1)).unwrap(),
                index_type: IndexType::I32,
                shared: false,
                page_size_log2: None,
            }],
            ..Module::default()
        };
        exported_function(&mut module, "write", 0);
        module.exports.push(Export {
            name: "memory".into(),
            description: ExportDescription::Memory(MemoryIndex::new(0)),
        });
        let mut store = Store::default();
        let instance = instantiate(module, &mut store);
        let Some(Extern::Memory(memory)) = instance.export("memory") else {
            panic!("missing memory");
        };
        let start = 65_535 - u32::try_from(width).unwrap();
        let invoke = |store: &mut Store, address| {
            instance.invoke(store, "write", &[Value::I32(address), value.clone()])
        };
        let mut bytes = [0; 9];
        store.set_fuel(3);
        assert_eq!(invoke(&mut store, start), Err(Trap::OutOfFuel));
        store.set_fuel(4);
        assert_eq!(invoke(&mut store, start + 1), Err(Trap::MemoryOutOfBounds));
        memory.read(65_527, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 9]);
        store.set_fuel(4);
        assert_eq!(invoke(&mut store, start), Ok(vec![]));
        assert_eq!(store.fuel(), Some(0));
        memory.read(65_527, &mut bytes).unwrap();
        let mut expected = [0; 9];
        expected[9 - width..].copy_from_slice(&bits64.to_le_bytes()[..width]);
        assert_eq!(bytes, expected, "store opcode {opcode:#x}");
    }
}

#[test]
fn initializes_and_accesses_memory_and_enforces_growth_limits() {
    let memory_type = MemoryType {
        limits: Limits::new(1, Some(2)).expect("valid limits"),
        index_type: IndexType::I32,
        shared: false,
        page_size_log2: None,
    };
    let argument = MemoryArgument {
        align: 2,
        offset: 0,
        memory: MemoryIndex::new(0),
        memory_index_explicit: false,
    };
    let mut module = Module {
        types: vec![
            function_type(&[I32, I32], &[I32]),
            function_type(&[I32], &[I32]),
        ],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::MemoryAccess {
                        opcode: 0x36,
                        argument,
                    },
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::MemoryAccess {
                        opcode: 0x28,
                        argument,
                    },
                ],
            ),
            function(
                1,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::MemoryGrow(MemoryIndex::new(0)),
                ],
            ),
        ],
        memories: vec![memory_type],
        data: vec![DataSegment {
            bytes: vec![1, 2, 3, 4],
            mode: DataMode::Active {
                memory: MemoryIndex::new(0),
                offset: vec![Instruction::I32Constant(8)],
            },
        }],
        ..Module::default()
    };
    exported_function(&mut module, "roundtrip", 0);
    exported_function(&mut module, "grow", 1);
    module.exports.push(Export {
        name: "memory".into(),
        description: ExportDescription::Memory(MemoryIndex::new(0)),
    });
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);

    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory export missing");
    };
    let mut initialized = [0_u8; 4];
    memory.read(8, &mut initialized).expect("read data segment");
    assert_eq!(initialized, [1, 2, 3, 4]);
    assert_eq!(
        instance.invoke(
            &mut store,
            "roundtrip",
            &[Value::I32(16), Value::I32(0x1234_5678)],
        ),
        Ok(vec![Value::I32(0x1234_5678)])
    );
    assert_eq!(
        instance.invoke(&mut store, "grow", &[Value::I32(1)]),
        Ok(vec![Value::I32(1)])
    );
    assert_eq!(
        instance.invoke(&mut store, "grow", &[Value::I32(1)]),
        Ok(vec![Value::I32(u32::MAX)])
    );
    assert_eq!(
        instance.invoke(
            &mut store,
            "roundtrip",
            &[Value::I32(131_071), Value::I32(1)],
        ),
        Err(Trap::MemoryOutOfBounds)
    );
}

#[test]
fn initializes_table_and_performs_indirect_calls() {
    let table_type = TableType {
        limits: Limits::new(1, Some(1)).expect("valid limits"),
        index_type: IndexType::I32,
        element_type: ReferenceType::FUNC_REF,
    };
    let mut module = Module {
        types: vec![function_type(&[I32], &[I32])],
        functions: vec![
            function(0, vec![Instruction::LocalGet(LocalIndex::new(0))]),
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::I32Constant(0),
                    Instruction::CallIndirect {
                        type_index: TypeIndex::new(0),
                        table_index: TableIndex::new(0),
                    },
                ],
            ),
        ],
        tables: vec![table_type],
        elements: vec![ElementSegment {
            reference_type: ReferenceType::FUNC_REF,
            legacy_function_indices: true,
            initializers: vec![vec![Instruction::ReferenceFunction(FunctionIndex::new(0))]],
            mode: ElementMode::Active {
                table: TableIndex::new(0),
                offset: vec![Instruction::I32Constant(0)],
            },
        }],
        ..Module::default()
    };
    exported_function(&mut module, "indirect", 1);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "indirect", &[Value::I32(77)]),
        Ok(vec![Value::I32(77)])
    );
}

#[test]
fn globals_start_and_host_boundary_are_type_safe() {
    let calls = Arc::new(AtomicU32::new(0));
    let host_calls = Arc::clone(&calls);
    let mut module = Module {
        types: vec![function_type(&[], &[]), function_type(&[I32], &[I32])],
        imports: vec![Import {
            module: "host".into(),
            name: "start".into(),
            description: ImportDescription::Function(TypeIndex::new(0)),
        }],
        functions: vec![
            function(0, vec![Instruction::Call(FunctionIndex::new(0))]),
            function(
                1,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::GlobalSet(GlobalIndex::new(0)),
                    Instruction::GlobalGet(GlobalIndex::new(0)),
                ],
            ),
        ],
        globals: vec![Global {
            global_type: GlobalType {
                value_type: I32,
                mutability: Mutability::Variable,
            },
            initializer: vec![Instruction::I32Constant(3)],
        }],
        start: Some(FunctionIndex::new(1)),
        ..Module::default()
    };
    exported_function(&mut module, "global", 2);
    let validated = ValidatedModule::new(module).expect("module validates");
    let mut linker = Linker::new();
    linker.define_host_function(
        "host",
        "start",
        function_type(&[], &[]).as_function().unwrap().clone(),
        move |_| {
            host_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        },
    );
    let mut store = Store::default();
    let instance = Instance::instantiate(validated, &linker, &mut store).expect("instantiate");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        instance.invoke(&mut store, "global", &[Value::I32(91)]),
        Ok(vec![Value::I32(91)])
    );
    assert!(matches!(
        instance.invoke(&mut store, "global", &[Value::I64(1)]),
        Err(Trap::Host(_))
    ));
}

#[test]
fn limits_fuel_and_recursion_and_catches_host_panics() {
    let mut recursive = Module {
        types: vec![function_type(&[], &[])],
        functions: vec![function(0, vec![Instruction::Call(FunctionIndex::new(0))])],
        ..Module::default()
    };
    exported_function(&mut recursive, "recurse", 0);
    let mut store = Store::new(RuntimeConfig {
        max_call_depth: 3,
        ..RuntimeConfig::default()
    });
    let instance = instantiate(recursive, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "recurse", &[]),
        Err(Trap::CallStackExhausted)
    );

    let host_function = crate::FunctionHandle::host(
        function_type(&[], &[]).as_function().unwrap().clone(),
        |_| panic!("host panic must not cross the runtime boundary"),
    );
    assert_eq!(
        host_function.call(&mut store, &[]),
        Err(Trap::Host("host function panicked".into()))
    );

    let mut constant = Module {
        types: vec![function_type(&[], &[I32])],
        functions: vec![function(0, vec![Instruction::I32Constant(1)])],
        ..Module::default()
    };
    exported_function(&mut constant, "constant", 0);
    let instance = instantiate(constant, &mut store);
    store.set_fuel(0);
    assert_eq!(
        instance.invoke(&mut store, "constant", &[]),
        Err(Trap::OutOfFuel)
    );
}

#[test]
fn executes_multi_value_blocks_and_typed_reference_select() {
    let externref = ValueType::Reference(ReferenceType::EXTERN_REF);
    let mut module = Module {
        types: vec![
            function_type(&[], &[I32, I32]),
            function_type(&[I32], &[I32, I32]),
            function_type(&[externref, externref, I32], &[externref]),
        ],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::I32Constant(5),
                    Instruction::Block(
                        BlockType::Type(TypeIndex::new(1)),
                        vec![Instruction::I32Constant(7)],
                    ),
                ],
            ),
            function(
                2,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::LocalGet(LocalIndex::new(2)),
                    Instruction::TypedSelect(vec![externref]),
                ],
            ),
        ],
        ..Module::default()
    };
    exported_function(&mut module, "multi", 0);
    exported_function(&mut module, "select", 1);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "multi", &[]),
        Ok(vec![Value::I32(5), Value::I32(7)])
    );

    let left = crate::ExternReference::new("left");
    let right = crate::ExternReference::new("right");
    assert_eq!(
        instance.invoke(
            &mut store,
            "select",
            &[
                Value::ExternRef(Some(left.clone())),
                Value::ExternRef(Some(right)),
                Value::I32(1),
            ],
        ),
        Ok(vec![Value::ExternRef(Some(left))])
    );
}

#[test]
fn executes_bulk_memory_and_data_drop() {
    let memory_type = MemoryType {
        limits: Limits::new(1, Some(1)).expect("valid limits"),
        index_type: IndexType::I32,
        shared: false,
        page_size_log2: None,
    };
    let mut module = Module {
        types: vec![function_type(&[], &[])],
        functions: vec![function(
            0,
            vec![
                Instruction::I32Constant(4),
                Instruction::I32Constant(1),
                Instruction::I32Constant(3),
                Instruction::MemoryInit {
                    data: wasmd_types::DataIndex::new(0),
                    memory: MemoryIndex::new(0),
                },
                Instruction::DataDrop(wasmd_types::DataIndex::new(0)),
                Instruction::I32Constant(8),
                Instruction::I32Constant(4),
                Instruction::I32Constant(3),
                Instruction::MemoryCopy {
                    destination: MemoryIndex::new(0),
                    source: MemoryIndex::new(0),
                },
                Instruction::I32Constant(12),
                Instruction::I32Constant(0xab),
                Instruction::I32Constant(2),
                Instruction::MemoryFill(MemoryIndex::new(0)),
            ],
        )],
        memories: vec![memory_type],
        data: vec![DataSegment {
            bytes: b"abcdef".to_vec(),
            mode: DataMode::Passive,
        }],
        data_count: Some(1),
        ..Module::default()
    };
    exported_function(&mut module, "bulk", 0);
    module.exports.push(Export {
        name: "memory".into(),
        description: ExportDescription::Memory(MemoryIndex::new(0)),
    });
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    instance.invoke(&mut store, "bulk", &[]).unwrap();
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory export missing");
    };
    let mut bytes = [0_u8; 14];
    memory.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes[4..7], b"bcd");
    assert_eq!(&bytes[8..11], b"bcd");
    assert_eq!(&bytes[12..14], &[0xab, 0xab]);
}

#[test]
fn executes_reference_tables_sign_extension_and_saturating_conversions() {
    let table_type = TableType {
        limits: Limits::new(1, Some(2)).expect("valid limits"),
        index_type: IndexType::I32,
        element_type: ReferenceType::FUNC_REF,
    };
    let mut module = Module {
        types: vec![
            function_type(&[I32], &[I32]),
            function_type(&[], &[I32, I32, I64]),
        ],
        functions: vec![
            function(0, vec![Instruction::LocalGet(LocalIndex::new(0))]),
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::I32Constant(0),
                    Instruction::CallIndirect {
                        type_index: TypeIndex::new(0),
                        table_index: TableIndex::new(0),
                    },
                ],
            ),
            function(
                1,
                vec![
                    Instruction::I32Constant(0x80),
                    simple(0xc0),
                    Instruction::F32Constant(f32::INFINITY.to_bits()),
                    Instruction::TruncateSaturating(0),
                    Instruction::F64Constant(f64::NEG_INFINITY.to_bits()),
                    Instruction::TruncateSaturating(7),
                ],
            ),
        ],
        tables: vec![table_type],
        elements: vec![ElementSegment {
            reference_type: ReferenceType::FUNC_REF,
            legacy_function_indices: true,
            initializers: vec![vec![Instruction::ReferenceFunction(FunctionIndex::new(0))]],
            mode: ElementMode::Passive,
        }],
        ..Module::default()
    };
    exported_function(&mut module, "indirect", 1);
    exported_function(&mut module, "numeric", 2);
    let mut init_body = vec![
        Instruction::I32Constant(0),
        Instruction::I32Constant(0),
        Instruction::I32Constant(1),
        Instruction::TableInit {
            element: wasmd_types::ElementIndex::new(0),
            table: TableIndex::new(0),
        },
        Instruction::ElementDrop(wasmd_types::ElementIndex::new(0)),
    ];
    module.types.push(function_type(&[], &[]));
    module
        .functions
        .push(function(2, core::mem::take(&mut init_body)));
    exported_function(&mut module, "init", 3);
    module.exports.push(Export {
        name: "table".into(),
        description: ExportDescription::Table(TableIndex::new(0)),
    });

    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    instance.invoke(&mut store, "init", &[]).unwrap();
    assert_eq!(
        instance.invoke(&mut store, "indirect", &[Value::I32(44)]),
        Ok(vec![Value::I32(44)])
    );
    assert_eq!(
        instance.invoke(&mut store, "numeric", &[]),
        Ok(vec![
            Value::from_i32(-128),
            Value::I32(0x7fff_ffff),
            Value::I64(0),
        ])
    );
    let Some(Extern::Table(table)) = instance.export("table") else {
        panic!("table export missing");
    };
    assert!(matches!(table.get(0), Ok(Value::FuncRef(Some(_)))));
    assert_eq!(table.grow(1, Value::FuncRef(None)), Ok(Some(1)));
    assert_eq!(table.size(), Ok(2));
}

#[test]
fn evaluates_extended_constant_expressions_in_order() {
    let mut module = Module {
        globals: vec![
            Global {
                global_type: GlobalType {
                    value_type: I32,
                    mutability: Mutability::Constant,
                },
                initializer: vec![
                    Instruction::I32Constant(2),
                    Instruction::I32Constant(3),
                    simple(0x6a),
                ],
            },
            Global {
                global_type: GlobalType {
                    value_type: I32,
                    mutability: Mutability::Constant,
                },
                initializer: vec![
                    Instruction::GlobalGet(GlobalIndex::new(0)),
                    Instruction::I32Constant(4),
                    simple(0x6c),
                ],
            },
        ],
        ..Module::default()
    };
    module.exports.push(Export {
        name: "result".into(),
        description: ExportDescription::Global(GlobalIndex::new(1)),
    });
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    let Some(Extern::Global(global)) = instance.export("result") else {
        panic!("global export missing");
    };
    assert_eq!(global.get(), Ok(Value::I32(20)));
}

#[test]
#[allow(clippy::too_many_lines)]
fn executes_simd_memory_shuffle_integer_float_and_relaxed_operations() {
    let memory_argument = MemoryArgument {
        align: 4,
        offset: 0,
        memory: MemoryIndex::new(0),
        memory_index_explicit: false,
    };
    let mut module = Module {
        types: vec![
            function_type(&[V128, V128], &[V128]),
            function_type(&[V128, V128, V128], &[V128]),
            function_type(&[I32, V128], &[V128]),
        ],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    vector(0x6e), // i8x16.add
                ],
            ),
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::Vector {
                        opcode: 0x0d,
                        immediate: VectorImmediate::Shuffle([
                            15, 14, 13, 12, 11, 10, 9, 8, 23, 22, 21, 20, 19, 18, 17, 16,
                        ]),
                    },
                ],
            ),
            function(
                1,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::LocalGet(LocalIndex::new(2)),
                    vector(0x105), // f32x4.relaxed_madd
                ],
            ),
            function(
                2,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::Vector {
                        opcode: 0x0b,
                        immediate: VectorImmediate::Memory(memory_argument),
                    },
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::Vector {
                        opcode: 0x00,
                        immediate: VectorImmediate::Memory(memory_argument),
                    },
                ],
            ),
        ],
        memories: vec![MemoryType {
            limits: Limits::new(1, Some(1)).expect("valid limits"),
            index_type: IndexType::I32,
            shared: false,
            page_size_log2: None,
        }],
        ..Module::default()
    };
    for (name, index) in [("add", 0), ("shuffle", 1), ("madd", 2), ("memory", 3)] {
        exported_function(&mut module, name, index);
    }
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);

    assert_eq!(
        instance.invoke(
            &mut store,
            "add",
            &[Value::V128([250; 16]), Value::V128([10; 16])],
        ),
        Ok(vec![Value::V128([4; 16])])
    );
    assert_eq!(
        instance.invoke(
            &mut store,
            "shuffle",
            &[
                Value::V128(core::array::from_fn(|index| u8::try_from(index).unwrap())),
                Value::V128(core::array::from_fn(
                    |index| u8::try_from(index + 16).unwrap()
                )),
            ],
        ),
        Ok(vec![Value::V128([
            15, 14, 13, 12, 11, 10, 9, 8, 23, 22, 21, 20, 19, 18, 17, 16,
        ])])
    );

    let f32x4 = |lanes: [f32; 4]| {
        let mut bytes = [0; 16];
        for (index, lane) in lanes.into_iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&lane.to_bits().to_le_bytes());
        }
        bytes
    };
    assert_eq!(
        instance.invoke(
            &mut store,
            "madd",
            &[
                Value::V128(f32x4([1.0, 2.0, 3.0, 4.0])),
                Value::V128(f32x4([2.0, 3.0, 4.0, 5.0])),
                Value::V128(f32x4([10.0; 4])),
            ],
        ),
        Ok(vec![Value::V128(f32x4([12.0, 16.0, 22.0, 30.0]))])
    );
    let stored = Value::V128([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    assert_eq!(
        instance.invoke(&mut store, "memory", &[Value::I32(31), stored.clone()]),
        Ok(vec![stored])
    );
}

#[test]
fn every_simd_opcode_reaches_the_portable_scalar_backend() {
    for opcode in (0..=0x113).filter(|opcode| is_simd_opcode(*opcode)) {
        let (parameters, results) = simd_signature(opcode);
        let body = parameters
            .iter()
            .enumerate()
            .map(|(index, _)| Instruction::LocalGet(LocalIndex::new(u32::try_from(index).unwrap())))
            .chain(core::iter::once(Instruction::Vector {
                opcode,
                immediate: simd_immediate(opcode),
            }))
            .collect();
        let mut module = Module {
            types: vec![function_type(&parameters, &results)],
            functions: vec![function(0, body)],
            memories: vec![MemoryType {
                limits: Limits::new(1, Some(1)).expect("valid limits"),
                index_type: IndexType::I32,
                shared: false,
                page_size_log2: None,
            }],
            ..Module::default()
        };
        exported_function(&mut module, "op", 0);
        let arguments: Vec<_> = parameters
            .iter()
            .map(|value_type| match value_type {
                ValueType::Number(NumberType::I32) => Value::I32(0),
                ValueType::Number(NumberType::I64) => Value::I64(0),
                ValueType::Number(NumberType::F32) => Value::F32(0),
                ValueType::Number(NumberType::F64) => Value::F64(0),
                ValueType::Vector(VectorType::V128) => Value::V128([0; 16]),
                _ => unreachable!("SIMD test signature only contains numeric values"),
            })
            .collect();
        let mut store = Store::default();
        let instance = instantiate(module, &mut store);
        assert!(
            instance.invoke(&mut store, "op", &arguments).is_ok(),
            "SIMD opcode 0x{opcode:x} did not execute"
        );
    }
}

#[test]
fn executes_multiple_memories_and_memory64_addresses() {
    let argument = MemoryArgument {
        align: 2,
        offset: 8,
        memory: MemoryIndex::new(1),
        memory_index_explicit: true,
    };
    let mut module = Module {
        types: vec![
            function_type(&[I64, I32], &[I32]),
            function_type(&[], &[I64]),
            function_type(&[I64, V128], &[V128]),
        ],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::MemoryAccess {
                        opcode: 0x36,
                        argument,
                    },
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::MemoryAccess {
                        opcode: 0x28,
                        argument,
                    },
                ],
            ),
            function(1, vec![Instruction::MemorySize(MemoryIndex::new(1))]),
            function(
                2,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(1)),
                    Instruction::Vector {
                        opcode: 0x0b,
                        immediate: VectorImmediate::Memory(MemoryArgument {
                            align: 4,
                            offset: 0,
                            memory: MemoryIndex::new(1),
                            memory_index_explicit: true,
                        }),
                    },
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::Vector {
                        opcode: 0x00,
                        immediate: VectorImmediate::Memory(MemoryArgument {
                            align: 4,
                            offset: 0,
                            memory: MemoryIndex::new(1),
                            memory_index_explicit: true,
                        }),
                    },
                ],
            ),
        ],
        memories: vec![
            MemoryType {
                limits: Limits::new(1, Some(1)).unwrap(),
                index_type: IndexType::I32,
                shared: false,
                page_size_log2: None,
            },
            MemoryType {
                limits: Limits::new(1, Some(2)).unwrap(),
                index_type: IndexType::I64,
                shared: false,
                page_size_log2: None,
            },
        ],
        ..Module::default()
    };
    exported_function(&mut module, "roundtrip", 0);
    exported_function(&mut module, "size64", 1);
    exported_function(&mut module, "vector64", 2);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(
            &mut store,
            "roundtrip",
            &[Value::I64(24), Value::I32(0xfeed_beef)],
        ),
        Ok(vec![Value::I32(0xfeed_beef)])
    );
    assert_eq!(
        instance.invoke(&mut store, "size64", &[]),
        Ok(vec![Value::I64(1)])
    );
    let vector_value = Value::V128([0xa5; 16]);
    assert_eq!(
        instance.invoke(
            &mut store,
            "vector64",
            &[Value::I64(128), vector_value.clone()],
        ),
        Ok(vec![vector_value])
    );
}

#[test]
fn tail_calls_reuse_the_current_activation() {
    let mut module = Module {
        types: vec![function_type(&[I32], &[I32])],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    simple(0x45),
                    Instruction::If {
                        block_type: BlockType::Value(I32),
                        then_instructions: vec![Instruction::I32Constant(0)],
                        else_instructions: vec![
                            Instruction::LocalGet(LocalIndex::new(0)),
                            Instruction::I32Constant(1),
                            simple(0x6b),
                            Instruction::ReturnCall(FunctionIndex::new(0)),
                        ],
                    },
                ],
            ),
            function(0, vec![Instruction::LocalGet(LocalIndex::new(0))]),
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::I32Constant(0),
                    Instruction::ReturnCallIndirect {
                        type_index: TypeIndex::new(0),
                        table_index: TableIndex::new(0),
                    },
                ],
            ),
            function(
                0,
                vec![
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::ReferenceFunction(FunctionIndex::new(1)),
                    Instruction::ReturnCallReference(TypeIndex::new(0)),
                ],
            ),
        ],
        tables: vec![TableType {
            limits: Limits::new(1, Some(1)).unwrap(),
            index_type: IndexType::I32,
            element_type: ReferenceType::FUNC_REF,
        }],
        elements: vec![ElementSegment {
            reference_type: ReferenceType::FUNC_REF,
            legacy_function_indices: true,
            initializers: vec![vec![Instruction::ReferenceFunction(FunctionIndex::new(1))]],
            mode: ElementMode::Active {
                table: TableIndex::new(0),
                offset: vec![Instruction::I32Constant(0)],
            },
        }],
        ..Module::default()
    };
    exported_function(&mut module, "countdown", 0);
    exported_function(&mut module, "indirect", 2);
    exported_function(&mut module, "reference", 3);
    let mut store = Store::new(RuntimeConfig {
        max_call_depth: 1,
        ..RuntimeConfig::default()
    });
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "countdown", &[Value::I32(10_000)]),
        Ok(vec![Value::I32(0)])
    );
    assert_eq!(
        instance.invoke(&mut store, "indirect", &[Value::I32(17)]),
        Ok(vec![Value::I32(17)])
    );
    assert_eq!(
        instance.invoke(&mut store, "reference", &[Value::I32(23)]),
        Ok(vec![Value::I32(23)])
    );
}

#[test]
fn catches_tagged_exceptions_and_preserves_exception_references() {
    let exnref = ValueType::Reference(ReferenceType::EXN_REF);
    let mut module = Module {
        types: vec![
            function_type(&[I32], &[]),
            function_type(&[], &[I32]),
            function_type(&[], &[]),
        ],
        tags: vec![Tag {
            type_index: TypeIndex::new(0),
        }],
        functions: vec![
            function(
                1,
                vec![Instruction::TryTable {
                    block_type: BlockType::Value(I32),
                    catches: vec![CatchClause::Catch {
                        tag: TagIndex::new(0),
                        label: LabelIndex::new(0),
                    }],
                    body: vec![
                        Instruction::I32Constant(42),
                        Instruction::Throw(TagIndex::new(0)),
                    ],
                }],
            ),
            function(
                2,
                vec![
                    Instruction::Block(
                        BlockType::Value(exnref),
                        vec![Instruction::TryTable {
                            block_type: BlockType::Value(exnref),
                            catches: vec![CatchClause::CatchAllRef {
                                label: LabelIndex::new(0),
                            }],
                            body: vec![
                                Instruction::I32Constant(7),
                                Instruction::Throw(TagIndex::new(0)),
                            ],
                        }],
                    ),
                    Instruction::ThrowReference,
                ],
            ),
        ],
        ..Module::default()
    };
    exported_function(&mut module, "caught", 0);
    exported_function(&mut module, "rethrow", 1);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "caught", &[]),
        Ok(vec![Value::I32(42)])
    );
    assert!(matches!(
        instance.invoke(&mut store, "rethrow", &[]),
        Err(Trap::UncaughtException(exception))
            if exception.payload() == [Value::I32(7)]
    ));
}

#[test]
fn compact_bytecode_matches_the_ast_reference_for_randomized_numeric_vectors_and_traps() {
    let mut state = 0x6d2b_79f5_u32;
    let mut body = vec![Instruction::LocalGet(LocalIndex::new(0))];
    for _ in 0..64 {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        body.push(Instruction::I32Constant(i32::from_ne_bytes(
            state.to_ne_bytes(),
        )));
        let opcode = [0x6a, 0x6c, 0x73][state as usize % 3];
        body.push(Instruction::Simple(SimpleOpcode::new(opcode).unwrap()));
    }
    let mut module = Module {
        types: vec![function_type(&[I32], &[I32])],
        functions: vec![function(0, body)],
        ..Module::default()
    };
    exported_function(&mut module, "mix", 0);
    let mut setup = Store::default();
    let instance = instantiate(module, &mut setup);
    let Extern::Function(mix_function) = instance.export("mix").unwrap() else {
        panic!("mix must be a function")
    };

    for input in 0..256_u32 {
        let mut compact_store = Store::default();
        compact_store.set_fuel(1_000);
        let compact = mix_function.call(&mut compact_store, &[Value::I32(input)]);
        let mut reference_store = Store::default();
        reference_store.set_fuel(1_000);
        let reference = crate::interpreter::invoke_function_ast(
            &mix_function,
            &mut reference_store,
            &[Value::I32(input)],
        );
        assert_eq!(compact, reference, "input {input}");
        assert_eq!(
            compact_store.fuel(),
            reference_store.fuel(),
            "input {input}"
        );
    }

    let mut trap_module = Module {
        types: vec![function_type(&[], &[I32])],
        functions: vec![function(
            0,
            vec![
                Instruction::I32Constant(1),
                Instruction::I32Constant(0),
                Instruction::Simple(SimpleOpcode::new(0x6d).unwrap()),
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut trap_module, "divide", 0);
    let instance = instantiate(trap_module, &mut setup);
    let Extern::Function(function) = instance.export("divide").unwrap() else {
        panic!("divide must be a function")
    };
    let mut compact_store = Store::default();
    let mut reference_store = Store::default();
    assert_eq!(
        function.call(&mut compact_store, &[]),
        crate::interpreter::invoke_function_ast(&function, &mut reference_store, &[])
    );
}

#[test]
fn decodes_validates_and_executes_an_m4_binary() {
    let bytes = [
        0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, // header
        1, 6, 1, 0x60, 0, 2, 0x7f, 0x7f, // type () -> (i32, i32)
        3, 2, 1, 0, // function type 0
        7, 8, 1, 4, b'p', b'a', b'i', b'r', 0, 0, // export function
        10, 10, 1, 8, 0, 0x41, 0x80, 0x01, 0xc0, 0x41, 2, 0x0b, // body
    ];
    let module = wasmd_binary::decode_module(&bytes).expect("M4 binary decodes");
    let validated = ValidatedModule::new(module).expect("M4 binary validates");
    let mut store = Store::default();
    let instance = Instance::instantiate(validated, &Linker::new(), &mut store).unwrap();
    assert_eq!(
        instance.invoke(&mut store, "pair", &[]),
        Ok(vec![Value::from_i32(-128), Value::I32(2)])
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn executes_m7_struct_array_i31_casts_and_collects_cycles() {
    let nullable = |index| {
        ValueType::Reference(ReferenceType::new(
            true,
            HeapType::Concrete(TypeIndex::new(index)),
        ))
    };
    let field = |storage_type, mutable| FieldType {
        storage_type,
        mutable,
    };
    let mut module = Module {
        types: vec![
            function_type(&[], &[I32]),
            SubType::final_composite(CompositeType::Struct(vec![
                field(StorageType::Value(I32), true),
                field(StorageType::I8, true),
            ])),
            SubType::final_composite(CompositeType::Array(field(StorageType::Value(I32), true))),
            SubType::final_composite(CompositeType::Struct(vec![field(
                StorageType::Value(nullable(3)),
                true,
            )])),
            function_type(&[], &[nullable(3)]),
        ],
        functions: vec![
            Function {
                type_index: TypeIndex::new(0),
                locals: vec![wasmd_types::LocalDeclaration {
                    count: 1,
                    value_type: nullable(1),
                }],
                body: vec![
                    Instruction::I32Constant(1),
                    Instruction::I32Constant(0x180),
                    Instruction::StructNew(TypeIndex::new(1)),
                    Instruction::LocalSet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::I32Constant(42),
                    Instruction::StructSet {
                        type_index: TypeIndex::new(1),
                        field_index: 0,
                    },
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::ReferenceTest(ReferenceType::new(
                        false,
                        HeapType::Concrete(TypeIndex::new(1)),
                    )),
                    simple(0x1a),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::ReferenceCast(ReferenceType::new(
                        false,
                        HeapType::Concrete(TypeIndex::new(1)),
                    )),
                    simple(0x1a),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::StructGet {
                        type_index: TypeIndex::new(1),
                        field_index: 0,
                        signedness: None,
                    },
                ],
            },
            Function {
                type_index: TypeIndex::new(0),
                locals: vec![wasmd_types::LocalDeclaration {
                    count: 1,
                    value_type: nullable(2),
                }],
                body: vec![
                    Instruction::I32Constant(3),
                    Instruction::ArrayNewDefault(TypeIndex::new(2)),
                    Instruction::LocalSet(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::I32Constant(1),
                    Instruction::I32Constant(77),
                    Instruction::ArraySet(TypeIndex::new(2)),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::I32Constant(1),
                    Instruction::ArrayGet {
                        type_index: TypeIndex::new(2),
                        signedness: None,
                    },
                ],
            },
            function(
                0,
                vec![
                    Instruction::I32Constant(-1),
                    Instruction::ReferenceI31,
                    Instruction::I31Get(wasmd_types::Signedness::Signed),
                ],
            ),
            Function {
                type_index: TypeIndex::new(4),
                locals: vec![wasmd_types::LocalDeclaration {
                    count: 1,
                    value_type: nullable(3),
                }],
                body: vec![
                    Instruction::StructNewDefault(TypeIndex::new(3)),
                    Instruction::LocalTee(LocalIndex::new(0)),
                    Instruction::LocalGet(LocalIndex::new(0)),
                    Instruction::StructSet {
                        type_index: TypeIndex::new(3),
                        field_index: 0,
                    },
                    Instruction::LocalGet(LocalIndex::new(0)),
                ],
            },
            function(
                0,
                vec![
                    Instruction::ReferenceFunction(FunctionIndex::new(2)),
                    Instruction::CallReference(TypeIndex::new(0)),
                ],
            ),
        ],
        ..Module::default()
    };
    exported_function(&mut module, "struct", 0);
    exported_function(&mut module, "array", 1);
    exported_function(&mut module, "i31", 2);
    exported_function(&mut module, "cycle", 3);
    exported_function(&mut module, "call_ref", 4);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "struct", &[]),
        Ok(vec![Value::I32(42)])
    );
    assert_eq!(
        instance.invoke(&mut store, "array", &[]),
        Ok(vec![Value::I32(77)])
    );
    assert_eq!(
        instance.invoke(&mut store, "i31", &[]),
        Ok(vec![Value::I32(u32::MAX)])
    );
    assert_eq!(
        instance.invoke(&mut store, "call_ref", &[]),
        Ok(vec![Value::I32(u32::MAX)])
    );
    let root = instance.invoke(&mut store, "cycle", &[]).unwrap();
    assert!(store.gc_object_count() > 0);
    assert!(store.collect_gc() > 0);
    drop(root);
    assert_eq!(store.collect_gc(), 0);
}

#[test]
fn evaluates_m7_gc_extended_constant_expressions() {
    let concrete = ValueType::Reference(ReferenceType::new(
        false,
        HeapType::Concrete(TypeIndex::new(1)),
    ));
    let mut module = Module {
        types: vec![
            function_type(&[], &[I32]),
            SubType::final_composite(CompositeType::Struct(vec![FieldType {
                storage_type: StorageType::Value(I32),
                mutable: false,
            }])),
        ],
        globals: vec![Global {
            global_type: GlobalType {
                value_type: concrete,
                mutability: Mutability::Constant,
            },
            initializer: vec![
                Instruction::I32Constant(91),
                Instruction::StructNew(TypeIndex::new(1)),
            ],
        }],
        functions: vec![function(
            0,
            vec![
                Instruction::GlobalGet(GlobalIndex::new(0)),
                Instruction::StructGet {
                    type_index: TypeIndex::new(1),
                    field_index: 0,
                    signedness: None,
                },
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "constant", 0);
    let mut store = Store::default();
    let instance = instantiate(module, &mut store);
    assert_eq!(
        instance.invoke(&mut store, "constant", &[]),
        Ok(vec![Value::I32(91)])
    );
}

#[test]
fn explicit_continuation_preserves_deep_calls_without_replay_or_store_copies() {
    let starts = Arc::new(AtomicU32::new(0));
    let polls = Arc::new(AtomicU32::new(0));
    let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (host_starts, host_polls, host_ready) = (starts.clone(), polls.clone(), ready.clone());
    let mut linker = Linker::new();
    linker.define(
        "host",
        "wait",
        Extern::Function(crate::FunctionHandle::host_resumable(
            FunctionType {
                parameters: Vec::new(),
                results: vec![I32],
            },
            move |_| {
                host_starts.fetch_add(1, Ordering::SeqCst);
                let (polls, ready) = (host_polls.clone(), host_ready.clone());
                Box::new(move |_| {
                    polls.fetch_add(1, Ordering::SeqCst);
                    if ready.load(Ordering::SeqCst) {
                        Poll::Ready(Ok(vec![Value::I32(42)]))
                    } else {
                        Poll::Pending
                    }
                })
            },
        )),
    );
    let mut module = Module {
        types: vec![function_type(&[], &[I32]), function_type(&[I32], &[I32])],
        imports: vec![Import {
            module: "host".into(),
            name: "wait".into(),
            description: ImportDescription::Function(TypeIndex::new(0)),
        }],
        functions: vec![function(
            1,
            vec![
                Instruction::LocalGet(LocalIndex::new(0)),
                Instruction::Simple(SimpleOpcode::new(0x45).unwrap()),
                Instruction::If {
                    block_type: BlockType::Value(I32),
                    then_instructions: vec![Instruction::Call(FunctionIndex::new(0))],
                    else_instructions: vec![
                        Instruction::LocalGet(LocalIndex::new(0)),
                        Instruction::I32Constant(1),
                        Instruction::Simple(SimpleOpcode::new(0x6b).unwrap()),
                        Instruction::Call(FunctionIndex::new(1)),
                        Instruction::I32Constant(1),
                        Instruction::Simple(SimpleOpcode::new(0x6a).unwrap()),
                    ],
                },
            ],
        )],
        ..Module::default()
    };
    exported_function(&mut module, "deep", 1);
    let mut store = Store::new(RuntimeConfig {
        max_call_depth: 12_000,
        ..RuntimeConfig::default()
    });
    store.set_fuel(500_000);
    let instance =
        Instance::instantiate(ValidatedModule::new(module).unwrap(), &linker, &mut store).unwrap();
    let mut call =
        crate::CoreContinuation::new(instance.function(1).unwrap(), vec![Value::I32(10_000)])
            .unwrap();
    assert!(call.resume(&mut store).is_pending());
    let fuel = store.fuel();
    assert!(call.resume(&mut store).is_pending());
    assert_eq!(
        store.fuel(),
        fuel,
        "pending polls do not replay metered instructions"
    );
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    ready.store(true, Ordering::SeqCst);
    assert_eq!(
        call.resume(&mut store),
        Poll::Ready(Ok(vec![Value::I32(10_042)]))
    );
    assert_eq!(polls.load(Ordering::SeqCst), 3);
    assert!(matches!(
        call.resume(&mut store),
        Poll::Ready(Err(Trap::Host(_)))
    ));
    assert_eq!(
        instance.invoke(&mut store, "deep", &[Value::I32(1)]),
        Ok(vec![Value::I32(43)])
    );
}

#[test]
fn explicit_continuation_cancellation_and_drop_release_host_state() {
    struct Release(Arc<AtomicU32>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let releases = Arc::new(AtomicU32::new(0));
    let host_releases = releases.clone();
    let function = crate::FunctionHandle::host_resumable(
        FunctionType {
            parameters: Vec::new(),
            results: Vec::new(),
        },
        move |_| {
            let release = Release(host_releases.clone());
            Box::new(move |_| {
                let _keep = &release;
                Poll::Pending
            })
        },
    );
    let mut store = Store::new(RuntimeConfig {
        max_call_depth: 1,
        ..RuntimeConfig::default()
    });
    let mut first = crate::CoreContinuation::new(function.clone(), Vec::new()).unwrap();
    let mut second = crate::CoreContinuation::new(function, Vec::new()).unwrap();
    assert!(first.resume(&mut store).is_pending());
    assert!(
        second.resume(&mut store).is_pending(),
        "parked depth must not charge another call"
    );
    drop(first);
    assert_eq!(releases.load(Ordering::SeqCst), 1);
    store.cancellation_handle().cancel();
    assert_eq!(second.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
    assert_eq!(releases.load(Ordering::SeqCst), 2);
}

#[test]
fn explicit_continuation_rejects_a_cloned_store_budget() {
    let function = crate::FunctionHandle::host_resumable(
        FunctionType {
            parameters: Vec::new(),
            results: Vec::new(),
        },
        |_| Box::new(|_| Poll::Pending),
    );
    let mut store = Store::default();
    store.set_fuel(10);
    let mut call = crate::CoreContinuation::new(function, Vec::new()).unwrap();
    assert!(call.resume(&mut store).is_pending());
    let mut other = store.clone();
    assert!(
        matches!(call.resume(&mut other), Poll::Ready(Err(Trap::Host(message))) if message.contains("different Store"))
    );
    assert_eq!(other.fuel(), store.fuel());
}

#[test]
fn explicit_continuation_retains_exception_handlers_across_nested_suspension() {
    let mut linker = Linker::new();
    linker.define(
        "host",
        "yield",
        Extern::Function(crate::FunctionHandle::host_resumable(
            FunctionType {
                parameters: Vec::new(),
                results: Vec::new(),
            },
            |_| {
                let mut suspended = false;
                Box::new(move |_| {
                    if std::mem::replace(&mut suspended, true) {
                        Poll::Ready(Ok(Vec::new()))
                    } else {
                        Poll::Pending
                    }
                })
            },
        )),
    );
    let module = Module {
        types: vec![
            function_type(&[], &[]),
            function_type(&[I32], &[]),
            function_type(&[], &[I32]),
        ],
        imports: vec![Import {
            module: "host".into(),
            name: "yield".into(),
            description: ImportDescription::Function(TypeIndex::new(0)),
        }],
        tags: vec![Tag {
            type_index: TypeIndex::new(1),
        }],
        functions: vec![
            function(
                0,
                vec![
                    Instruction::Call(FunctionIndex::new(0)),
                    Instruction::I32Constant(42),
                    Instruction::Throw(TagIndex::new(0)),
                ],
            ),
            function(
                2,
                vec![Instruction::TryTable {
                    block_type: BlockType::Value(I32),
                    catches: vec![CatchClause::Catch {
                        tag: TagIndex::new(0),
                        label: LabelIndex::new(0),
                    }],
                    body: vec![
                        Instruction::Call(FunctionIndex::new(1)),
                        Instruction::Simple(SimpleOpcode::new(0).unwrap()),
                    ],
                }],
            ),
        ],
        ..Module::default()
    };
    let mut store = Store::default();
    let instance =
        Instance::instantiate(ValidatedModule::new(module).unwrap(), &linker, &mut store).unwrap();
    let mut call = crate::CoreContinuation::new(instance.function(2).unwrap(), Vec::new()).unwrap();
    assert!(call.resume(&mut store).is_pending());
    assert_eq!(
        call.resume(&mut store),
        Poll::Ready(Ok(vec![Value::I32(42)]))
    );
}
