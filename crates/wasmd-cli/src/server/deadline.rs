//! One watchdog for all active HTTP calls, independent of guest execution.

use std::{
    collections::BTreeMap,
    sync::{Condvar, Mutex, PoisonError},
    thread::{self, ThreadId},
    time::Instant,
};
use wasmd::{CancellationHandle, Store};

use super::{CliError, EXIT_TRAP};

type Key = (Instant, u64);

struct Schedule {
    worker: Option<ThreadId>,
    sequence: u64,
    pending: BTreeMap<Key, CancellationHandle>,
    firing: Option<Key>,
}

static SCHEDULE: Mutex<Schedule> = Mutex::new(Schedule {
    worker: None,
    sequence: 0,
    pending: BTreeMap::new(),
    firing: None,
});
static CHANGED: Condvar = Condvar::new();
static FINISHED: Condvar = Condvar::new();

fn watchdog() {
    let mut schedule = SCHEDULE.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        let Some((&(deadline, _), _)) = schedule.pending.first_key_value() else {
            schedule = CHANGED
                .wait(schedule)
                .unwrap_or_else(PoisonError::into_inner);
            continue;
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            schedule = CHANGED
                .wait_timeout(schedule, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let (key, handle) = schedule.pending.pop_first().expect("first deadline");
        schedule.firing = Some(key);
        drop(schedule);
        // Cancellation can run arbitrary wakers. Never hold the schedule lock
        // while waking them, or let a panicking waker disable all deadlines.
        let _ = std::panic::catch_unwind(move || handle.cancel());
        schedule = SCHEDULE.lock().unwrap_or_else(PoisonError::into_inner);
        schedule.firing = None;
        FINISHED.notify_all();
    }
}

pub(super) struct RequestTimer(Option<Key>);

impl RequestTimer {
    pub(super) fn until(store: &Store, deadline: Option<Instant>) -> Result<Self, CliError> {
        let Some(deadline) = deadline else {
            return Ok(Self(None));
        };
        let handle = store.cancellation_handle();
        if deadline <= Instant::now() {
            handle.cancel();
            return Ok(Self(None));
        }
        let mut schedule = SCHEDULE.lock().unwrap_or_else(PoisonError::into_inner);
        if schedule.worker.is_none() {
            let worker = thread::Builder::new()
                .name("wasmd-http-deadlines".into())
                .spawn(watchdog)
                .map_err(|error| {
                    CliError::new(
                        "WASMD_SERVE_CAPACITY",
                        "serve",
                        format!("cannot start request timer: {error}"),
                        EXIT_TRAP,
                    )
                })?;
            schedule.worker = Some(worker.thread().id());
        }
        schedule.sequence = schedule.sequence.wrapping_add(1);
        let key = (deadline, schedule.sequence);
        schedule.pending.insert(key, handle);
        if schedule
            .pending
            .first_key_value()
            .is_some_and(|(&first, _)| first == key)
        {
            CHANGED.notify_one();
        }
        Ok(Self(Some(key)))
    }
}

impl Drop for RequestTimer {
    fn drop(&mut self) {
        let Some(key) = self.0 else { return };
        let mut schedule = SCHEDULE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(handle) = schedule.pending.remove(&key) {
            drop(schedule);
            // A busy CPU can delay the watchdog past the end of a turn.
            if Instant::now() >= key.0 {
                handle.cancel();
            }
            return;
        }
        // A persistent store must not be handed back while a cancellation
        // races its next user. A waker running on the watchdog itself has
        // already observed the cancellation and cannot join its own callback.
        while schedule.firing == Some(key) && schedule.worker != Some(thread::current().id()) {
            schedule = FINISHED
                .wait(schedule)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn no_deadline_skips_watchdog_registration() {
        let store = Store::default();
        let timer = RequestTimer::until(&store, None).unwrap();
        assert!(timer.0.is_none());
        store.check_interrupt().unwrap();
    }

    #[test]
    fn earlier_deadlines_interrupt_a_long_wait_and_equal_deadlines_are_independent() {
        let long = Store::default();
        let first = Store::default();
        let second = Store::default();
        let _long_timer =
            RequestTimer::until(&long, Some(Instant::now() + Duration::from_secs(60))).unwrap();
        let deadline = Instant::now() + Duration::from_millis(30);
        let _first_timer = RequestTimer::until(&first, Some(deadline)).unwrap();
        let _second_timer = RequestTimer::until(&second, Some(deadline)).unwrap();
        let end = deadline + Duration::from_secs(5);
        while first.check_interrupt().is_ok() || second.check_interrupt().is_ok() {
            assert!(Instant::now() < end, "missed request deadline");
            thread::sleep(Duration::from_millis(1));
        }
        long.check_interrupt().unwrap();
    }

    #[test]
    fn disarming_removes_entries_immediately_and_does_not_interrupt_reuse() {
        let store = Store::default();
        for _ in 0..100 {
            let timer = RequestTimer::until(&store, Some(Instant::now() + Duration::from_secs(60)))
                .unwrap();
            let key = timer.0.unwrap();
            drop(timer);
            assert!(!SCHEDULE.lock().unwrap().pending.contains_key(&key));
        }
        store.check_interrupt().unwrap();
        let expired = RequestTimer::until(&store, Some(Instant::now())).unwrap();
        assert!(store.cancellation_handle().is_cancelled());
        drop(expired);
        store.reset_cancellation();
        store.check_interrupt().unwrap();
    }
}
