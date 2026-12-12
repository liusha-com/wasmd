//! Signaling NaNs in scalar and SIMD floating-point instructions.

use wasmd::{Engine, Linker, Value};

fn nan_results(op: &str) -> (Vec<u32>, Vec<u64>) {
    let engine = Engine::default();
    let source = format!(
        r#"(module (func (export "apply") (result f32 f64 v128 v128)
            f32.const -nan:0x1 f32.{op}
            f64.const -nan:0x1 f64.{op}
            v128.const f32x4 nan:0x1 -nan:0x1 nan:0x1 -nan:0x1 f32x4.{op}
            v128.const f64x2 nan:0x1 -nan:0x1 f64x2.{op}))"#
    );
    let module = engine.compile_text(&source).unwrap();
    let mut store = engine.new_store();
    let instance = engine
        .instantiate(&module, &Linker::new(), &mut store)
        .unwrap();
    let results = instance.invoke(&mut store, "apply", &[]).unwrap();
    let [
        Value::F32(s32),
        Value::F64(s64),
        Value::V128(v32),
        Value::V128(v64),
    ] = results.as_slice()
    else {
        panic!("unexpected {op} results: {results:?}");
    };
    let mut bits32 = vec![*s32];
    bits32.extend(
        v32.chunks_exact(4)
            .map(|lane| u32::from_le_bytes(lane.try_into().unwrap())),
    );
    let mut bits64 = vec![*s64];
    bits64.extend(
        v64.chunks_exact(8)
            .map(|lane| u64::from_le_bytes(lane.try_into().unwrap())),
    );
    (bits32, bits64)
}

#[test]
fn rounding_produces_arithmetic_nans() {
    for op in ["ceil", "floor", "trunc", "nearest"] {
        let (bits32, bits64) = nan_results(op);
        // Arithmetic NaNs require all exponent bits and the quiet bit to be set.
        for bits in bits32 {
            assert_eq!(bits & 0x7fc0_0000, 0x7fc0_0000, "f32 {op}: {bits:#x}");
        }
        for bits in bits64 {
            assert_eq!(
                bits & 0x7ff8_0000_0000_0000,
                0x7ff8_0000_0000_0000,
                "f64 {op}: {bits:#x}"
            );
        }
    }
}

#[test]
fn sign_operations_preserve_signaling_nan_payloads() {
    let p32 = 0x7f80_0001;
    let n32 = 0xff80_0001;
    let p64 = 0x7ff0_0000_0000_0001;
    let n64 = 0xfff0_0000_0000_0001;
    let (bits32, bits64) = nan_results("abs");
    assert_eq!(bits32, [p32; 5]);
    assert_eq!(bits64, [p64; 3]);
    let (bits32, bits64) = nan_results("neg");
    assert_eq!(bits32, [p32, n32, p32, n32, p32]);
    assert_eq!(bits64, [p64, n64, p64]);
}
