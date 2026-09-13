//! Conservative sequentially consistent transactions, without raw memory pointers.
use super::{MemoryHandle, poisoned};
use crate::Trap;
use std::sync::Mutex;
use wasmd_types::{AtomicOpcode, AtomicOperation};

mod waits;
pub(crate) use waits::{AtomicWait, WaitState};

// One ordering domain across Engines and memory capabilities. Always acquire this
// before a memory lock; no host callback, guest execution or waiter runs under it.
// Ordinary byte access/growth uses only the memory lock, never the reverse order.
// This intentionally serializes independent clusters until a scoped SC domain exists.
static SC_ORDER: Mutex<()> = Mutex::new(());

pub(crate) fn fence() -> Result<(), Trap> {
    let _order = SC_ORDER.lock().map_err(|_| poisoned())?;
    Ok(())
}

impl MemoryHandle {
    pub(crate) fn atomic_access(
        &self,
        opcode: AtomicOpcode,
        base: u64,
        offset: u64,
        value: u64,
        expected: u64,
    ) -> Result<u64, Trap> {
        // Widen before adding: memory64 effective addresses have 65 bits. Check
        // alignment before bounds even when the sum cannot fit a native pointer.
        let address = u128::from(base) + u128::from(offset);
        let width = opcode.width();
        if address % u128::from(width) != 0 {
            return Err(Trap::UnalignedAtomic);
        }
        let address = usize::try_from(address).map_err(|_| Trap::MemoryOutOfBounds)?;
        let width = usize::try_from(width).map_err(|_| Trap::MemoryOutOfBounds)?;
        let end = address.checked_add(width).ok_or(Trap::MemoryOutOfBounds)?;
        let _order = SC_ORDER.lock().map_err(|_| poisoned())?;
        let mut memory = self.0.lock().map_err(|_| poisoned())?;
        let source = memory
            .bytes
            .get(address..end)
            .ok_or(Trap::MemoryOutOfBounds)?;
        let mut bytes = [0_u8; 8];
        bytes[..width].copy_from_slice(source);
        let old = u64::from_le_bytes(bytes);
        let mask = u64::MAX >> ((8 - width) * 8);
        let replacement = match opcode.operation() {
            AtomicOperation::Load => None,
            AtomicOperation::Store | AtomicOperation::Exchange => Some(value),
            AtomicOperation::Add => Some(old.wrapping_add(value)),
            AtomicOperation::Sub => Some(old.wrapping_sub(value)),
            AtomicOperation::And => Some(old & value),
            AtomicOperation::Or => Some(old | value),
            AtomicOperation::Xor => Some(old ^ value),
            AtomicOperation::CompareExchange => (old == (expected & mask)).then_some(value),
        };
        if let Some(replacement) = replacement {
            memory.writable_bytes()?[address..end]
                .copy_from_slice(&replacement.to_le_bytes()[..width]);
        }
        Ok(old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use std::sync::Arc;
    use wasmd_types::{IndexType, Limits, MemoryType};

    #[test]
    fn failed_compare_exchange_and_traps_preserve_snapshot_backing() {
        let memory = MemoryHandle::new(
            MemoryType {
                limits: Limits {
                    min: 1,
                    max: Some(1),
                },
                index_type: IndexType::I32,
                shared: false,
                page_size_log2: None,
            },
            &Store::default(),
        )
        .unwrap();
        let image = memory.0.lock().unwrap().bytes.clone();
        let cas = AtomicOpcode::new(0x48).unwrap();
        assert_eq!(memory.atomic_access(cas, 0, 0, 42, 1), Ok(0));
        assert_eq!(
            memory.atomic_access(cas, 1, 0, 42, 0),
            Err(Trap::UnalignedAtomic)
        );
        assert_eq!(
            memory.atomic_access(cas, 65536, 0, 42, 0),
            Err(Trap::MemoryOutOfBounds)
        );
        assert!(Arc::ptr_eq(&image, &memory.0.lock().unwrap().bytes));
        assert_eq!(memory.atomic_access(cas, 0, 0, 42, 0), Ok(0));
        assert!(!Arc::ptr_eq(&image, &memory.0.lock().unwrap().bytes));
        assert_eq!(image[0], 0);
        assert_eq!(memory.0.lock().unwrap().bytes[0], 42);
    }
}
