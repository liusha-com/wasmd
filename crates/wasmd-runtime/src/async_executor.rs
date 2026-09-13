use crate::{CancellationHandle, FunctionHandle, Instance, Store, Trap, Value};
use std::future::Future;
use std::num::{NonZeroU64, NonZeroUsize};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::task::{Context, Poll, Wake, Waker};

const DEFAULT_QUEUED_CALLS_PER_WORKER: usize = 256;
const QUEUE_FULL_TRAP: &str = "asynchronous executor queue is full";
const EXECUTOR_STOPPED_TRAP: &str = "asynchronous executor worker pool stopped";

/// Configuration for asynchronous Store execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AsyncConfig {
    /// Fixed number of worker threads shared by cloned executor handles.
    pub worker_threads: NonZeroUsize,
    /// Number of interpreter checkpoints between cooperative thread yields.
    pub cooperative_yield_interval: NonZeroU64,
    /// Whether dropping an unfinished call requests Store cancellation.
    pub cancel_on_drop: bool,
}

impl Default for AsyncConfig {
    fn default() -> Self {
        let available = std::thread::available_parallelism()
            .unwrap_or(NonZeroUsize::MIN)
            .get();
        Self {
            worker_threads: NonZeroUsize::new(available.min(4)).expect("positive worker count"),
            cooperative_yield_interval: NonZeroU64::new(10_000).expect("non-zero constant"),
            cancel_on_drop: true,
        }
    }
}

/// Runtime-neutral executor for moving a Store onto an asynchronous execution task.
///
/// The returned [`AsyncCall`] implements [`Future`] without depending on a particular async
/// runtime. Core execution happens on a bounded worker pool and cooperatively yields its worker
/// thread at the configured Store checkpoint interval. The Store is returned in
/// [`AsyncOutcome`] so it cannot be used concurrently while execution is active.
#[derive(Clone)]
pub struct AsyncExecutor {
    config: AsyncConfig,
    inner: Arc<ExecutorInner>,
}

/// Point-in-time operational counters for an [`AsyncExecutor`].
///
/// Counters are monotonically increasing except for `queued` and `active`. A snapshot does not
/// lock or interrupt workers and is suitable for metrics exporters and health endpoints.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AsyncExecutorMetrics {
    /// Calls accepted by the executor since creation.
    pub submitted: u64,
    /// Accepted calls that began executing on a worker.
    pub started: u64,
    /// Calls that returned an outcome, including traps.
    pub completed: u64,
    /// Completed calls whose operation returned a trap.
    pub trapped: u64,
    /// Trapped calls terminated by cooperative cancellation.
    pub cancelled: u64,
    /// Host-operation panics converted into stable traps.
    pub panicked: u64,
    /// Calls rejected by bounded admission.
    pub rejected: u64,
    /// Accepted calls currently waiting to start.
    pub queued: usize,
    /// Calls currently executing on workers.
    pub active: usize,
    /// Highest observed number of calls waiting to start.
    pub peak_queued: usize,
    /// Highest observed number of concurrently executing calls.
    pub peak_active: usize,
}

impl AsyncExecutor {
    /// Creates an executor with an explicit scheduling policy.
    ///
    /// # Panics
    ///
    /// Panics if the operating system cannot create the configured worker threads.
    #[must_use]
    pub fn new(config: AsyncConfig) -> Self {
        let queue_capacity = config
            .worker_threads
            .get()
            .saturating_mul(DEFAULT_QUEUED_CALLS_PER_WORKER);
        Self::with_queue_capacity(config, queue_capacity)
    }

