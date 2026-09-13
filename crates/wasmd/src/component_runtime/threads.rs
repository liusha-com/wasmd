//! Cooperative guest threads share a Store, never native stacks or cloned budgets.
use super::{
    Arc, CanonicalCoreType, ComponentTaskState, ComponentWaitableSetTable, CoreContinuation,
    FunctionHandle, FunctionType, Mutex, Poll, Store, TaskResult, Trap, Value, core_value_type,
    expect_i32,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Running,
    Suspended,
    Ready,
    Waiting,
}

struct Thread {
    status: Status,
    core: Option<CoreContinuation>,
    frame: Option<ComponentTaskState>,
}

#[derive(Default)]
pub(super) struct Threads {
    next: u32,
    entries: BTreeMap<u32, Thread>,
    switch_to: Option<u32>,
    cursor: u32,
}

#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub returned: Option<TaskResult>,
    cancellation_requested: bool,
    cancellation_delivered: bool,
    cancelled: bool,
}

fn synchronize(state: &mut ComponentTaskState) -> Result<(), Trap> {
    let mut outcome = lock(&state.outcome)?;
    outcome.cancellation_requested |= state.cancellation_requested;
    outcome.cancellation_delivered |= state.cancellation_delivered;
    outcome.cancelled |= state.cancelled;
    state.cancellation_requested = outcome.cancellation_requested;
    state.cancellation_delivered = outcome.cancellation_delivered;
    state.cancelled = outcome.cancelled;
    if state.returned.is_some() {
        outcome.returned.clone_from(&state.returned);
    }
    state.returned.clone_from(&outcome.returned);
    Ok(())
}

