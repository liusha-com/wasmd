//! A registration owns its memory; the queue owns only state, never the registration.
//! Lock order: SC -> memory. Wakeups and parking always happen outside both locks.
use super::{MemoryHandle, SC_ORDER, poisoned};
use crate::{Store, Trap};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering},
};
use std::task::{Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

const PENDING: u8 = 3;

#[derive(Debug)]
pub(crate) struct WaitState {
    address: usize,
    result: AtomicU8,
    started: Instant,
    timeout: Option<Duration>,
    sleeper: Mutex<Option<Thread>>,
}

impl WaitState {
    fn remaining(&self) -> Option<Duration> {
        self.timeout
            .map(|timeout| timeout.saturating_sub(self.started.elapsed()))
    }

    fn expired(&self) -> bool {
        self.remaining()
            .is_some_and(|remaining| remaining.is_zero())
    }

    fn wake(&self) {
        let sleeper = self
            .sleeper
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(sleeper) = sleeper {
            sleeper.unpark();
        }
    }
}

pub(crate) enum AtomicWait {
    Ready(u32),
    Waiting {
        memory: MemoryHandle,
        state: Arc<WaitState>,
    },
}

impl Drop for AtomicWait {
    fn drop(&mut self) {
        if let Self::Waiting { memory, state } = self {
            // Cleanup also runs on cancellation, wrong-Store resume, unwind and drop.
            memory
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .waiters
                .retain(|candidate| !Arc::ptr_eq(candidate, state));
        }
    }
}

impl AtomicWait {
    pub(crate) fn poll(&self) -> Result<Poll<u32>, Trap> {
        let Self::Waiting { memory, state } = self else {
            let Self::Ready(value) = self else {
                unreachable!()
            };
            return Ok(Poll::Ready(*value));
        };
        let mut memory = memory.0.lock().map_err(|_| poisoned())?;
        if state.result.load(Ordering::Acquire) == PENDING && state.expired() {
            state.result.store(2, Ordering::Release);
            memory
                .waiters
                .retain(|candidate| !Arc::ptr_eq(candidate, state));
        }
        Ok(match state.result.load(Ordering::Acquire) {
            PENDING => Poll::Pending,
            value => Poll::Ready(u32::from(value)),
        })
    }

    /// Synchronous embedding only. Cooperative continuations never call this.
    pub(crate) fn block(&self, store: &Store) -> Result<(), Trap> {
        let Self::Waiting { state, .. } = self else {
            return Ok(());
        };
        let thread = std::thread::current();
        *state.sleeper.lock().map_err(|_| poisoned())? = Some(thread.clone());
        let waker = Waker::from(Arc::new(ThreadWake(thread)));
        let _registration = InterruptRegistration {
            store,
            waker: &waker,
        };
        loop {
            // Epoch advancement drains wake registrations even before a deadline.
            store.register_interrupt_waker(&waker);
            // Registration precedes both rechecks: notifications/interrupts between
            // this check and park leave an unpark token, so they cannot be lost.
            store.check_interrupt()?;
            if self.poll()?.is_ready() {
                return Ok(());
            }
            if let Some(remaining) = state.remaining() {
                std::thread::park_timeout(remaining);
            } else {
                std::thread::park();
            }
        }
    }
}

struct ThreadWake(Thread);
impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}
struct InterruptRegistration<'a> {
    store: &'a Store,
    waker: &'a Waker,
}
impl Drop for InterruptRegistration<'_> {
    fn drop(&mut self) {
        self.store.unregister_interrupt_waker(self.waker);
    }
}

fn aligned_address(base: u64, offset: u64, width: usize) -> Result<u128, Trap> {
    let address = u128::from(base) + u128::from(offset);
    if address % (width as u128) != 0 {
        return Err(Trap::UnalignedAtomic);
    }
    Ok(address)
}

fn range(address: u128, width: usize) -> Result<std::ops::Range<usize>, Trap> {
    let address = usize::try_from(address).map_err(|_| Trap::MemoryOutOfBounds)?;
    let end = address.checked_add(width).ok_or(Trap::MemoryOutOfBounds)?;
    Ok(address..end)
}

