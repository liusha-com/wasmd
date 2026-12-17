//! Both HTTP listeners share one FIFO and the same set of request workers.

use std::{
    collections::VecDeque,
    io,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use tokio::sync::oneshot;

use super::{
    CliError, Engine, GuestResponseData, ServeOptions, ServiceArtifact, reactor, respond_request,
};

const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Job {
    pub request: Result<hyper::Request<Vec<u8>>, GuestResponseData>,
    pub reply: oneshot::Sender<GuestResponseData>,
    pub started: Instant,
}

pub(super) type Submit<'a> = dyn Fn(Job) -> Result<(), &'static str> + 'a;

pub(super) fn with_workers(
    engine: &Engine,
    artifact: &ServiceArtifact,
    options: &ServeOptions,
    serve: impl FnOnce(&Submit<'_>) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let pool = Pool::<Job>::new();
    thread::scope(|scope| {
        let pool = &pool;
        let spawn = move |id| {
            thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let mut worker = reactor::Worker::new(id);
                    while let Some(job) = pool.take(id, IDLE_TIMEOUT) {
                        if job.reply.is_closed() {
                            pool.finish();
                            continue;
                        }
                        let response = respond_request(
                            engine,
                            artifact,
                            options,
                            &mut worker,
                            job.request,
                            job.started,
                        );
                        // Publish availability before waking Hyper. A client can
                        // issue its next request as soon as the reply is visible.
                        pool.finish();
                        let _ = job.reply.send(response);
                    }
                })
                .map(drop)
        };
        let result = serve(&|job| pool.submit(job, spawn));
        pool.close();
        result
    })
}

struct Pool<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
}

struct State<T> {
    pending: VecDeque<T>,
    workers: usize,
    busy: usize,
    next_id: usize,
    closed: bool,
}

impl<T> State<T> {
    fn start_worker(&mut self, spawn: impl FnOnce(usize) -> io::Result<()>) -> io::Result<()> {
        spawn(self.next_id)?;
        self.workers += 1;
        self.next_id += 1;
        Ok(())
    }
}

impl<T> Pool<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(State {
                pending: VecDeque::new(),
                workers: 0,
                busy: 0,
                next_id: 0,
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit(
        &self,
        request: T,
        spawn: impl FnOnce(usize) -> io::Result<()>,
    ) -> Result<(), &'static str> {
        let mut state = self.lock();
        // A starting or notified worker is available, but an earlier request
        // may already need it. Reserve each available worker only once.
        let need_worker = state.pending.len() >= state.workers - state.busy;
        // Existing workers can still drain the queue if the OS refuses a thread.
        if need_worker && state.start_worker(spawn).is_err() && state.workers == 0 {
            return Err("no worker available");
        }
        state.pending.push_back(request);
        self.ready.notify_one();
        Ok(())
    }

    fn take(&self, id: usize, idle_timeout: Duration) -> Option<T> {
        let idle = |s: &mut State<T>| s.pending.is_empty() && !s.closed;
        // Keep the first session warm across quiet periods.
        let mut state = if id == 0 {
            self.ready
                .wait_while(self.lock(), idle)
                .unwrap_or_else(PoisonError::into_inner)
        } else {
            self.ready
                .wait_timeout_while(self.lock(), idle_timeout, idle)
                .unwrap_or_else(PoisonError::into_inner)
                .0
        };
        let request = state.pending.pop_front();
        if request.is_some() {
            state.busy += 1;
        } else {
            state.workers -= 1;
        }
        request
    }

    fn finish(&self) {
        self.lock().busy -= 1;
    }

    fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Pool, io};

    #[test]
    fn a_burst_reserves_each_available_worker_once() {
        let pool = Pool::new();
        // Delay all starts to model arrivals before the workers can take the lock.
        for expected in 0..2 {
            pool.submit(expected, |id| {
                assert_eq!(id, expected);
                Ok(())
            })
            .unwrap();
        }
        for expected in 0..2 {
            assert_eq!(pool.take(1, Duration::ZERO), Some(expected));
            pool.finish();
        }
        assert_eq!(pool.take(1, Duration::ZERO), None);
        assert_eq!(pool.lock().workers, 1);
        pool.submit(2, |_| panic!("first worker is available"))
            .unwrap();
        pool.submit(3, |id| {
            assert_eq!(id, 2, "retired workers do not reuse metric IDs");
            Ok(())
        })
        .unwrap();
        assert_eq!(pool.lock().workers, 2);
    }

    #[test]
    fn sequential_requests_reuse_the_available_session() {
        let pool = Pool::new();
        pool.submit(0, |_| Ok(())).unwrap();
        for request in 0..100 {
            if request != 0 {
                pool.submit(request, |_| panic!("the previous call has returned"))
                    .unwrap();
            }
            assert_eq!(pool.take(0, Duration::ZERO), Some(request));
            pool.finish();
        }
        assert_eq!(pool.lock().workers, 1);
    }

    #[test]
    fn thread_exhaustion_preserves_pending_work_and_shutdown_drains_in_order() {
        let pool = Pool::new();
        let fail = |_| Err(io::Error::other("thread unavailable"));
        assert_eq!(pool.submit(0, fail), Err("no worker available"));
        pool.submit(1, |_| Ok(())).unwrap();
        for request in 2..=100 {
            pool.submit(request, fail).unwrap();
        }
        pool.close();
        for request in 1..=100 {
            assert_eq!(pool.take(0, Duration::ZERO), Some(request));
            pool.finish();
        }
        assert_eq!(pool.take(0, Duration::ZERO), None);
        assert_eq!(pool.lock().workers, 0);
    }
}
