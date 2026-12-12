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
    implicit: bool,
    completed: Option<Vec<Value>>,
    status: Status,
    core: Option<CoreContinuation>,
    frame: Option<ComponentTaskState>,
    // An implicit thread's continuation lives in the caller's subtask table.
    parked: Option<ParkedSubtask>,
}

#[derive(Clone)]
pub(super) struct ParkedSubtask {
    pub table: std::sync::Weak<Mutex<super::WaitableSetInner>>,
    pub handle: u32,
    pub callback_loop: bool,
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
    pub(super) explicit_threads: usize,
    cancellation_requested: bool,
    cancellation_delivered: bool,
    cancelled: bool,
}

pub(super) fn synchronize(state: &mut ComponentTaskState) -> Result<(), Trap> {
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
    fn next_runnable(&self, exclusive: bool) -> Option<u32> {
        use std::ops::Bound::{Excluded, Unbounded};
        // Ready guest work always precedes polling external I/O. Rotate within
        // each class so a perpetually pending low index cannot starve a producer.
        for status in [Status::Ready, Status::Waiting] {
            if let Some((&id, _)) = self
                .entries
                .range((Excluded(self.cursor), Unbounded))
                .chain(self.entries.range(..=self.cursor))
                .filter(|(_, t)| !exclusive || !t.parked.as_ref().is_some_and(|p| p.callback_loop))
                .find(|(_, t)| {
                    t.status == status
                        && (t.core.is_some() || (status == Status::Ready && t.parked.is_some()))
                })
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
    pub(super) fn suspended_without_resumer(&self, id: u32, exclusive: bool) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|thread| thread.status == Status::Suspended)
            && self.entries.values().all(|thread| {
                thread.status == Status::Suspended
                    || (exclusive && thread.parked.as_ref().is_some_and(|p| p.callback_loop))
            })
    }
    fn insert(&mut self, thread: Thread) -> Option<u32> {
        if self.entries.len() >= 65_536 || self.next == 0x0fff_ffff {
            return None;
        }
        self.next += 1;
        self.entries.insert(self.next, thread);
        Some(self.next)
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
    let index = lock(&table.inner)?
        .threads
        .insert(Thread {
            implicit: true,
            completed: None,
            status: Status::Running,
            core: None,
            frame: None,
            parked: None,
        })
        .ok_or_else(|| Trap::Host("component thread limit exceeded".into()))?;
    state.thread_index = Some(index);
    Ok(index)
}

pub(super) fn park_subtask(
    frame: &ComponentTaskState,
    owner: Option<ParkedSubtask>,
    callback_yielded: bool,
) -> Result<(), Trap> {
    if let Some(index) = frame.thread_index {
        let table = table(frame)?;
        let mut inner = lock(&table.inner)?;
        let thread = inner.threads.get(index)?;
        thread.parked = owner;
        if thread.parked.as_ref().is_some_and(|p| p.callback_loop) {
            thread.status = if callback_yielded {
                Status::Ready
            } else {
                Status::Waiting
            };
        }
    }
    Ok(())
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
    frame.cancellable_block = false;
    frame.waiting_set = None;
    let table = table(&frame)?;
    let core = CoreContinuation::new(function, vec![values[1].clone()])?;
    let mut inner = lock(&table.inner)?;
    let Some(id) = inner.threads.insert(Thread {
        implicit: false,
        completed: None,
        status: Status::Suspended,
        core: Some(core),
        frame: None,
        parked: None,
    }) else {
        return Ok(vec![Value::I32(u32::MAX)]);
    };
    frame.thread_index = Some(id);
    lock(&frame.outcome)?.explicit_threads += 1;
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
                            if other == index || (!promote && status != Status::Suspended) {
                                return Err(Trap::Host(
                                    "cannot resume thread which is not suspended".into(),
                                ));
                            }
                        }
                    }
                    if cancellable && state.cancellation_requested && !state.cancellation_delivered
                    {
                        state.cancellation_delivered = true;
                        state.cancellable_block = false;
                        inner.threads.get(index)?.status = Status::Running;
                        return Ok(Some(1));
                    }
                    if suspended {
                        if inner.threads.get(index)?.status == Status::Suspended {
                            return Ok(None);
                        }
                        inner.threads.get(index)?.status = Status::Running;
                        state.cancellable_block = false;
                        return Ok(Some(0));
                    }
                    if let Some(other) = other {
                        let target = inner.threads.get(other)?;
                        let locked_callback =
                            target.parked.as_ref().is_some_and(|p| p.callback_loop)
                                && state
                                    .exclusive
                                    .as_ref()
                                    .and_then(std::sync::Weak::upgrade)
                                    .is_some();
                        // A callback waiting on a set may already have an event.
                        // The targeted poll checks it without running another job.
                        let callback_wait = target.status == Status::Waiting
                            && target.parked.as_ref().is_some_and(|p| p.callback_loop);
                        if !promote
                            || ((target.status == Status::Ready || callback_wait)
                                && !locked_callback)
                        {
                            if !promote {
                                target.status = Status::Ready;
                            }
                            inner.threads.switch_to = Some(other);
                        }
                    }
                    inner.threads.get(index)?.status = if yield_ {
                        Status::Ready
                    } else {
                        Status::Suspended
                    };
                    suspended = true;
                    state.cancellable_block = cancellable;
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
    let state = lock(task)?;
    let exclusive = state
        .exclusive
        .as_ref()
        .and_then(std::sync::Weak::upgrade)
        .is_some();
    let table = table(&state)?;
    drop(state);
    let (id, mut core, mut frame) = {
        let mut inner = lock(&table.inner)?;
        let requested = inner.threads.switch_to.take();
        let id = requested.or_else(|| inner.threads.next_runnable(exclusive));
        let Some(id) = id else {
            return Ok(false);
        };
        inner.threads.cursor = id;
        let thread = inner.threads.get(id)?;
        if let Some(owner) = thread.parked.clone() {
            drop(inner);
            let Some(inner) = owner.table.upgrade() else {
                return Ok(false);
            };
            let active = std::mem::take(&mut lock(task)?.active);
            let result = ComponentWaitableSetTable { inner }.progress_subtask(
                owner.handle,
                store,
                requested.is_none(),
            );
            lock(task)?.active = active;
            return result.map_err(super::component_host_trap);
        }
        if thread.core.is_none() {
            // A running activation still owns its continuation.
            return Ok(false);
        }
        thread.status = Status::Running;
        (
            id,
            thread.core.take().expect("parked continuation"),
            thread.frame.take().expect("parked thread state"),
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
            let thread = inner.threads.get(id)?;
            if thread.implicit {
                // The owning sync call will lift the result once the nested
                // calls above it have unwound.
                thread.frame = Some(frame);
                thread.completed = Some(result?);
                return Ok(true);
            }
            inner.threads.entries.remove(&id);
            drop(inner);
            lock(&frame.outcome)?.explicit_threads -= 1;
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
    core: &mut Option<CoreContinuation>,
    task: &Arc<Mutex<ComponentTaskState>>,
    store: &mut Store,
    synchronous: bool,
) -> Poll<Result<Vec<Value>, Trap>> {
    // Host-created/synthetic lifts need no instance-local thread table until
    // they opt into guest thread built-ins.
    if task
        .lock()
        .is_ok_and(|state| state.thread_table.upgrade().is_none())
    {
        return core.as_mut().expect("active continuation").resume(store);
    }
    let result = (|| {
        synchronize(&mut *lock(task)?)?;
        let id = current(task)?;
        let state = lock(task)?;
        let table = table(&state)?;
        let deliver_cancel = state.cancellable_block
            && state.cancellation_requested
            && !state.cancellation_delivered;
        drop(state);
        let can_run =
            deliver_cancel || lock(&table.inner)?.threads.get(id)?.status != Status::Suspended;
        let result = if can_run {
            let result = core.as_mut().expect("active continuation").resume(store);
            synchronize(&mut *lock(task)?)?;
            poison_if_trapped(task, &result);
            result
        } else {
            Poll::Pending
        };
        if result.is_ready() {
            return Ok(result);
        }
        let parked = {
            let state = lock(task)?;
            let mut inner = lock(&table.inner)?;
            let thread = inner.threads.get(id)?;
            if thread.status == Status::Running {
                thread.status = Status::Waiting;
            }
            // A nested synchronous call can explicitly resume this suspended
            // ancestor before its Rust caller regains control.
            let park = synchronous && matches!(thread.status, Status::Suspended | Status::Ready);
            if park {
                thread.frame = Some(state.clone());
                thread.core = core.take();
            }
            park
        };
        let progressed = (|| -> Result<bool, Trap> {
            let progressed = progress(task, store)?;
            // Direct switches are followed before returning to the caller.
            while lock(&table.inner)?.threads.switch_to.is_some() {
                if !progress(task, store)? {
                    break;
                }
            }
            Ok(progressed)
        })();
        if parked {
            let mut state = lock(task)?;
            let mut inner = lock(&table.inner)?;
            let thread = inner.threads.get(id)?;
            let mut frame = thread.frame.take().expect("parked caller frame");
            frame.backpressure = state.backpressure;
            frame.waiting_to_enter = state.waiting_to_enter;
            frame.exclusive.clone_from(&state.exclusive);
            *state = frame;
            *core = thread.core.take();
            if let Some(result) = thread.completed.take() {
                progressed?;
                return Ok(Poll::Ready(Ok(result)));
            }
        }
        // A helper may have completed the wait and exited. Repoll the
        // waiting continuation once after progress, even if no helper remains.
        if !progressed? && synchronous && !lock(&table.inner)?.threads.has_ready() {
            return Err(Trap::Host(
                "cannot block a synchronous task before returning".into(),
            ));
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

#[cfg(test)]
mod tests {
    use super::super::{CanonicalValue, ComponentLinker, Engine};
    use super::*;
    #[test]
    fn new_indirect_returns_minus_one_on_exhaustion_after_validating_the_target() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(
                    r#"(component
            (core module $m (table (export "t") 2 funcref)
              (func $start (param i32)) (elem (i32.const 0) func $start))
            (core instance $m (instantiate $m))
            (alias core export $m "t" (core table $t))
            (core type $ft (func (param i32)))
            (canon thread.new-indirect $ft (core table $t) (core func $new))
            (func (export "new") (param "index" u32) (param "arg" u32) (result u32)
              (canon lift (core func $new))))"#,
                )
                .unwrap(),
            )
            .unwrap();
        for (table_index, expected) in [(0, Ok(u32::MAX)), (1, Err("null"))] {
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &ComponentLinker::new(), &mut store)
                .unwrap();
            // The implicitly created thread takes the last available index.
            let waitables = instance.0.owned_waitables.as_ref().unwrap();
            waitables.inner.lock().unwrap().threads.next = 0x0fff_fffe;
            let result = instance.invoke(
                &mut store,
                "new",
                &[CanonicalValue::U32(table_index), CanonicalValue::U32(0)],
            );
            match expected {
                Ok(value) => assert_eq!(result.unwrap(), Some(CanonicalValue::U32(value))),
                Err(message) => assert!(result.unwrap_err().message().contains(message)),
            }
            assert!(waitables.inner.lock().unwrap().threads.entries.is_empty());
        }
    }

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
                    implicit: false,
                    completed: None,
                    status,
                    core: Some(CoreContinuation::new(function.clone(), vec![]).unwrap()),
                    frame: Some(ComponentTaskState::default()),
                    parked: None,
                })
                .unwrap();
        }
        assert_eq!(threads.next_runnable(false), Some(2));
        threads.cursor = 2;
        assert_eq!(threads.next_runnable(false), Some(3));
        threads.cursor = 3;
        assert_eq!(threads.next_runnable(false), Some(2));
        threads.get(2).unwrap().status = Status::Waiting;
        threads.get(3).unwrap().status = Status::Waiting;
        assert_eq!(threads.next_runnable(false), Some(1));
        threads.cursor = 1;
        assert_eq!(threads.next_runnable(false), Some(2));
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
