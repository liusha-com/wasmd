//! Release gates. Trust is restricted to ephemeral keys signing compiler-produced test artifacts.
use std::fmt::Write as _;
use wasmd::{Config, Engine, ExecutionBackend, Linker, Module, Value};

mod atomics;
mod locations;

fn engine(backend: ExecutionBackend) -> Engine {
    Engine::new(&Config::new().with_execution_backend(backend))
}

fn restore(runner: &Engine, module: &Module) -> Module {
    let (key, _) = wasmd::cranelift::CacheSigningKey::generate().unwrap();
    let trust = super::test_embedding_trust(key.public_key());
    runner
        .deserialize_native(
            &module.serialize_native(&key).unwrap(),
            module.bytes(),
            &trust,
        )
        .unwrap()
}

fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn seeded_expressions_match_interpreter_jit_and_signed_code_at_every_fuel_boundary() {
    let engines = [
        engine(ExecutionBackend::Interpreter),
        engine(ExecutionBackend::Cranelift),
        engine(ExecutionBackend::Cranelift),
    ];
    let mut seed = 0x1905_2026_u64;
    // 24 generated bodies x 8 edge/random vectors x every fuel boundary x 3 backends.
    for case in 0..24 {
        let width = if case % 2 == 0 { "i32" } else { "i64" };
        let mut body = "local.get 0".to_owned();
        let operations = 1 + case % 10;
        for _ in 0..operations {
            let index = next(&mut seed) % 4;
            let opcode = ["add", "sub", "mul"][usize::try_from(next(&mut seed) % 3).unwrap()];
            write!(body, " local.get {index} {width}.{opcode}").unwrap();
        }
        let wat = format!(
            "(module (func (export \"run\") (param {width} {width} {width} {width}) (result {width}) {body}))"
        );
        let interpreted = engines[0].compile_text(&wat).unwrap();
        let compiled = engines[1].compile(interpreted.bytes()).unwrap();
        assert_eq!(compiled.backend_coverage().native_functions(), 1);
        let cached = restore(&engines[2], &compiled);
        let modules = [interpreted, compiled, cached];
        let cost = 2 + 2 * operations;
        for vector in 0..8 {
            let args: Vec<_> = (0..4)
                .map(|parameter| {
                    let bits = match vector {
                        0 => 0,
                        1 => u64::MAX,
                        2 => 1_u64 << (if width == "i32" { 31 } else { 63 }),
                        3 => (1_u64 << (if width == "i32" { 31 } else { 63 })) - 1 + parameter,
                        _ => next(&mut seed),
                    };
                    if width == "i32" {
                        Value::I32(u32::try_from(bits & u64::from(u32::MAX)).unwrap())
                    } else {
                        Value::I64(bits)
                    }
                })
                .collect();
            for fuel in (0..=cost).chain([cost + 7]) {
                let mut outcomes = Vec::new();
                for (runner, module) in engines.iter().zip(&modules) {
                    let mut store = runner.new_store();
                    let instance = runner
                        .instantiate(module, &Linker::new(), &mut store)
                        .unwrap();
                    store.set_fuel(fuel);
                    store.set_cooperative_yield_interval(std::num::NonZeroU64::new(3));
                    let result = instance.invoke(&mut store, "run", &args);
                    outcomes.push((result, store.fuel(), store.cooperative_yield_count()));
                }
                assert_eq!(
                    outcomes[0], outcomes[1],
                    "JIT case={case} vector={vector} fuel={fuel}"
                );
                assert_eq!(
                    outcomes[0], outcomes[2],
                    "cache case={case} vector={vector} fuel={fuel}"
                );
            }
        }
    }
}

