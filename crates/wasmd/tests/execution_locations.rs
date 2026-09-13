//! M23.2: exact portable coordinates without trace capture or execution-policy changes.
use std::task::Poll;
use wasmd::{
    Config, CoreContinuation, Engine, ExecutionBackend, ExecutionLocationConfig, Extern, Func,
    FunctionType, Linker, Module, Trap, Value, WasmFeatures,
};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

fn engine(backend: ExecutionBackend, locations: Option<ExecutionLocationConfig>) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_wasm_features(WasmFeatures::ALL)
            .with_execution_locations(locations),
    )
}

fn host_linker() -> Linker {
    let mut linker = Linker::new();
    linker.define(
        "h",
        "wait",
        Extern::Function(Func::host_resumable(
            FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| {
                let mut pending = true;
                Box::new(move |_| {
                    if std::mem::take(&mut pending) {
                        Poll::Pending
                    } else {
                        Poll::Ready(Ok(vec![]))
                    }
                })
            },
        )),
    );
    linker
}

fn assert_site(call: &CoreContinuation, module: &Module, function: usize, pc: u32, opcode: u8) {
    let location = call.location().expect("live Wasm location");
    assert_eq!(location.function_index(), function);
    assert_eq!(location.instruction_index(), Some(pc));
    let offset = module.instruction_offset(&location).expect("matching map");
    assert_eq!(module.bytes()[offset], opcode);
    assert_eq!(module.clone().instruction_offset(&location), Some(offset));
}

#[test]
fn nested_branches_loop_try_table_and_native_fallback_keep_call_sites() {
    for backend in BACKENDS {
        let e = engine(backend, Some(ExecutionLocationConfig::default()));
        let m = e
            .compile_text(
                r#"(module (import "h" "wait" (func $wait))
            (func (export "run") (param i32) (result i32)
                block loop
                    local.get 0 if
                        try_table call $wait end
                    else call $wait end
                end end
                i32.const 20 i32.const 2 i32.mul call $wait i32.const 2 i32.add))"#,
            )
            .unwrap();
        for (condition, first_pc) in [(0, 6), (1, 5)] {
            let mut store = e.new_store();
            store.set_fuel(100);
            let instance = e.instantiate(&m, &host_linker(), &mut store).unwrap();
            let mut call =
                CoreContinuation::new(instance.function(1).unwrap(), vec![Value::I32(condition)])
                    .unwrap();
            let entry = call.location().unwrap();
            assert_eq!(entry.function_index(), 1);
            assert_eq!(entry.instruction_index(), None);
            assert!(m.contains_location(&entry));
            assert!(m.instruction_offset(&entry).is_none());
            assert!(call.resume(&mut store).is_pending());
            assert_site(&call, &m, 1, first_pc, 0x10);
            let fuel = store.fuel();
            let other = e.compile(m.bytes()).unwrap();
            assert!(!other.contains_location(&call.location().unwrap()));
            assert!(
                other
                    .instruction_offset(&call.location().unwrap())
                    .is_none()
            );
            assert_eq!(store.fuel(), fuel, "inspection never charges fuel");
            assert!(call.resume(&mut store).is_pending());
            assert_site(&call, &m, 1, 10, 0x10);
            assert_eq!(
                call.resume(&mut store),
                Poll::Ready(Ok(vec![Value::I32(42)]))
            );
            assert!(call.location().is_none());
        }
    }
}

