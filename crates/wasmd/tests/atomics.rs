//! M21.2 instruction matrix, traps and concurrent ordering regressions.
use std::sync::{Arc, Barrier};
use wasmd::{
    Config, Engine, ExecutionBackend, Extern, Instance, Linker, Memory, RuntimeConfig, Store, Trap,
    Value, WasmFeature, WasmFeatures,
};

fn engine(backend: ExecutionBackend) -> Engine {
    Engine::new(
        &Config::new()
            .with_wasm_features(WasmFeatures::ALL)
            .with_execution_backend(backend),
    )
}

fn memory(instance: &Instance) -> Memory {
    let Some(Extern::Memory(memory)) = instance.export("memory") else {
        panic!("memory export")
    };
    memory
}

fn integer(wide: bool, value: u64) -> Value {
    if wide {
        Value::I64(value)
    } else {
        Value::I32(u32::try_from(value & u64::from(u32::MAX)).unwrap())
    }
}

// Independent opcode/name/width table: do not generate expected values from AtomicOpcode.
const SHAPES: [(&str, u32, &str); 7] = [
    ("i32", 4, ""),
    ("i64", 8, ""),
    ("i32", 1, "8"),
    ("i32", 2, "16"),
    ("i64", 1, "8"),
    ("i64", 2, "16"),
    ("i64", 4, "32"),
];
const OPS: [(&str, u32); 9] = [
    ("load", 0x10),
    ("store", 0x17),
    ("add", 0x1e),
    ("sub", 0x25),
    ("and", 0x2c),
    ("or", 0x33),
    ("xor", 0x3a),
    ("xchg", 0x41),
    ("cmpxchg", 0x48),
];

fn instruction(ty: &str, packed: &str, op: &str) -> String {
    let suffix = if packed.is_empty() || op == "store" {
        ""
    } else {
        "_u"
    };
    if op == "load" || op == "store" {
        format!("{ty}.atomic.{op}{packed}{suffix}")
    } else {
        format!("{ty}.atomic.rmw{packed}.{op}{suffix}")
    }
}