#[test]
fn cached_hybrid_effects_and_traps_match_fuel_and_stack_policies() {
    let wat = r#"(module
        (memory (export "memory") 1)
        (global (export "g") (mut i32) (i32.const 0))
        (func $twice (param i32) (result i32) local.get 0 i32.const 2 i32.mul)
        (func (export "run") (param i32) (result i32)
            local.get 0 call $twice i32.const 1 i32.add global.set 0
            i32.const 0 global.get 0 i32.store
            global.get 0 i32.const 0 i32.div_s))"#;
    for stack in [1, 2, 3, 4, 64] {
        let make_engine = |backend| {
            Engine::new(
                &Config::new()
                    .with_execution_backend(backend)
                    .with_runtime_config(wasmd::RuntimeConfig {
                        max_value_stack: stack,
                        ..wasmd::RuntimeConfig::default()
                    }),
            )
        };
        let engines = [
            make_engine(ExecutionBackend::Interpreter),
            make_engine(ExecutionBackend::Cranelift),
            make_engine(ExecutionBackend::Cranelift),
        ];
        let plain = engines[0].compile_text(wat).unwrap();
        let jit = engines[1].compile(plain.bytes()).unwrap();
        let cached = restore(&engines[2], &jit);
        let modules = [plain, jit, cached];
        for fuel in 0..25 {
            let mut outcomes = Vec::new();
            for (runner, module) in engines.iter().zip(&modules) {
                let mut store = runner.new_store();
                let instance = runner
                    .instantiate(module, &Linker::new(), &mut store)
                    .unwrap();
                store.set_fuel(fuel);
                let result = instance.invoke(&mut store, "run", &[Value::I32(20)]);
                let Some(wasmd::Extern::Global(global)) = instance.export("g") else {
                    panic!("global");
                };
                let Some(wasmd::Extern::Memory(memory)) = instance.export("memory") else {
                    panic!("memory");
                };
                let mut bytes = [0; 4];
                memory.read(0, &mut bytes).unwrap();
                outcomes.push((result, store.fuel(), global.get(), bytes));
            }
            assert_eq!(outcomes[0], outcomes[1], "stack={stack} fuel={fuel}");
            assert_eq!(outcomes[0], outcomes[2], "cached stack={stack} fuel={fuel}");
        }
    }
}

/// System-linked object execution is deliberately separate from signed native-cache loading.
#[test]
fn emitted_aot_object_links_and_executes_the_same_vectors_as_jit_and_interpreter() {
    use crate::{NativeFunction, NativeOp};
    let spec = NativeFunction {
        name: "wasmd_aot_vector".into(),
        parameters: 2,
        operations: vec![
            NativeOp::Parameter(0),
            NativeOp::Parameter(1),
            NativeOp::Multiply,
            NativeOp::Constant(7),
            NativeOp::Add,
        ],
    };
    let object = crate::compile_aot(&spec).unwrap();
    let jit = crate::compile_jit(&spec).unwrap();
    let runner = Engine::default();
    let module = runner.compile_text("(module (func (export \"run\") (param i64 i64) (result i64) local.get 0 local.get 1 i64.mul i64.const 7 i64.add))").unwrap();
    let mut store = runner.new_store();
    let instance = runner
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    let mut seed = 0xa07_1905;
    let mut source = String::from(
        "#include <stdint.h>\nextern uint64_t wasmd_aot_vector(uint64_t, uint64_t);\nint main(void) {\n",
    );
    for _ in 0..256 {
        let a = next(&mut seed);
        let b = next(&mut seed);
        let expected = a.wrapping_mul(b).wrapping_add(7);
        assert_eq!(
            instance
                .invoke(&mut store, "run", &[Value::I64(a), Value::I64(b)])
                .unwrap(),
            vec![Value::I64(expected)]
        );
        assert_eq!(
            jit.call(&[
                i64::from_ne_bytes(a.to_ne_bytes()),
                i64::from_ne_bytes(b.to_ne_bytes())
            ])
            .unwrap()
            .to_ne_bytes(),
            expected.to_ne_bytes()
        );
        writeln!(
            source,
            "if (wasmd_aot_vector(UINT64_C({a}), UINT64_C({b})) != UINT64_C({expected})) return 1;"
        )
        .unwrap();
    }
    source.push_str("return 0;\n}\n");
    let directory = std::env::temp_dir().join(format!(
        "wasmd-aot-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&directory).unwrap();
    let object_path = directory.join("vector.o");
    let source_path = directory.join("runner.c");
    let executable = directory.join(if cfg!(windows) {
        "runner.exe"
    } else {
        "runner"
    });
    std::fs::write(&object_path, object.bytes).unwrap();
    std::fs::write(&source_path, source).unwrap();
    let compiler = cc::Build::new()
        .host(&object.target)
        .target(&object.target)
        .opt_level(0)
        .cargo_metadata(false)
        .try_get_compiler()
        .expect("a host C compiler is required for the AOT release gate");
    let mut command = compiler.to_command();
    command
        .current_dir(&directory)
        .arg(&source_path)
        .arg(&object_path);
    if compiler.is_like_msvc() {
        command.arg(format!("/Fe:{}", executable.display()));
    } else {
        command.arg("-o").arg(&executable);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "AOT link failed in {}: {} {}",
        directory.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = std::process::Command::new(&executable).output().unwrap();
    assert!(output.status.success(), "AOT vectors failed: {output:?}");
    // Only the unique directory created by this test is removed after successful verification.
    std::fs::remove_dir_all(directory).unwrap();
}

mod benchmark;
