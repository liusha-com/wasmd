//! M28.7 deterministic execution oracles for the `ASan` component fuzz targets.
#[path = "support/component_hardening.rs"]
mod properties;

#[test]
fn structured_map_and_annotation_inputs_have_execution_oracles() {
    #[allow(unused_mut)]
    let mut backends = vec![wasmd::ExecutionBackend::Interpreter];
    #[cfg(feature = "cranelift")]
    backends.push(wasmd::ExecutionBackend::Cranelift);
    for backend in backends {
        for seed in 0..64_u64 {
            let mut state = seed + 1;
            let data: Vec<_> = (0..seed * 4)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state.to_le_bytes()[0]
                })
                .collect();
            properties::map(&data, backend);
            properties::annotations(&data, backend);
        }
    }
}