impl MemoryHandle {
    pub(crate) fn atomic_wait(
        &self,
        wide: bool,
        base: u64,
        offset: u64,
        expected: u64,
        timeout: i64,
    ) -> Result<AtomicWait, Trap> {
        let width = if wide { 8 } else { 4 };
        let address = aligned_address(base, offset, width)?;
        let _order = SC_ORDER.lock().map_err(|_| poisoned())?;
        let mut memory = self.0.lock().map_err(|_| poisoned())?;
        // Normative priority: alignment, sharedness, then bounds/value/timeout.
        if !memory.memory_type.shared {
            return Err(Trap::AtomicWaitUnshared);
        }
        let range = range(address, width)?;
        let bytes = memory
            .bytes
            .get(range.clone())
            .ok_or(Trap::MemoryOutOfBounds)?;
        if bytes != &expected.to_le_bytes()[..width] {
            return Ok(AtomicWait::Ready(1));
        }
        if timeout == 0 {
            return Ok(AtomicWait::Ready(2));
        }
        if memory.waiters.len() >= memory.waiter_limit {
            return Err(Trap::AtomicWaitersExhausted);
        }
        memory
            .waiters
            .try_reserve(1)
            .map_err(|_| Trap::AtomicWaitersExhausted)?;
        let state = Arc::new(WaitState {
            address: range.start,
            result: AtomicU8::new(PENDING),
            started: Instant::now(),
            timeout: u64::try_from(timeout).ok().map(Duration::from_nanos),
            sleeper: Mutex::new(None),
        });
        memory.waiters.push(state.clone());
        Ok(AtomicWait::Waiting {
            memory: self.clone(),
            state,
        })
    }

    pub(crate) fn atomic_notify(&self, base: u64, offset: u64, count: u32) -> Result<u32, Trap> {
        let range = range(aligned_address(base, offset, 4)?, 4)?;
        let mut wake = Vec::new();
        let mut notified = 0;
        {
            let _order = SC_ORDER.lock().map_err(|_| poisoned())?;
            let mut memory = self.0.lock().map_err(|_| poisoned())?;
            memory
                .bytes
                .get(range.clone())
                .ok_or(Trap::MemoryOutOfBounds)?;
            // Reserve before changing queue state so allocation failure is non-destructive.
            wake.try_reserve(memory.waiters.len())
                .map_err(|_| Trap::AtomicWaitersExhausted)?;
            memory.waiters.retain(|state| {
                if state.expired() {
                    state.result.store(2, Ordering::Release);
                } else if state.address == range.start && notified < count {
                    state.result.store(0, Ordering::Release);
                    notified += 1;
                } else {
                    return true;
                }
                wake.push(state.clone());
                false
            });
        }
        for state in wake {
            state.wake();
        }
        Ok(notified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmd_types::{IndexType, Limits, MemoryType};

    fn memory() -> MemoryHandle {
        MemoryHandle::new(
            MemoryType {
                limits: Limits {
                    min: 1,
                    max: Some(1),
                },
                index_type: IndexType::I32,
                shared: true,
                page_size_log2: None,
            },
            &Store::default(),
        )
        .unwrap()
    }

    #[test]
    fn waiter_owns_memory_without_a_queue_reference_cycle() {
        let memory = memory();
        let weak = Arc::downgrade(&memory.0);
        let waiter = memory.atomic_wait(false, 0, 0, 0, -1).unwrap();
        assert_eq!(memory.0.lock().unwrap().waiters.len(), 1);
        drop(memory);
        assert!(weak.upgrade().is_some());
        drop(waiter);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn timeout_notify_race_has_exactly_one_winner_and_no_stale_queue_entries() {
        let memory = memory();
        for round in 0..200 {
            let timeout = match round % 3 {
                0 => 1,
                1 => 50_000,
                _ => 1_000_000_000,
            };
            let wait = memory.atomic_wait(false, 0, 0, 0, timeout).unwrap();
            let worker = std::thread::spawn(move || {
                wait.block(&Store::default()).unwrap();
                wait.poll().unwrap()
            });
            let notified = memory.atomic_notify(0, 0, 1).unwrap();
            assert_eq!(
                worker.join().unwrap(),
                Poll::Ready(if notified == 1 { 0 } else { 2 })
            );
            assert!(memory.0.lock().unwrap().waiters.is_empty());
        }
    }
}