#[allow(clippy::too_many_lines)]
fn matrix(backend: ExecutionBackend) {
    let e = engine(backend);
    for address64 in [false, true] {
        for shared in [false, true] {
            let address = if address64 { "i64" } else { "i32" };
            let qualifier = if shared { " shared" } else { "" };
            for (op, base) in OPS {
                for (index, (ty, width, packed)) in SHAPES.into_iter().enumerate() {
                    let name = instruction(ty, packed, op);
                    let operands = if op == "load" {
                        0
                    } else if op == "cmpxchg" {
                        2
                    } else {
                        1
                    };
                    let params = format!("{address}{}", format!(" {ty}").repeat(operands));
                    let gets = [
                        "local.get 0",
                        "local.get 0 local.get 1",
                        "local.get 0 local.get 1 local.get 2",
                    ][operands];
                    let result = if op == "store" {
                        String::new()
                    } else {
                        format!("(result {ty})")
                    };
                    let arithmetic_type = if operands == 0 { address } else { ty };
                    let source = format!(
                        "(module (memory (export \"memory\") {address} 1 2{qualifier})
                        (func (export \"run\") (param {params}) {result} {gets} {arithmetic_type}.const 0 {arithmetic_type}.add {name}))"
                    );
                    let bytes = wasmd_text::encode(&source).unwrap();
                    let ast = wasmd_binary::decode_module_with_config(
                        &bytes,
                        wasmd::DecoderConfig {
                            features: WasmFeatures::ALL,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                    let wasmd_types::Instruction::AtomicMemory { opcode, .. } =
                        ast.functions[0].body.last().unwrap()
                    else {
                        panic!("atomic AST")
                    };
                    assert_eq!(
                        u32::from(opcode.byte()),
                        base + u32::try_from(index).unwrap(),
                        "{name}"
                    );
                    assert_eq!(opcode.width(), width, "{name}");
                    let module = e.compile(&bytes).unwrap();
                    #[cfg(feature = "cranelift")]
                    if backend == ExecutionBackend::Cranelift {
                        assert_eq!(module.backend_coverage().hybrid_functions(), 1);
                        assert_eq!(module.backend_coverage().native_functions(), 0);
                    }
                    let mut store = e.new_store();
                    let instance = e.instantiate(&module, &Linker::new(), &mut store).unwrap();
                    let memory = memory(&instance);
                    let mut initial = [0xa5; 24];
                    initial[8..16].copy_from_slice(&0xfedc_ba98_7654_32ff_u64.to_le_bytes());
                    memory.write(0, &initial).unwrap();
                    let mask = u64::MAX >> ((8 - width) * 8);
                    let old = 0xfedc_ba98_7654_32ff_u64 & mask;
                    // Low byte differs from the old value, so even 8-bit CAS must
                    // actually write to prove that high expected bits were truncated.
                    let value = 0xdead_beef_1234_0001_u64;
                    let expected = if width < if ty == "i64" { 8 } else { 4 } {
                        old | (1_u64 << (width * 8))
                    } else {
                        old
                    };
                    let mut args = vec![integer(address64, 8)];
                    if op == "cmpxchg" {
                        args.push(integer(ty == "i64", expected));
                    }
                    if operands != 0 {
                        args.push(integer(ty == "i64", value));
                    }
                    let returned = instance.invoke(&mut store, "run", &args).unwrap();
                    assert_eq!(
                        returned,
                        if op == "store" {
                            vec![]
                        } else {
                            vec![integer(ty == "i64", old)]
                        },
                        "{name}"
                    );
                    let changed = match op {
                        "load" => old,
                        "store" | "xchg" | "cmpxchg" => value,
                        "add" => old.wrapping_add(value),
                        "sub" => old.wrapping_sub(value),
                        "and" => old & value,
                        "or" => old | value,
                        "xor" => old ^ value,
                        _ => unreachable!(),
                    } & mask;
                    let width = usize::try_from(width).unwrap();
                    initial[8..8 + width].copy_from_slice(&changed.to_le_bytes()[..width]);
                    let mut actual = [0; 24];
                    memory.read(0, &mut actual).unwrap();
                    assert_eq!(
                        actual, initial,
                        "{name} address64={address64} shared={shared}"
                    );
                    if op == "cmpxchg" {
                        args[1] = integer(ty == "i64", changed.wrapping_add(1));
                        assert_eq!(
                            instance.invoke(&mut store, "run", &args).unwrap(),
                            vec![integer(ty == "i64", changed)]
                        );
                        memory.read(0, &mut actual).unwrap();
                        assert_eq!(actual, initial, "failed CAS must not write");
                    }
                }
            }
        }
    }
}

#[test]
fn all_63_memory_opcodes_match_width_type_and_arithmetic() {
    matrix(ExecutionBackend::Interpreter);
}

#[cfg(feature = "cranelift")]
#[test]
fn hybrid_bridge_executes_all_63_atomic_opcodes() {
    matrix(ExecutionBackend::Cranelift);
}

#[test]
fn atomics_are_independent_from_shared_memory_and_default_profile() {
    let source = "(module (memory 1) (func i32.const 0 i32.atomic.load drop atomic.fence))";
    for features in [
        WasmFeatures::CORE_3,
        WasmFeatures::CORE_3.with(WasmFeature::SharedMemory),
    ] {
        assert!(
            Engine::new(&Config::new().with_wasm_features(features))
                .compile_text(source)
                .unwrap_err()
                .message()
                .contains("atomics")
        );
    }
    let e = Engine::new(
        &Config::new().with_wasm_features(WasmFeatures::EMPTY.with(WasmFeature::Atomics)),
    );
    let module = e.compile_text(source).unwrap();
    assert_eq!(
        module.required_features(),
        WasmFeatures::EMPTY.with(WasmFeature::Atomics)
    );
    assert!(e.deserialize(&module.serialize()).is_ok());
    assert!(Engine::default().deserialize(&module.serialize()).is_err());
    assert_eq!(WasmFeatures::default().bits(), 0x3fff);
    for source in [
        "(module (memory 1 1 shared) (func i32.const 0 i32.const 0 memory.atomic.notify drop))",
        "(module (memory 1 1 shared) (func i32.const 0 i32.const 0 i64.const 0 memory.atomic.wait32 drop))",
    ] {
        assert!(
            Engine::new(
                &Config::new()
                    .with_wasm_features(WasmFeatures::ALL.without(WasmFeature::AtomicWaitNotify))
            )
            .compile_text(source)
            .is_err()
        );
    }
}

#[test]
fn validation_rejects_bad_alignments_indices_types_and_constant_expressions() {
    let e = engine(ExecutionBackend::Interpreter);
    for source in [
        "(module (memory 1) (func i32.const 0 i32.atomic.load align=1 drop))",
        "(module (memory 1) (func i32.const 0 i32.atomic.load align=8 drop))",
        "(module (func i32.const 0 i32.atomic.load drop))",
        "(module (memory 1) (func i64.const 0 i32.atomic.load drop))",
        "(module (memory 1) (func i32.const 0 i64.const 1 i32.atomic.store))",
        "(module (memory 1) (func i32.const 0 i32.atomic.load offset=4294967296 drop))",
        "(module (memory 1) (func i32.const 0 i32.atomic.load 1 drop))",
        "(module (global i32 (atomic.fence) (i32.const 0)))",
    ] {
        assert!(e.compile_text(source).is_err(), "{source}");
    }
}

#[test]
fn effective_address_alignment_bounds_and_overflow_trap_without_writes() {
    let e = engine(ExecutionBackend::Interpreter);
    let module = e.compile_text(r#"(module (memory (export "memory") i64 1 2 shared)
        (func (export "store") (param i64) local.get 0 i32.const 42 i32.atomic.store)
        (func (export "overflow") (param i64) local.get 0 i32.const 42 i32.atomic.store offset=18446744073709551615)
        (func (export "offset") (param i64) local.get 0 i32.const 42 i32.atomic.store offset=1)
        (func (export "grow") (result i64) i64.const 1 memory.grow))"#).unwrap();
    let mut store = e.new_store();
    let instance = e.instantiate(&module, &Linker::new(), &mut store).unwrap();
    for (function, address, trap) in [
        ("store", 1, Trap::UnalignedAtomic),
        ("store", 65537, Trap::UnalignedAtomic),
        ("store", 65536, Trap::MemoryOutOfBounds),
        ("overflow", 1, Trap::MemoryOutOfBounds),
        ("overflow", 2, Trap::UnalignedAtomic),
        ("offset", 0, Trap::UnalignedAtomic),
    ] {
        assert_eq!(
            instance.invoke(&mut store, function, &[Value::I64(address)]),
            Err(trap)
        );
    }
    assert!(
        instance
            .invoke(&mut store, "offset", &[Value::I64(3)])
            .is_ok()
    );
    let mut bytes = [0; 8];
    memory(&instance).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0, 0, 0, 0, 42, 0, 0, 0]);
    instance.invoke(&mut store, "grow", &[]).unwrap();
    assert!(
        instance
            .invoke(&mut store, "store", &[Value::I64(65536)])
            .is_ok()
    );
}

fn contended_counter(backend: ExecutionBackend) {
    let e = engine(backend);
    let provider = e
        .compile_text("(module (memory (export \"memory\") 1 2 shared))")
        .unwrap();
    let memory = memory(
        &e.instantiate(&provider, &Linker::new(), &mut e.new_store())
            .unwrap(),
    );
    let module = e.compile_text(r#"(module (import "h" "m" (memory 1 2 shared))
        (func (export "inc") (result i32) i32.const 0 i32.const 1 i32.atomic.rmw.add i32.const 0 i32.add)
        (func (export "cas") (result i32) i32.const 4 i32.const 0 i32.const 1 i32.atomic.rmw.cmpxchg i32.const 0 i32.add))"#).unwrap();
    #[cfg(feature = "cranelift")]
    if backend == ExecutionBackend::Cranelift {
        assert_eq!(module.backend_coverage().hybrid_functions(), 2);
    }
    let mut linker = Linker::new();
    linker.define("h", "m", Extern::Memory(memory.clone()));
    let plan = e.preinstantiate(&module, &linker).unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let plan = plan.clone();
            let barrier = barrier.clone();
            let mut store = e.new_store();
            std::thread::spawn(move || {
                let instance = plan.instantiate(&mut store).unwrap();
                barrier.wait();
                let won = instance.invoke(&mut store, "cas", &[]).unwrap() == vec![Value::I32(0)];
                let tickets: Vec<_> = (0..200)
                    .map(|_| {
                        let Value::I32(old) = instance.invoke(&mut store, "inc", &[]).unwrap()[0]
                        else {
                            panic!("i32")
                        };
                        old
                    })
                    .collect();
                (won, tickets)
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|(won, _)| *won).count(), 1);
    let mut tickets: Vec<_> = results
        .into_iter()
        .flat_map(|(_, tickets)| tickets)
        .collect();
    tickets.sort_unstable();
    assert_eq!(tickets, (0..1600).collect::<Vec<_>>());
    let mut bytes = [0; 4];
    memory.read(0, &mut bytes).unwrap();
    assert_eq!(u32::from_le_bytes(bytes), 1600);
}

#[test]
fn contended_rmw_never_loses_updates_and_cas_has_one_winner() {
    contended_counter(ExecutionBackend::Interpreter);
}
#[cfg(feature = "cranelift")]
#[test]
fn hybrid_contended_rmw_and_cas() {
    contended_counter(ExecutionBackend::Cranelift);
}

#[test]
fn fuel_and_cancellation_prevent_atomic_side_effects() {
    let e = engine(ExecutionBackend::Interpreter);
    let module = e.compile_text("(module (memory (export \"memory\") 1 1 shared) (func (export \"run\") i32.const 0 i32.const 1 i32.atomic.rmw.add drop atomic.fence))").unwrap();
    let mut store = e.new_store();
    let instance = e.instantiate(&module, &Linker::new(), &mut store).unwrap();
    // Function entry and the two constants consume three units before the RMW.
    store.set_fuel(3);
    assert_eq!(
        instance.invoke(&mut store, "run", &[]),
        Err(Trap::OutOfFuel)
    );
    let mut bytes = [0; 4];
    memory(&instance).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0; 4]);
    let mut cancelled = Store::new(RuntimeConfig::default());
    cancelled.cancellation_handle().cancel();
    assert_eq!(
        instance.invoke(&mut cancelled, "run", &[]),
        Err(Trap::Cancelled)
    );
    memory(&instance).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0; 4]);
    store.set_fuel(4);
    assert_eq!(
        instance.invoke(&mut store, "run", &[]),
        Err(Trap::OutOfFuel)
    );
    memory(&instance).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [1, 0, 0, 0]);
}

