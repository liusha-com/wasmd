//! Repeated ownership teardown and concurrent independent OS-thread registries.
#![allow(unsafe_code)]
#[path = "../../../fuzz/fuzz_targets/c_api_driver.rs"]
mod driver;
use wasmd_c_api::{Status, wasmd_v1_engine_new, wasmd_v1_handle_delete, wasmd_v1_module_compile};

#[test]
fn independent_threads_replay_lifecycles_and_host_failures() {
    let workers: Vec<_> = (0..4u8)
        .map(|worker| {
            std::thread::spawn(move || {
                for index in 0..128u8 {
                    driver::exercise(&[index, worker, 0xff, 0, 7, 31, 63, 127]);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("C API lifecycle worker");
    }
}

#[test]
fn failed_compilation_does_not_consume_registry_slots() {
    let mut first = 0;
    // SAFETY: actual owned scalars and static input bytes, no fabricated pointers.
    unsafe {
        assert_eq!(wasmd_v1_engine_new(0, &raw mut first), 0);
        for _ in 0..1024 {
            let mut output = 99;
            assert_eq!(
                wasmd_v1_module_compile(first, b"bad".as_ptr(), 3, &raw mut output),
                Status::Compile as u32
            );
            assert_eq!(output, 0);
        }
        let mut handles = vec![first];
        for _ in 1..256 {
            let mut handle = 0;
            assert_eq!(wasmd_v1_engine_new(0, &raw mut handle), 0);
            assert!(handle > *handles.last().unwrap());
            handles.push(handle);
        }
        let mut rejected = 99;
        assert_eq!(
            wasmd_v1_engine_new(0, &raw mut rejected),
            Status::Limit as u32
        );
        assert_eq!(rejected, 0);
        for handle in handles.into_iter().rev() {
            assert_eq!(wasmd_v1_handle_delete(handle), 0);
        }
        assert_eq!(wasmd_v1_engine_new(0, &raw mut rejected), 0);
        assert!(rejected > first);
        assert_eq!(wasmd_v1_handle_delete(rejected), 0);
    }
}
