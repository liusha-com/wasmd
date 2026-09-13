use serde::Serialize;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use wasmd::{ExternReference, Instance, Store, Value};

pub const SOURCE: &str = r#"(module
 (type $n (struct (field (mut (ref null $n))) (field i32) (field externref)))
 (type $a (array (mut (ref null $a))))
 (func (export "node") (param i32 externref) (result (ref $n))
   ref.null $n local.get 0 local.get 1 struct.new $n)
 (func (export "link") (param (ref $n) (ref null $n))
   local.get 0 local.get 1 struct.set $n 0)
 (func (export "read") (param (ref $n)) (result i32) local.get 0 struct.get $n 1)
 (func (export "array") (param i32) (local $a (ref null $a))
   local.get 0 array.new_default $a local.tee $a i32.const 0 local.get $a array.set $a))"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Workload {
    Acyclic,
    SelfCycles,
    RootedCycles,
    Ring,
    WideArrays,
    OversizedArray,
    HostDrop,
}

impl Workload {
    pub const ALL: [Self; 7] = [
        Self::Acyclic,
        Self::SelfCycles,
        Self::RootedCycles,
        Self::Ring,
        Self::WideArrays,
        Self::OversizedArray,
        Self::HostDrop,
    ];

    pub fn count(self, objects: u32) -> usize {
        match self {
            Self::WideArrays | Self::HostDrop => objects as usize / 16,
            Self::OversizedArray => 1,
            _ => objects as usize,
        }
    }

    pub fn retained(self, objects: u32, batch: usize) -> usize {
        match self {
            Self::RootedCycles => objects as usize / 4,
            Self::Ring | Self::OversizedArray if batch != 0 => self.count(objects),
            _ => 0,
        }
    }
}

struct Destructor(Arc<AtomicU64>);
impl Drop for Destructor {
    fn drop(&mut self) {
        let mut value = 1_u64;
        for _ in 0..2048 {
            value = std::hint::black_box(value)
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
        }
        std::hint::black_box(value);
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn allocate(
    workload: Workload,
    objects: u32,
    instance: &Instance,
    store: &mut Store,
    drops: &Arc<AtomicU64>,
) -> Vec<Value> {
    let count = workload.count(objects);
    let mut nodes = Vec::with_capacity(count);
    let mut roots = Vec::new();
    for index in 0..count {
        if matches!(workload, Workload::WideArrays | Workload::OversizedArray) {
            let length = if workload == Workload::WideArrays {
                128
            } else {
                16_384
            };
            instance
                .invoke(store, "array", &[Value::I32(length)])
                .unwrap();
            continue;
        }
        let payload = if workload == Workload::HostDrop {
            Value::ExternRef(Some(ExternReference::new(Destructor(drops.clone()))))
        } else {
            Value::ExternRef(None)
        };
        let node = instance
            .invoke(
                store,
                "node",
                &[Value::I32(u32::try_from(index).unwrap()), payload],
            )
            .unwrap()
            .remove(0);
        if workload == Workload::Ring {
            nodes.push(node);
            continue;
        }
        if workload != Workload::Acyclic {
            instance
                .invoke(store, "link", &[node.clone(), node.clone()])
                .unwrap();
        }
        if workload == Workload::RootedCycles && index % 4 == 0 {
            roots.push(node);
        }
    }
    for (index, node) in nodes.iter().enumerate() {
        instance
            .invoke(
                store,
                "link",
                &[node.clone(), nodes[(index + 1) % count].clone()],
            )
            .unwrap();
    }
    roots
}
