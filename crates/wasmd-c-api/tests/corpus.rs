//! Deterministic replay of the C boundary fuzz corpus using valid owned memory.
#[path = "../../../fuzz/fuzz_targets/c_api_driver.rs"]
mod driver;

#[test]
fn replay_c_api_corpus_with_valid_owned_buffers() {
    for seed in [
        include_bytes!("../../../fuzz/seeds/c_api/numeric.txt").as_slice(),
        include_bytes!("../../../fuzz/seeds/c_api/capacity.txt").as_slice(),
        include_bytes!("../../../fuzz/seeds/c_api/malformed.txt").as_slice(),
        include_bytes!("../../../fuzz/seeds/c_api/memory.txt").as_slice(),
        &[],
    ] {
        driver::exercise(seed);
    }
    driver::exercise(&(0..=255u8).collect::<Vec<_>>());
}