    /// Creates an executor with a bounded admission queue.
    ///
    /// Calls beyond the running-worker plus queue limit complete immediately with a stable host
    /// trap and return their Store. A zero capacity permits only calls that can be admitted to a
    /// worker slot immediately.
    ///
    /// # Panics
    ///
    /// Panics if the operating system cannot create the configured worker threads.
    #[must_use]
    pub fn with_queue_capacity(config: AsyncConfig, queue_capacity: usize) -> Self {
        let (sender, receiver) = mpsc::channel::<Job>();
        let receiver = Arc::new(Mutex::new(receiver));
        let metrics = Arc::new(ExecutorMetrics::default());
        for index in 0..config.worker_threads.get() {
            let receiver = receiver.clone();
            std::thread::Builder::new()
                .name(format!("wasmd-async-worker-{index}"))
                .spawn(move || worker_loop(&receiver))
                .expect("failed to spawn Wasmd asynchronous Store worker");
        }
        Self {
            config,
            inner: Arc::new(ExecutorInner {
                sender,
                queue_capacity,
                admission_limit: config.worker_threads.get().saturating_add(queue_capacity),
                admitted: AtomicUsize::new(0),
                metrics,
            }),
        }
    }

    /// Returns this executor's scheduling policy.
    #[must_use]
    pub const fn config(&self) -> AsyncConfig {
        self.config
    }

    /// Maximum number of admitted calls waiting behind the worker slots.
    #[must_use]
    pub fn queue_capacity(&self) -> usize {
        self.inner.queue_capacity
    }

    /// Reads lock-free executor counters for observability and overload control.
    #[must_use]
    pub fn metrics(&self) -> AsyncExecutorMetrics {
        self.inner.metrics.snapshot()
    }

    /// Runs one Store-owned operation asynchronously.
    ///
    /// # Panics
    ///
    /// A panic inside the operation is converted into a host trap and does not unwind through
    /// the async runtime.
    #[must_use]
    pub fn execute<T, F>(&self, mut store: Store, operation: F) -> AsyncCall<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> Result<T, Trap> + Send + 'static,
    {
        store.publish_backtrace(None);
        let previous_yield_interval = store.cooperative_yield_interval();
        store.set_cooperative_yield_interval(Some(self.config.cooperative_yield_interval));
        store.set_async_execution(true);
        let cancellation = store.cancellation_handle();
        let shared = Arc::new(Shared::default());
        if !self.inner.try_admit() {
            store.set_async_execution(false);
            store.set_cooperative_yield_interval(previous_yield_interval);
            self.inner.metrics.rejected.fetch_add(1, Ordering::Relaxed);
            shared.complete(AsyncOutcome {
                store,
                result: Err(Trap::Host(QUEUE_FULL_TRAP.into())),
            });
            return AsyncCall {
                shared,
                cancellation,
                cancel_on_drop: self.config.cancel_on_drop,
                terminated: false,
            };
        }
        self.inner.metrics.submitted.fetch_add(1, Ordering::Relaxed);
        let queued = self.inner.metrics.queued.fetch_add(1, Ordering::Relaxed) + 1;
        update_peak(&self.inner.metrics.peak_queued, queued);
        let worker_shared = shared.clone();
        let inner = self.inner.clone();
        let job = Box::new(move || {
            inner.metrics.queued.fetch_sub(1, Ordering::Relaxed);
            inner.metrics.started.fetch_add(1, Ordering::Relaxed);
            let active = inner.metrics.active.fetch_add(1, Ordering::Relaxed) + 1;
            update_peak(&inner.metrics.peak_active, active);
            let attempted =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(&mut store)));
            let result = attempted.unwrap_or_else(|_| {
                store.publish_backtrace(None);
                inner.metrics.panicked.fetch_add(1, Ordering::Relaxed);
                Err(Trap::Host("asynchronous execution task panicked".into()))
            });
            if result.is_ok() {
                store.publish_backtrace(None);
            }
            if let Err(trap) = &result {
                inner.metrics.trapped.fetch_add(1, Ordering::Relaxed);
                if matches!(trap, Trap::Cancelled) {
                    inner.metrics.cancelled.fetch_add(1, Ordering::Relaxed);
                }
            }
            store.set_async_execution(false);
            store.set_cooperative_yield_interval(previous_yield_interval);
            inner.metrics.active.fetch_sub(1, Ordering::Relaxed);
            inner.metrics.completed.fetch_add(1, Ordering::Relaxed);
            inner.admitted.fetch_sub(1, Ordering::Release);
            worker_shared.complete(AsyncOutcome { store, result });
        }) as Job;
        if let Err(error) = self.inner.sender.send(job) {
            self.inner.metrics.queued.fetch_sub(1, Ordering::Relaxed);
            self.inner.metrics.rejected.fetch_add(1, Ordering::Relaxed);
            self.inner.admitted.fetch_sub(1, Ordering::Release);
            // The receiver can disappear only if every worker has exited. Running the returned
            // closure would execute guest code on the caller, so discard it and report through a
            // separate completion path before the captured Store becomes inaccessible.
            drop(error.0);
            // Worker creation is all-or-nothing and worker_loop never panics, making this branch
            // unreachable in normal operation. Keep a deterministic diagnostic if that changes.
            panic!("{EXECUTOR_STOPPED_TRAP}");
        }
        AsyncCall {
            shared,
            cancellation,
            cancel_on_drop: self.config.cancel_on_drop,
            terminated: false,
        }
    }

    /// Invokes a Core WebAssembly function asynchronously while retaining exclusive Store
    /// ownership for the duration of the call.
    #[must_use]
    pub fn call(
        &self,
        store: Store,
        function: FunctionHandle,
        arguments: Vec<Value>,
    ) -> AsyncCall<Vec<Value>> {
        self.execute(store, move |store| function.call(store, &arguments))
    }

    /// Invokes an exported Core WebAssembly function asynchronously.
    #[must_use]
    pub fn invoke(
        &self,
        store: Store,
        instance: Instance,
        name: impl Into<String>,
        arguments: Vec<Value>,
    ) -> AsyncCall<Vec<Value>> {
        let name = name.into();
        self.execute(store, move |store| {
            instance.invoke(store, &name, &arguments)
        })
    }
}

