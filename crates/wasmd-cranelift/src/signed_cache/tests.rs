use super::*;

#[test]
fn loaded_native_checkpoints_observe_store_interrupts_without_extra_fuel() {
    let module = module();
    let (key, _) = CacheSigningKey::generate().unwrap();
    let trust = crate::call::test_trust(key.public_key());
    let cache = compile_signed_module(&module, b"source", 42, 1, &key).unwrap();
    let function = load_signed_module(&cache, &module, b"source", 42, 1, &trust)
        .unwrap()
        .into_functions()
        .remove(0)
        .unwrap()
        .function;
    for mode in 0..3 {
        let mut store = wasmd::Store::default();
        store.set_fuel(if mode == 2 { 1 } else { 100 });
        let mut seen = None;
        let mut calls = 0;
        let result = function
            .call_metered(&[1, 2], &mut || {
                calls += 1;
                if calls == 2 {
                    match mode {
                        0 => store.cancellation_handle().cancel(),
                        1 => {
                            store.set_epoch_deadline(0);
                        }
                        _ => {}
                    }
                }
                match store.native_checkpoint() {
                    Ok(()) => true,
                    Err(trap) => {
                        seen = Some(trap);
                        false
                    }
                }
            })
            .unwrap();
        assert_eq!(result, None);
        assert_eq!(calls, 2);
        assert_eq!(
            seen,
            Some(match mode {
                0 => wasmd::Trap::Cancelled,
                1 => wasmd::Trap::EpochDeadlineReached,
                _ => wasmd::Trap::OutOfFuel,
            })
        );
        assert_eq!(store.fuel(), Some(if mode == 2 { 0 } else { 99 }));
    }
    let workers: Vec<_> = (0..4)
        .map(|value| {
            let function = function.clone();
            std::thread::spawn(move || {
                let mut calls = 0;
                assert_eq!(
                    function
                        .call_metered(&[value, 10], &mut || {
                            calls += 1;
                            true
                        })
                        .unwrap(),
                    Some(value + 10)
                );
                assert_eq!(calls, 3);
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn authenticated_but_malformed_or_oversized_artifacts_are_bounded() {
    let module = module();
    let (key, _) = CacheSigningKey::generate().unwrap();
    let trust = crate::call::test_trust(key.public_key());
    let cache = compile_signed_module(&module, b"source", 42, 1, &key).unwrap();
    let mut artifact: Artifact = serde_json::from_slice(&cache[8..cache.len() - 64]).unwrap();
    artifact.functions[0].as_mut().unwrap().bytes = vec![0; MAX_CODE + 1];
    assert!(
        load_signed_module(
            &sign(&artifact, &key).unwrap(),
            &module,
            b"source",
            42,
            1,
            &trust
        )
        .unwrap_err()
        .to_string()
        .contains("limit")
    );
    for payload in [
        b"not-json".as_slice(),
        b"{} trailing",
        b"{\"format\":1,\"format\":1}",
    ] {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(payload);
        let sig = key.0.sign(&bytes);
        bytes.extend_from_slice(sig.as_ref());
        assert!(load_signed_module(&bytes, &module, b"source", 42, 1, &trust).is_err());
    }
}

fn module() -> wasmd_types::Module {
    wasmd::Engine::default()
        .compile_text(
            "(module (func (param i64 i64) (result i64) local.get 0 local.get 1 i64.add))",
        )
        .unwrap()
        .core()
        .clone()
}

#[test]
fn signed_cache_loads_actual_code_without_codegen_and_checkpoints_each_instruction() {
    let module = module();
    let (key, _) = CacheSigningKey::generate().unwrap();
    let trust = crate::call::test_trust(key.public_key());
    let cache = compile_signed_module(&module, b"source", 42, 1, &key).unwrap();
    let before = metered::COMPILATIONS.with(std::cell::Cell::get);
    let loaded = load_signed_module(&cache, &module, b"source", 42, 1, &trust).unwrap();
    assert_eq!(metered::COMPILATIONS.with(std::cell::Cell::get), before);
    let function = loaded.into_functions().remove(0).unwrap().function;
    let mut calls = 0;
    assert_eq!(
        function
            .call_metered(&[19, 23], &mut || {
                calls += 1;
                true
            })
            .unwrap(),
        Some(42)
    );
    assert_eq!(calls, 3);
    for stop in 1..=3 {
        let mut calls = 0;
        assert_eq!(
            function
                .call_metered(&[19, 23], &mut || {
                    calls += 1;
                    calls < stop
                })
                .unwrap(),
            None
        );
        assert_eq!(calls, stop);
    }
    assert!(
        function
            .call_metered(&[19, 23], &mut || panic!("checkpoint failure"))
            .unwrap_err()
            .to_string()
            .contains("panicked")
    );
    assert_eq!(function.call(&[1, 2]).unwrap(), 3);
}

#[test]
fn signature_source_policy_cpu_and_code_tampering_are_rejected() {
    let module = module();
    let (key, _) = CacheSigningKey::generate().unwrap();
    let trust = crate::call::test_trust(key.public_key());
    let cache = compile_signed_module(&module, b"source", 42, 1, &key).unwrap();
    let (other, _) = CacheSigningKey::generate().unwrap();
    let wrong_key = crate::call::test_trust(other.public_key());
    assert!(load_signed_module(&cache, &module, b"source", 42, 1, &wrong_key).is_err());
    assert!(load_signed_module(&cache, &module, b"other", 42, 1, &trust).is_err());
    assert!(load_signed_module(&cache, &module, b"source", 43, 1, &trust).is_err());
    assert!(load_signed_module(&cache, &module, b"source", 42, 2, &trust).is_err());
    for position in [0, 8, cache.len() / 2, cache.len() - 1] {
        let mut bad = cache.clone();
        bad[position] ^= 1;
        assert!(load_signed_module(&bad, &module, b"source", 42, 1, &trust).is_err());
    }
    for end in [0, 8, 63, 71, cache.len() - 1] {
        assert!(load_signed_module(&cache[..end], &module, b"source", 42, 1, &trust).is_err());
    }
    // Resign incompatible metadata with our test key: verification alone must not suffice.
    for change in 0..10 {
        let mut artifact: Artifact = serde_json::from_slice(&cache[8..cache.len() - 64]).unwrap();
        match change {
            0 => artifact.target.triple.push_str("-wrong"),
            1 => artifact.target.cpu.push("unavailable-feature".into()),
            2 => artifact.compiler.push_str("-wrong"),
            3 => artifact.backend_version += 1,
            4 => artifact.runtime.push_str("-wrong"),
            5 => artifact.functions[0].as_mut().unwrap().bytes[0] ^= 1,
            6 => artifact.functions[0].as_mut().unwrap().parameters = 3,
            7 => artifact.functions[0].as_mut().unwrap().width = 32,
            8 => artifact.functions[0] = None,
            _ => artifact.functions[0].as_mut().unwrap().ir_digest.clear(),
        }
        assert!(
            load_signed_module(
                &sign(&artifact, &key).unwrap(),
                &module,
                b"source",
                42,
                1,
                &trust
            )
            .is_err()
        );
    }
}
