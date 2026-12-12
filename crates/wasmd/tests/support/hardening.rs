//! Bounded structured programs shared by deterministic properties and libFuzzer.
use std::fmt::Write as _;
use wasmd::{Engine, Extern, Linker, RuntimeConfig, Store, Trap, Value};

/// Every input produces a valid program with a host-computed arithmetic oracle.
pub fn exercise(data: &[u8]) {
    let mut expected = 0_u32;
    let mut body = String::from("i32.const 0\n");
    for pair in data.chunks(2).take(64) {
        let operand = u32::from(pair[0]);
        let opcode = pair.get(1).copied().unwrap_or(0) % 5;
        let instruction = match opcode {
            0 => {
                expected = expected.wrapping_add(operand);
                "i32.add"
            }
            1 => {
                expected = expected.wrapping_sub(operand);
                "i32.sub"
            }
            2 => {
                expected = expected.wrapping_mul(operand);
                "i32.mul"
            }
            3 => {
                expected ^= operand;
                "i32.xor"
            }
            _ => {
                expected = expected.rotate_left(operand);
                "i32.rotl"
            }
        };
        writeln!(body, "i32.const {operand} {instruction}").unwrap();
    }
    let engine = Engine::default();
    let module = engine
        .compile_text(&format!(
            r#"(module
        (memory (export "memory") 1 1)
        (func (export "run") (result i32) {body})
        (func (export "load") (param i32) (result i32) local.get 0 i32.load)
        (func (export "store") (param i32 i32) local.get 0 local.get 1 i32.store))"#
        ))
        .unwrap();
    // Check execution after the portable cache round trip as well as fresh compile.
    for compiled in [&module, &engine.deserialize(&module.serialize()).unwrap()] {
        let mut store = Store::new(RuntimeConfig {
            max_memory_pages: 1,
            ..RuntimeConfig::default()
        });
        store.set_fuel(4096);
        let instance = engine
            .instantiate(compiled, &Linker::new(), &mut store)
            .unwrap();

        let value = expected;
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            vec![Value::I32(value)]
        );
        let Some(Extern::Memory(memory)) = instance.export("memory") else {
            panic!("memory")
        };
        // Include unaligned and final in-bounds addresses; Wasm is always little endian.
        for address in [0, 1, 65_532] {
            instance
                .invoke(
                    &mut store,
                    "store",
                    &[Value::I32(address), Value::I32(value)],
                )
                .unwrap();
            let mut bytes = [0; 4];
            memory
                .read(usize::try_from(address).unwrap(), &mut bytes)
                .unwrap();
            assert_eq!(bytes, expected.to_le_bytes());
            assert_eq!(
                instance
                    .invoke(&mut store, "load", &[Value::I32(address)])
                    .unwrap(),
                vec![Value::I32(value)]
            );
        }
        for address in [65_533, 65_536, u32::MAX] {
            let mut before = [0; 4];
            memory.read(65_532, &mut before).unwrap();
            assert_eq!(
                instance.invoke(&mut store, "store", &[Value::I32(address), Value::I32(0)]),
                Err(Trap::MemoryOutOfBounds)
            );
            let mut after = [0; 4];
            memory.read(65_532, &mut after).unwrap();
            assert_eq!(before, after, "a trapping store partially changed memory");
        }
    }
}
