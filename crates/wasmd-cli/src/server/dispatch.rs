//! Both HTTP listeners share one FIFO and the same set of request workers.

use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use tiny_http::{Header, Response, Server, StatusCode};

use super::{Engine, ServeOptions, ServiceArtifact, reactor, respond_request};

const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn serve_requests(
    engine: &Engine,
    artifact: &ServiceArtifact,
    options: &ServeOptions,
    server: &Server,
    private: Option<Arc<Server>>,
) {
    let pool = Pool::new(options.workers, options.queue_capacity);
    thread::scope(|scope| {
        let pool = &pool;
        let spawn = move |id| {
            thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let mut worker = reactor::Worker::new(id);
                    pool.run(id, IDLE_TIMEOUT, |request| {
                        respond_request(engine, artifact, options, &mut worker, request);
                    });
                })
                .map(drop)
        };
        // Keep the fixed-size mode for deployments that warm each session
        // before serving traffic. An elastic pool starts empty.
        if let Some(count) = options.workers {
            let mut state = pool.lock();
            for _ in 0..count {
                if state.start_worker(spawn).is_err() {
                    // Retry on demand if the host is temporarily out of threads.
                    break;
                }
            }
        }
        let accept = move |server: &Server| {
            for request in server.incoming_requests() {
                if let Err((request, message)) = pool.submit(request, spawn) {
                    let body = serde_json::json!({
                        "error": {"code":"WASMD_SERVE_BUSY", "message": message},
                    });
                    let _ = request.respond(
                        Response::from_string(body.to_string())
                            .with_status_code(StatusCode(503))
                            .with_header(
                                Header::from_bytes("content-type", "application/json")
                                    .expect("static header"),
                            ),
                    );
                }
            }
        };
        let listener = private.map(|private| scope.spawn(move || accept(&private)));
        accept(server);
        if let Some(listener) = listener {
            let _ = listener.join();
        }
        // Both producers have stopped. Workers drain the FIFO before leaving the scope.
        pool.close();
    });
}

struct Pool<T> {
    max_workers: Option<usize>,
    queue_capacity: Option<usize>,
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
    fn new(max_workers: Option<usize>, queue_capacity: Option<usize>) -> Self {
        Self {
            max_workers,
            queue_capacity,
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
    ) -> Result<(), (T, &'static str)> {
        let mut state = self.lock();
        let pending = state.pending.len();
        if self.queue_capacity.is_some_and(|limit| pending >= limit) {
            return Err((request, "request queue is full"));
        }

        // A starting or notified worker is available, but an earlier request
        // may already need it. Reserve each available worker only once.
        let need_worker = pending >= state.workers - state.busy
            && self.max_workers.is_none_or(|limit| state.workers < limit);
        // Existing workers can still drain the queue if the OS refuses a thread.
        if need_worker && state.start_worker(spawn).is_err() && state.workers == 0 {
            return Err((request, "no worker available"));
        }
        state.pending.push_back(request);
        self.ready.notify_one();
        Ok(())
    }

    fn run(&self, id: usize, idle_timeout: Duration, mut handle: impl FnMut(T)) {
        let mut state = self.lock();
        loop {
            let idle = |s: &mut State<T>| s.pending.is_empty() && !s.closed;
            // Keep the first session warm across quiet periods. An explicitly
            // sized pool retains all its workers and their persistent sessions.
            state = if id == 0 || self.max_workers.is_some() {
                self.ready
                    .wait_while(state, idle)
                    .unwrap_or_else(PoisonError::into_inner)
            } else {
                self.ready
                    .wait_timeout_while(state, idle_timeout, idle)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            };
            let Some(request) = state.pending.pop_front() else {
                state.workers -= 1;
                return;
            };
            state.busy += 1;
            drop(state);
            handle(request);
            state = self.lock();
            state.busy -= 1;
        }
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
        let pool = Pool::new(None, None);
        // Delay all starts to model arrivals before the workers can take the lock.
        for expected in 0..2 {
            pool.submit(expected, |id| {
                assert_eq!(id, expected);
                Ok(())
            })
            .unwrap();
        }
        pool.run(1, Duration::ZERO, |_| {});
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
    fn worker_limit_alone_allows_a_backlog_and_shutdown_drains_it_in_order() {
        let pool = Pool::new(Some(1), None);
        pool.submit(0, |_| Ok(())).unwrap();
        for request in 1..64 {
            pool.submit(request, |_| panic!("worker limit exceeded"))
                .unwrap();
        }
        pool.close();
        let mut handled = Vec::new();
        pool.run(0, Duration::ZERO, |request| handled.push(request));
        assert_eq!(handled, (0..64).collect::<Vec<_>>());
        assert_eq!(pool.lock().workers, 0);
    }

    #[test]
    fn queue_limit_alone_counts_pending_requests_and_allows_more_workers() {
        let pool = Pool::new(None, Some(1));
        pool.submit(0, |_| Ok(())).unwrap();
        assert_eq!(
            pool.submit(1, |_| panic!("queue already full")),
            Err((1, "request queue is full"))
        );
        pool.run(0, Duration::ZERO, |request| {
            if request == 0 {
                pool.submit(2, |_| Ok(())).unwrap();
                assert_eq!(pool.lock().workers, 2);
                pool.close();
            }
        });
    }

    #[test]
    fn failed_thread_creation_never_strands_a_request() {
        let pool = Pool::new(None, None);
        let fail = |_| Err(io::Error::other("thread unavailable"));
        assert_eq!(pool.submit(0, fail), Err((0, "no worker available")));
        pool.submit(1, |_| Ok(())).unwrap();
        pool.submit(2, fail).unwrap();
        pool.close();
        let mut handled = Vec::new();
        pool.run(0, Duration::ZERO, |request| handled.push(request));
        assert_eq!(handled, [1, 2]);
    }
}