fn table(task: &ComponentTaskState) -> Result<ComponentWaitableSetTable, Trap> {
    task.thread_table
        .upgrade()
        .map(|inner| ComponentWaitableSetTable { inner })
        .ok_or_else(|| Trap::Host("component thread table is unavailable".into()))
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, Trap> {
    mutex
        .lock()
        .map_err(|_| Trap::Host("component thread state lock is poisoned".into()))
}

impl Threads {
    fn next_runnable(&self) -> Option<u32> {
        use std::ops::Bound::{Excluded, Unbounded};
        // Ready guest work always precedes polling external I/O. Rotate within
        // each class so a perpetually pending low index cannot starve a producer.
        for status in [Status::Ready, Status::Waiting] {
            if let Some((&id, _)) = self
                .entries
                .range((Excluded(self.cursor), Unbounded))
                .chain(self.entries.range(..=self.cursor))
                .find(|(_, t)| t.core.is_some() && t.status == status)
            {
                return Some(id);
            }
        }
        None
    }
    pub(super) fn has_ready(&self) -> bool {
        self.entries
            .values()
            .any(|thread| thread.status == Status::Ready)
    }
    fn insert(&mut self, thread: Thread) -> Result<u32, Trap> {
        if self.entries.len() >= 65_536 {
            return Err(Trap::Host("component thread limit exceeded".into()));
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| Trap::Host("component thread index exhausted".into()))?;
        self.entries.insert(self.next, thread);
        Ok(self.next)
    }
    fn get(&mut self, index: u32) -> Result<&mut Thread, Trap> {
        self.entries
            .get_mut(&index)
            .ok_or_else(|| Trap::Host(format!("unknown thread index {index}")))
    }
}

pub(super) fn current(task: &Arc<Mutex<ComponentTaskState>>) -> Result<u32, Trap> {
    let mut state = lock(task)?;
    if state.poisoned.load(std::sync::atomic::Ordering::Acquire) {
        return Err(Trap::Host("cannot enter component instance".into()));
    }
    if let Some(index) = state.thread_index {
        return Ok(index);
    }
    let table = table(&state)?;
    let index = lock(&table.inner)?.threads.insert(Thread {
        status: Status::Running,
        core: None,
        frame: None,
    })?;
    state.thread_index = Some(index);
    Ok(index)
}

pub(super) fn finish(task: &mut ComponentTaskState) {
    if let (Some(index), Some(table)) = (task.thread_index.take(), task.thread_table.upgrade()) {
        table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .threads
            .entries
            .remove(&index);
    }
}

pub(super) fn new_indirect(
    task: &Arc<Mutex<ComponentTaskState>>,
    table_ref: &wasmd_runtime::TableHandle,
    values: &[Value],
) -> Result<Vec<Value>, Trap> {
    let Value::FuncRef(Some(function)) = table_ref.get(u64::from(expect_i32(values.first())?))?
    else {
        return Err(Trap::Host("thread start function is null".into()));
    };
    let expected = FunctionType {
        parameters: vec![core_value_type(CanonicalCoreType::I32)],
        results: vec![],
    };
    if function.function_type() != &expected {
        return Err(Trap::Host("thread start function type mismatch".into()));
    }
    let mut frame = lock(task)?.clone();
    frame.context = [0; 2];
    let table = table(&frame)?;
    let core = CoreContinuation::new(function, vec![values[1].clone()])?;
    let mut inner = lock(&table.inner)?;
    let id = inner.threads.insert(Thread {
        status: Status::Suspended,
        core: Some(core),
        frame: None,
    })?;
    frame.thread_index = Some(id);
    inner.threads.get(id)?.frame = Some(frame);
    Ok(vec![Value::I32(id)])
}

pub(super) fn resume_later(task: &Arc<Mutex<ComponentTaskState>>, index: u32) -> Result<(), Trap> {
    let table = table(&*lock(task)?)?;
    let mut inner = lock(&table.inner)?;
    let thread = inner.threads.get(index)?;
    if thread.status != Status::Suspended {
        return Err(Trap::Host("thread is not suspended".into()));
    }
    thread.status = Status::Ready;
    Ok(())
}

// These flags directly encode the independently validated canonical immediates.
#[allow(clippy::fn_params_excessive_bools)]
pub(super) fn switch_function(
    task: Arc<Mutex<ComponentTaskState>>,
    yield_: bool,
    target: bool,
    promote: bool,
    cancellable: bool,
) -> FunctionHandle {
    FunctionHandle::host_resumable(
        FunctionType {
            parameters: if target {
                vec![core_value_type(CanonicalCoreType::I32)]
            } else {
                vec![]
            },
            results: vec![core_value_type(CanonicalCoreType::I32)],
        },
        move |values| {
            let task = task.clone();
            let mut suspended = false;
            Box::new(move |_| {
                let run = (|| {
                    let index = current(&task)?;
                    let mut state = lock(&task)?;
                    let table = table(&state)?;
                    let mut inner = lock(&table.inner)?;
                    let other = if target {
                        Some(expect_i32(values.first())?)
                    } else {
                        None
                    };
                    if !suspended {
                        if let Some(other) = other {
                            let status = inner.threads.get(other)?.status;
                            if !promote && status != Status::Suspended {
                                return Err(Trap::Host("thread is not suspended".into()));
                            }
                        }
                    }
                    if cancellable && state.cancellation_requested && !state.cancellation_delivered
                    {
                        state.cancellation_delivered = true;
                        inner.threads.get(index)?.status = Status::Running;
                        return Ok(Some(1));
                    }
                    if suspended {
                        if inner.threads.get(index)?.status == Status::Suspended {
                            return Ok(None);
                        }
                        inner.threads.get(index)?.status = Status::Running;
                        return Ok(Some(0));
                    }
                    if let Some(other) = other {
                        if !promote || inner.threads.get(other)?.status == Status::Ready {
                            inner.threads.get(other)?.status = Status::Ready;
                            inner.threads.switch_to = Some(other);
                        }
                    }
                    inner.threads.get(index)?.status = if yield_ {
                        Status::Ready
                    } else {
                        Status::Suspended
                    };
                    suspended = true;
                    Ok(None)
                })();
                match run {
                    Ok(None) => Poll::Pending,
                    Ok(Some(value)) => Poll::Ready(Ok(vec![Value::I32(value)])),
                    Err(trap) => Poll::Ready(Err(trap)),
                }
            })
        },
    )
}

/// Polls one explicit thread, with all guest execution outside the table lock.
pub(super) fn progress(
    task: &Arc<Mutex<ComponentTaskState>>,
    store: &mut Store,
) -> Result<bool, Trap> {
    let table = table(&*lock(task)?)?;
    let (id, mut core, mut frame) = {
        let mut inner = lock(&table.inner)?;
        let requested = inner.threads.switch_to.take();
        let id = if let Some(id) = requested {
            if inner.threads.get(id)?.core.is_none() {
                return Ok(false);
            }
            Some(id)
        } else {
            inner.threads.next_runnable()
        };
        let Some(id) = id else {
            return Ok(false);
        };
        inner.threads.cursor = id;
        let thread = inner.threads.get(id)?;
        thread.status = Status::Running;
        (
            id,
            thread.core.take().expect("explicit continuation"),
            thread.frame.take().expect("explicit thread state"),
        )
    };
    let mut state = lock(task)?;
    frame.backpressure = state.backpressure;
    frame.waiting_to_enter = state.waiting_to_enter;
    frame.exclusive.clone_from(&state.exclusive);
    synchronize(&mut frame)?;
    let previous = std::mem::replace(&mut *state, frame);
    drop(state);
    let result = core.resume(store);
    poison_if_trapped(task, &result);
    let mut state = lock(task)?;
    synchronize(&mut state)?;
    let mut previous = previous;
    previous.backpressure = state.backpressure;
    previous.waiting_to_enter = state.waiting_to_enter;
    previous.exclusive.clone_from(&state.exclusive);
    lock(&state.outcome)?.returned.clone_from(&state.returned);
    previous
        .returned
        .clone_from(&lock(&previous.outcome)?.returned);
    let frame = std::mem::replace(&mut *state, previous);
    drop(state);
    let mut inner = lock(&table.inner)?;
    match result {
        Poll::Ready(result) => {
            inner.threads.entries.remove(&id);
            drop(inner);
            result?;
        }
        Poll::Pending => {
            let thread = inner.threads.get(id)?;
            if thread.status == Status::Running {
                thread.status = Status::Waiting;
            }
            thread.core = Some(core);
            thread.frame = Some(frame);
        }
    }
    Ok(true)
}

pub(super) fn resume(
    core: &mut CoreContinuation,
    task: &Arc<Mutex<ComponentTaskState>>,
    store: &mut Store,
) -> Poll<Result<Vec<Value>, Trap>> {
    // Host-created/synthetic lifts need no instance-local thread table until
    // they opt into guest thread built-ins.
    if task
        .lock()
        .is_ok_and(|state| state.thread_table.upgrade().is_none())
    {
        return core.resume(store);
    }
    let result = (|| {
        synchronize(&mut *lock(task)?)?;
        let id = current(task)?;
        let table = table(&*lock(task)?)?;
        let can_run = lock(&table.inner)?.threads.get(id)?.status != Status::Suspended;
        let result = if can_run {
            let result = core.resume(store);
            synchronize(&mut *lock(task)?)?;
            poison_if_trapped(task, &result);
            result
        } else {
            Poll::Pending
        };
        if result.is_ready() {
            return Ok(result);
        }
        {
            let mut inner = lock(&table.inner)?;
            if inner.threads.get(id)?.status == Status::Running {
                inner.threads.get(id)?.status = Status::Waiting;
            }
        }
        progress(task, store)?;
        // Direct switches are followed before returning to an async caller.
        loop {
            let target = lock(&table.inner)?.threads.switch_to;
            if target.is_none() {
                break;
            }
            if !progress(task, store)? {
                break;
            }
        }
        Ok(Poll::Pending)
    })();
    match result {
        Ok(poll) => poll,
        Err(trap) => Poll::Ready(Err(trap)),
    }
}

fn poison_if_trapped(
    task: &Arc<Mutex<ComponentTaskState>>,
    result: &Poll<Result<Vec<Value>, Trap>>,
) {
    if matches!(result, Poll::Ready(Err(trap)) if !matches!(trap, Trap::ProcessExit(_))) {
        if let Ok(state) = task.lock() {
            state
                .poisoned
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

pub(super) fn blocked(task: &Arc<Mutex<ComponentTaskState>>) -> Result<bool, Trap> {
    let state = lock(task)?;
    let table = table(&state)?;
    let mut inner = lock(&table.inner)?;
    let Some(id) = state.thread_index else {
        return Ok(false);
    };
    Ok(inner.threads.get(id)?.status != Status::Ready
        && !inner
            .threads
            .entries
            .values()
            .any(|t| t.core.is_some() && t.status == Status::Ready))
}

#[cfg(test)]
mod tests {
    use super::super::{CanonicalValue, ComponentLinker, Engine};
    use super::*;
    #[test]
    fn pending_io_cannot_starve_ready_threads_or_other_io() {
        let function = FunctionHandle::host(
            FunctionType {
                parameters: vec![],
                results: vec![],
            },
            |_| Ok(vec![]),
        );
        let mut threads = Threads::default();
        for status in [Status::Waiting, Status::Ready, Status::Ready] {
            threads
                .insert(Thread {
                    status,
                    core: Some(CoreContinuation::new(function.clone(), vec![]).unwrap()),
                    frame: Some(ComponentTaskState::default()),
                })
                .unwrap();
        }
        assert_eq!(threads.next_runnable(), Some(2));
        threads.cursor = 2;
        assert_eq!(threads.next_runnable(), Some(3));
        threads.cursor = 3;
        assert_eq!(threads.next_runnable(), Some(2));
        threads.get(2).unwrap().status = Status::Waiting;
        threads.get(3).unwrap().status = Status::Waiting;
        assert_eq!(threads.next_runnable(), Some(1));
        threads.cursor = 1;
        assert_eq!(threads.next_runnable(), Some(2));
    }
    #[test]
    fn switches_deep_stacks_and_keeps_thread_contexts_separate() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../../examples/component/cooperative-threads.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        store.set_fuel(100_000);
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        for _ in 0..3 {
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(42))
            );
            assert!(
                instance
                    .0
                    .owned_waitables
                    .as_ref()
                    .unwrap()
                    .inner
                    .lock()
                    .unwrap()
                    .threads
                    .entries
                    .is_empty()
            );
        }
    }
}