impl Default for AsyncExecutor {
    fn default() -> Self {
        Self::new(AsyncConfig::default())
    }
}

impl std::fmt::Debug for AsyncExecutor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AsyncExecutor")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

struct ExecutorInner {
    sender: mpsc::Sender<Job>,
    queue_capacity: usize,
    admission_limit: usize,
    admitted: AtomicUsize,
    metrics: Arc<ExecutorMetrics>,
}

impl ExecutorInner {
    fn try_admit(&self) -> bool {
        let mut current = self.admitted.load(Ordering::Relaxed);
        loop {
            if current >= self.admission_limit {
                return false;
            }
            match self.admitted.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }
}

#[derive(Debug, Default)]
struct ExecutorMetrics {
    submitted: AtomicU64,
    started: AtomicU64,
    completed: AtomicU64,
    trapped: AtomicU64,
    cancelled: AtomicU64,
    panicked: AtomicU64,
    rejected: AtomicU64,
    queued: AtomicUsize,
    active: AtomicUsize,
    peak_queued: AtomicUsize,
    peak_active: AtomicUsize,
}

impl ExecutorMetrics {
    fn snapshot(&self) -> AsyncExecutorMetrics {
        AsyncExecutorMetrics {
            submitted: self.submitted.load(Ordering::Relaxed),
            started: self.started.load(Ordering::Relaxed),
            completed: self.completed.load(Ordering::Relaxed),
            trapped: self.trapped.load(Ordering::Relaxed),
            cancelled: self.cancelled.load(Ordering::Relaxed),
            panicked: self.panicked.load(Ordering::Relaxed),
            rejected: self.rejected.load(Ordering::Relaxed),
            queued: self.queued.load(Ordering::Relaxed),
            active: self.active.load(Ordering::Relaxed),
            peak_queued: self.peak_queued.load(Ordering::Relaxed),
            peak_active: self.peak_active.load(Ordering::Relaxed),
        }
    }
}

fn update_peak(peak: &AtomicUsize, candidate: usize) {
    let mut current = peak.load(Ordering::Relaxed);
    while candidate > current {
        match peak.compare_exchange_weak(current, candidate, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

fn worker_loop(receiver: &Mutex<mpsc::Receiver<Job>>) {
    loop {
        let job = receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv();
        match job {
            Ok(job) => job(),
            Err(_) => return,
        }
    }
}

struct HostThreadWake(std::thread::Thread);

impl Wake for HostThreadWake {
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

pub(crate) fn drive_host_future<T>(
    store: &Store,
    mut future: Pin<&mut (dyn Future<Output = Result<T, Trap>> + Send)>,
) -> Result<T, Trap> {
    let waker = Waker::from(Arc::new(HostThreadWake(std::thread::current())));
    let _registration = InterruptRegistration {
        store,
        waker: &waker,
    };
    let mut context = Context::from_waker(&waker);
    loop {
        store.check_interrupt()?;
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => return result,
            Poll::Pending => {
                store.register_interrupt_waker(&waker);
                store.check_interrupt()?;
                std::thread::park();
            }
        }
    }
}

/// The completed value and exclusive Store returned by an asynchronous invocation.
#[derive(Debug)]
pub struct AsyncOutcome<T> {
    store: Store,
    result: Result<T, Trap>,
}

impl<T> AsyncOutcome<T> {
    /// Borrows the returned Store.
    #[must_use]
    pub const fn store(&self) -> &Store {
        &self.store
    }

    /// Mutably borrows the returned Store.
    #[must_use]
    pub const fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    /// Borrows the operation result.
    pub const fn result(&self) -> &Result<T, Trap> {
        &self.result
    }

    /// Separates the returned Store and operation result.
    pub fn into_parts(self) -> (Store, Result<T, Trap>) {
        (self.store, self.result)
    }
}

/// Future returned by [`AsyncExecutor::execute`].
///
/// Dropping an unfinished call requests cooperative cancellation by default. Use [`Self::cancel`]
/// when cancellation must be requested while retaining the future for its final outcome.
#[derive(Debug)]
pub struct AsyncCall<T> {
    shared: Arc<Shared<T>>,
    cancellation: CancellationHandle,
    cancel_on_drop: bool,
    terminated: bool,
}

impl<T> AsyncCall<T> {
    /// Requests cooperative cancellation of the running Store.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    /// Returns a clone of the thread-safe cancellation handle.
    #[must_use]
    pub fn cancellation_handle(&self) -> CancellationHandle {
        self.cancellation.clone()
    }

    /// Returns whether the worker has produced an outcome.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.shared.is_finished()
    }

    /// Blocks the current thread until execution finishes.
    ///
    /// Async callers should normally await this value instead.
    #[must_use]
    pub fn wait(mut self) -> AsyncOutcome<T> {
        let outcome = self.shared.wait();
        self.terminated = true;
        outcome
    }
}

impl<T> Future for AsyncCall<T> {
    type Output = AsyncOutcome<T>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        assert!(!self.terminated, "polled AsyncCall after completion");
        match self.shared.poll(context.waker()) {
            Poll::Ready(outcome) => {
                self.terminated = true;
                Poll::Ready(outcome)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<T> Drop for AsyncCall<T> {
    fn drop(&mut self) {
        if self.cancel_on_drop && !self.terminated && !self.shared.is_finished() {
            self.cancellation.cancel();
        }
    }
}

#[derive(Debug)]
struct Shared<T> {
    state: Mutex<SharedState<T>>,
    completed: Condvar,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(SharedState::default()),
            completed: Condvar::new(),
        }
    }
}

impl<T> Shared<T> {
    fn complete(&self, outcome: AsyncOutcome<T>) {
        let waker = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.outcome = Some(outcome);
            state.finished = true;
            state.waker.take()
        };
        self.completed.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn poll(&self, waker: &Waker) -> Poll<AsyncOutcome<T>> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(outcome) = state.outcome.take() {
            return Poll::Ready(outcome);
        }
        state.waker = Some(waker.clone());
        Poll::Pending
    }

    fn wait(&self) -> AsyncOutcome<T> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(outcome) = state.outcome.take() {
                return outcome;
            }
            state = self
                .completed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn is_finished(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finished
    }
}

#[derive(Debug)]
struct SharedState<T> {
    finished: bool,
    outcome: Option<AsyncOutcome<T>>,
    waker: Option<Waker>,
}

impl<T> Default for SharedState<T> {
    fn default() -> Self {
        Self {
            finished: false,
            outcome: None,
            waker: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    struct ThreadWake(std::thread::Thread);

    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::park(),
            }
        }
    }

    #[test]
    fn returns_store_and_result_after_cooperative_yields() {
        let executor = AsyncExecutor::new(AsyncConfig {
            worker_threads: NonZeroUsize::new(1).unwrap(),
            cooperative_yield_interval: NonZeroU64::new(4).unwrap(),
            cancel_on_drop: true,
        });
        let call = executor.execute(Store::default(), |store| {
            for _ in 0..17 {
                store.consume_fuel()?;
            }
            Ok(42)
        });
        let outcome = block_on(call);
        assert_eq!(outcome.result(), &Ok(42));
        assert_eq!(outcome.store().cooperative_yield_count(), 4);
    }

    #[test]
    fn explicit_cancellation_returns_the_store() {
        let call =
            AsyncExecutor::default().execute(Store::default(), |store| -> Result<(), Trap> {
                loop {
                    store.consume_fuel()?;
                }
            });
        call.cancel();
        let (store, result) = call.wait().into_parts();
        assert_eq!(result, Err(Trap::Cancelled));
        assert!(store.cancellation_handle().is_cancelled());
    }

    #[test]
    fn dropping_a_call_requests_cancellation() {
        let (sender, receiver) = mpsc::channel();
        let call =
            AsyncExecutor::default().execute(Store::default(), move |store| -> Result<(), Trap> {
                let result = loop {
                    if let Err(trap) = store.consume_fuel() {
                        break Err(trap);
                    }
                };
                sender.send(result.clone()).unwrap();
                result
            });
        drop(call);
        assert_eq!(receiver.recv().unwrap(), Err(Trap::Cancelled));
    }

    #[test]
    fn worker_panics_are_stable_host_traps() {
        let outcome = AsyncExecutor::default()
            .execute(Store::default(), |_| -> Result<(), Trap> {
                panic!("guest worker")
            })
            .wait();
        assert_eq!(
            outcome.result(),
            &Err(Trap::Host("asynchronous execution task panicked".into()))
        );
    }

    #[test]
    fn worker_count_bounds_concurrent_execution() {
        let executor = AsyncExecutor::new(AsyncConfig {
            worker_threads: NonZeroUsize::new(1).unwrap(),
            ..AsyncConfig::default()
        });
        let (first_started_tx, first_started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first = executor.execute(Store::default(), move |_| {
            first_started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(1)
        });
        first_started_rx.recv().unwrap();

        let (second_started_tx, second_started_rx) = mpsc::channel();
        let second = executor.execute(Store::default(), move |_| {
            second_started_tx.send(()).unwrap();
            Ok(2)
        });
        assert_eq!(
            second_started_rx.recv_timeout(Duration::from_millis(20)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        release_tx.send(()).unwrap();
        assert_eq!(first.wait().result(), &Ok(1));
        second_started_rx.recv().unwrap();
        assert_eq!(second.wait().result(), &Ok(2));
    }

    #[test]
    fn bounded_queue_rejects_without_losing_the_store() {
        let executor = AsyncExecutor::with_queue_capacity(
            AsyncConfig {
                worker_threads: NonZeroUsize::new(1).unwrap(),
                ..AsyncConfig::default()
            },
            1,
        );
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first = executor.execute(Store::default(), move |_| {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(1)
        });
        started_rx.recv().unwrap();
        let second = executor.execute(Store::default(), |_| Ok(2));
        let prior_interval = NonZeroU64::new(17).unwrap();
        let mut rejected_store = Store::default();
        rejected_store.set_cooperative_yield_interval(Some(prior_interval));
        let rejected = executor.execute(rejected_store, |_| Ok(3)).wait();
        assert_eq!(rejected.result(), &Err(Trap::Host(QUEUE_FULL_TRAP.into())));
        assert_eq!(
            rejected.store().cooperative_yield_interval(),
            Some(prior_interval)
        );
        let during_overload = executor.metrics();
        assert_eq!(during_overload.submitted, 2);
        assert_eq!(during_overload.rejected, 1);
        assert_eq!(during_overload.active, 1);
        assert_eq!(during_overload.queued, 1);
        assert_eq!(during_overload.peak_active, 1);

        release_tx.send(()).unwrap();
        assert_eq!(first.wait().result(), &Ok(1));
        assert_eq!(second.wait().result(), &Ok(2));
        assert_eq!(
            executor.metrics(),
            AsyncExecutorMetrics {
                submitted: 2,
                started: 2,
                completed: 2,
                rejected: 1,
                peak_queued: 1,
                peak_active: 1,
                ..AsyncExecutorMetrics::default()
            }
        );
    }

    #[test]
    fn metrics_record_traps_cancellation_and_panics() {
        let executor = AsyncExecutor::with_queue_capacity(AsyncConfig::default(), 8);
        let trapped = executor
            .execute(Store::default(), |_| Err::<(), _>(Trap::OutOfFuel))
            .wait();
        assert_eq!(trapped.result(), &Err(Trap::OutOfFuel));

        let cancelled = executor.execute(Store::default(), |store| -> Result<(), Trap> {
            loop {
                store.consume_fuel()?;
            }
        });
        cancelled.cancel();
        assert_eq!(cancelled.wait().result(), &Err(Trap::Cancelled));

        let panicked = executor
            .execute(Store::default(), |_| -> Result<(), Trap> { panic!("boom") })
            .wait();
        assert!(matches!(panicked.result(), Err(Trap::Host(_))));

        let metrics = executor.metrics();
        assert_eq!(metrics.submitted, 3);
        assert_eq!(metrics.started, 3);
        assert_eq!(metrics.completed, 3);
        assert_eq!(metrics.trapped, 3);
        assert_eq!(metrics.cancelled, 1);
        assert_eq!(metrics.panicked, 1);
        assert_eq!(metrics.rejected, 0);
        assert_eq!(metrics.queued, 0);
        assert_eq!(metrics.active, 0);
    }

    #[test]
    fn concurrent_stress_stays_within_worker_and_queue_bounds() {
        const CALLS: usize = 2_000;
        let config = AsyncConfig {
            worker_threads: NonZeroUsize::new(4).unwrap(),
            ..AsyncConfig::default()
        };
        let executor = AsyncExecutor::with_queue_capacity(config, CALLS);
        let calls = (0..CALLS)
            .map(|value| {
                executor.execute(Store::default(), move |_| {
                    std::thread::yield_now();
                    Ok(value)
                })
            })
            .collect::<Vec<_>>();
        for (expected, call) in calls.into_iter().enumerate() {
            assert_eq!(call.wait().result(), &Ok(expected));
        }
        let metrics = executor.metrics();
        assert_eq!(metrics.submitted, CALLS as u64);
        assert_eq!(metrics.started, CALLS as u64);
        assert_eq!(metrics.completed, CALLS as u64);
        assert_eq!(metrics.rejected, 0);
        assert_eq!(metrics.queued, 0);
        assert_eq!(metrics.active, 0);
        assert!(metrics.peak_active <= config.worker_threads.get());
        assert!(metrics.peak_queued <= CALLS);
    }
}