#[test]
fn direct_indirect_reference_and_tail_calls_report_innermost_live_wasm() {
    for backend in BACKENDS {
        let e = engine(backend, Some(ExecutionLocationConfig::default()));
        for invocation in [
            "call $leaf",
            "i32.const 0 call_indirect (type $t)",
            "ref.func $leaf call_ref $t",
            "return_call $leaf",
            "i32.const 0 return_call_indirect (type $t)",
            "ref.func $leaf return_call_ref $t",
        ] {
            let m = e
                .compile_text(&format!(
                    r#"(module (type $t (func))
                (import "h" "wait" (func $wait))
                (table 1 funcref) (elem (i32.const 0) $leaf)
                (func $leaf (type $t) block call $wait end)
                (func (export "run") {invocation}))"#
                ))
                .unwrap();
            let mut store = e.new_store();
            let instance = e.instantiate(&m, &host_linker(), &mut store).unwrap();
            let mut call = CoreContinuation::new(instance.function(2).unwrap(), vec![]).unwrap();
            assert!(call.resume(&mut store).is_pending());
            assert_site(&call, &m, 1, 1, 0x10);
            assert_eq!(call.resume(&mut store), Poll::Ready(Ok(vec![])));
            assert!(call.location().is_none());
        }
        // A tail call directly into a host removes the only Wasm activation.
        let m = e
            .compile_text(
                r#"(module (import "h" "wait" (func $wait))
            (func return_call $wait))"#,
            )
            .unwrap();
        let mut store = e.new_store();
        let instance = e.instantiate(&m, &host_linker(), &mut store).unwrap();
        let mut call = CoreContinuation::new(instance.function(1).unwrap(), vec![]).unwrap();
        assert!(call.resume(&mut store).is_pending());
        assert!(call.location().is_none());
        assert_eq!(call.resume(&mut store), Poll::Ready(Ok(vec![])));
    }
}

#[test]
fn imported_wasm_location_belongs_to_provider_not_consumer() {
    for backend in BACKENDS {
        let e = engine(backend, Some(ExecutionLocationConfig::default()));
        let provider = e
            .compile_text(
                r#"(module (import "h" "wait" (func $wait))
            (func (export "leaf") call $wait))"#,
            )
            .unwrap();
        let consumer = e
            .compile_text(
                r#"(module (import "p" "leaf" (func $leaf))
            (func (export "run") call $leaf))"#,
            )
            .unwrap();
        let mut store = e.new_store();
        let instance = e
            .instantiate(&provider, &host_linker(), &mut store)
            .unwrap();
        let mut linker = Linker::new();
        linker.define("p", "leaf", Extern::Function(instance.function(1).unwrap()));
        let caller = e.instantiate(&consumer, &linker, &mut store).unwrap();
        let mut call = CoreContinuation::new(caller.function(1).unwrap(), vec![]).unwrap();
        assert!(call.resume(&mut store).is_pending());
        assert_site(&call, &provider, 1, 0, 0x10);
        assert!(
            consumer
                .instruction_offset(&call.location().unwrap())
                .is_none()
        );
        store.cancellation_handle().cancel();
        assert_eq!(call.resume(&mut store), Poll::Ready(Err(Trap::Cancelled)));
        assert!(call.location().is_none());
    }
}

#[test]
fn atomic_wait_resuspension_keeps_prefix_offset_and_store_mismatch_clears_location() {
    for backend in BACKENDS {
        let e = engine(backend, Some(ExecutionLocationConfig::default()));
        let m = e
            .compile_text(
                r#"(module (memory 1 1 shared)
            (func (export "wait") (result i32)
                i32.const 0 i32.const 0 i64.const -1 memory.atomic.wait32)
            (func (export "notify") (result i32) i32.const 0 i32.const 1 memory.atomic.notify))"#,
            )
            .unwrap();
        let mut store = e.new_store();
        let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
        let mut call = CoreContinuation::new(instance.function(0).unwrap(), vec![]).unwrap();
        for _ in 0..3 {
            assert!(call.resume(&mut store).is_pending());
            assert_site(&call, &m, 0, 3, 0xfe);
        }
        assert_eq!(
            instance.invoke(&mut store, "notify", &[]),
            Ok(vec![Value::I32(1)])
        );
        assert_eq!(
            call.resume(&mut store),
            Poll::Ready(Ok(vec![Value::I32(0)]))
        );
        assert!(call.location().is_none());
        let mut call = CoreContinuation::new(instance.function(0).unwrap(), vec![]).unwrap();
        assert!(call.resume(&mut store).is_pending());
        assert!(matches!(
            call.resume(&mut e.new_store()),
            Poll::Ready(Err(Trap::Host(_)))
        ));
        assert!(call.location().is_none());
    }
}