#[test]
fn fence_without_memory_is_metered_and_requires_its_feature() {
    let e = engine(ExecutionBackend::Interpreter);
    let module = e
        .compile_text("(module (func (export \"fence\") atomic.fence))")
        .unwrap();
    assert_eq!(
        module.required_features(),
        WasmFeatures::EMPTY.with(WasmFeature::Atomics)
    );
    let mut store = e.new_store();
    let instance = e.instantiate(&module, &Linker::new(), &mut store).unwrap();
    store.set_fuel(0);
    assert_eq!(
        instance.invoke(&mut store, "fence", &[]),
        Err(Trap::OutOfFuel)
    );
    store.set_fuel(1);
    assert_eq!(
        instance.invoke(&mut store, "fence", &[]),
        Err(Trap::OutOfFuel)
    );
    // One entry checkpoint plus one fence checkpoint.
    store.set_fuel(2);
    assert_eq!(instance.invoke(&mut store, "fence", &[]), Ok(vec![]));
    assert_eq!(store.fuel(), Some(0));
}

#[test]
fn cross_memory_store_buffering_never_observes_two_old_values() {
    let e = engine(ExecutionBackend::Interpreter);
    let provider = e
        .compile_text("(module (memory (export \"memory\") 1 1 shared))")
        .unwrap();
    let a = memory(
        &e.instantiate(&provider, &Linker::new(), &mut e.new_store())
            .unwrap(),
    );
    let b = memory(
        &e.instantiate(&provider, &Linker::new(), &mut e.new_store())
            .unwrap(),
    );
    assert!(!a.same(&b));
    let module = e.compile_text(r#"(module
        (import "h" "a" (memory $a 1 1 shared))
        (import "h" "b" (memory $b 1 1 shared))
        (func (export "left") (result i32)
            i32.const 0 i32.const 1 i32.atomic.store $a atomic.fence i32.const 0 i32.atomic.load $b)
        (func (export "right") (result i32)
            i32.const 0 i32.const 1 i32.atomic.store $b atomic.fence i32.const 0 i32.atomic.load $a))"#).unwrap();
    assert_eq!(
        module.required_features(),
        WasmFeatures::EMPTY
            .with(WasmFeature::MultiMemory)
            .with(WasmFeature::SharedMemory)
            .with(WasmFeature::Atomics)
    );
    let mut linker = Linker::new();
    linker.define("h", "a", Extern::Memory(a.clone()));
    linker.define("h", "b", Extern::Memory(b.clone()));
    let plan = e.preinstantiate(&module, &linker).unwrap();
    let barrier = Arc::new(Barrier::new(3));
    let threads: Vec<_> = ["left", "right"]
        .into_iter()
        .map(|name| {
            let barrier = barrier.clone();
            let plan = plan.clone();
            let mut store = e.new_store();
            std::thread::spawn(move || {
                let instance = plan.instantiate(&mut store).unwrap();
                (0..500)
                    .map(|_| {
                        barrier.wait();
                        let value = instance.invoke(&mut store, name, &[]).unwrap();
                        barrier.wait();
                        value
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    for _ in 0..500 {
        a.write(0, &[0; 4]).unwrap();
        b.write(0, &[0; 4]).unwrap();
        barrier.wait();
        barrier.wait();
    }
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    for (left, right) in results[0].iter().zip(&results[1]) {
        assert!(left != &[Value::I32(0)] || right != &[Value::I32(0)]);
    }
}

#[test]
fn atomic_snapshot_mutation_detaches_only_the_restored_memory() {
    let e = engine(ExecutionBackend::Interpreter);
    let module = e
        .compile_text(
            r#"(module (memory (export "memory") 1 1)
        (func (export "increment") (result i32) i32.const 0 i32.const 1 i32.atomic.rmw.add))"#,
        )
        .unwrap();
    let image = e
        .preinstantiate(&module, &Linker::new())
        .unwrap()
        .snapshot(&e.new_store(), wasmd::SnapshotConfig { max_bytes: 100_000 })
        .unwrap();
    let mut store = e.new_store();
    let a = image.restore(&mut store).unwrap();
    let b = image.restore(&mut e.new_store()).unwrap();
    assert_eq!(
        a.invoke(&mut store, "increment", &[]).unwrap(),
        vec![Value::I32(0)]
    );
    let mut bytes = [0; 4];
    memory(&b).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [0; 4]);
    memory(&a).read(0, &mut bytes).unwrap();
    assert_eq!(bytes, [1, 0, 0, 0]);
}