#[test]
fn cache_policy_budget_failures_native_execution_results_and_fuel_are_unchanged() {
    for backend in BACKENDS {
        let disabled = engine(backend, None);
        let enabled = engine(backend, Some(ExecutionLocationConfig::default()));
        let limited = engine(
            backend,
            Some(ExecutionLocationConfig {
                max_instructions: 0,
                ..ExecutionLocationConfig::default()
            }),
        );
        let original = disabled
            .compile_text(
                r#"(module
            (func (export "run") (result i32) i32.const 20 i32.const 2 i32.mul i32.const 2 i32.add)
            (func (export "trap") unreachable))"#,
            )
            .unwrap();
        assert!(original.execution_locations().is_none());
        let bytes = original.serialize();
        let restored = enabled.deserialize(&bytes).unwrap();
        let map = restored.execution_locations().unwrap().unwrap();
        assert_eq!(
            map,
            enabled
                .compile(original.bytes())
                .unwrap()
                .execution_locations()
                .unwrap()
                .unwrap()
        );
        assert_eq!(bytes, restored.serialize());
        assert!(
            disabled
                .deserialize(&restored.serialize())
                .unwrap()
                .execution_locations()
                .is_none()
        );
        assert_eq!(
            limited
                .deserialize(&bytes)
                .unwrap()
                .execution_locations()
                .unwrap()
                .unwrap_err()
                .code,
            "instruction_limit"
        );
        for export in ["run", "trap"] {
            for fuel in 0..=9 {
                let mut observations = Vec::new();
                for e in [&disabled, &enabled, &limited] {
                    let m = e.deserialize(&bytes).unwrap();
                    let mut store = e.new_store();
                    let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
                    store.set_fuel(fuel);
                    observations.push((
                        instance.invoke(&mut store, export, &[]),
                        store.fuel(),
                        m.backend_coverage(),
                    ));
                }
                assert_eq!(observations[0], observations[1]);
                assert_eq!(observations[0], observations[2]);
            }
        }
    }
}

#[test]
fn repeated_loop_and_exception_unwind_select_new_sites_without_stale_frames() {
    for backend in BACKENDS {
        let e = engine(backend, Some(ExecutionLocationConfig::default()));
        let m = e
            .compile_text(
                r#"(module (import "h" "wait" (func $wait)) (tag $failure)
            (func (param i32)
                loop call $wait local.get 0 i32.const 1 i32.sub local.tee 0 br_if 0 end
                block try_table (catch_all 0) throw $failure end end
                call $wait))"#,
            )
            .unwrap();
        let mut store = e.new_store();
        let instance = e.instantiate(&m, &host_linker(), &mut store).unwrap();
        let mut call =
            CoreContinuation::new(instance.function(1).unwrap(), vec![Value::I32(3)]).unwrap();
        for _ in 0..3 {
            assert!(call.resume(&mut store).is_pending());
            assert_site(&call, &m, 1, 1, 0x10);
        }
        assert!(call.resume(&mut store).is_pending());
        assert_site(&call, &m, 1, 10, 0x10);
        assert_eq!(call.resume(&mut store), Poll::Ready(Ok(vec![])));
        assert!(call.location().is_none());
    }
}

#[test]
fn long_lebs_locals_and_all_prefix_families_map_to_opcode_starts() {
    let e = engine(
        ExecutionBackend::Interpreter,
        Some(ExecutionLocationConfig::default()),
    );
    let m = e
        .compile_text(
            r"(module (type $box (struct (field i32))) (memory 1 1 shared)
        (func (result i32) (local i32 i64)
            i32.const 16384 struct.new $box struct.get $box 0 drop
            v128.const i32x4 0 0 0 0 i32x4.extract_lane 0 drop
            f64.const 0 i32.trunc_sat_f64_s drop
            i32.const 0 i32.const 1 memory.atomic.notify drop
            i32.const 42))",
        )
        .unwrap();
    let map = m.execution_locations().unwrap().unwrap();
    let offsets = &map.functions[0].instruction_offsets;
    let opcodes: Vec<_> = offsets.iter().map(|offset| m.bytes()[*offset]).collect();
    assert_eq!(
        opcodes,
        [
            0x41, 0xfb, 0xfb, 0x1a, 0xfd, 0xfd, 0x1a, 0x44, 0xfc, 0x1a, 0x41, 0x41, 0xfe, 0x1a,
            0x41
        ]
    );
    assert_eq!(offsets[1] - offsets[0], 4, "multi-byte constant immediate");
    assert!(
        offsets[0] > map.functions[0].body_offset + 1,
        "local declarations excluded"
    );
    assert_eq!(m.bytes()[map.functions[0].end_offset - 1], 0x0b);
}
