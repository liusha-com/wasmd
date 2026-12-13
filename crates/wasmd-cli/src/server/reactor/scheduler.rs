//! Each interpreter thread owns one guest instance. A turn owns the Store only
//! until the guest returns. Suspended tasks hold their own inputs and budgets,
//! never a mutable borrow of the Store or a pointer into guest memory.
use super::{
    CliError, Engine, Exchange, Extern, Func, FunctionType, GuestResponseData, I32, Linker, Module,
    POLL, Request, RequestTimer, ServeOptions, Session, Trap, Value, WasiCtx, Worker, guest_error,
    invalid_exchange,
};
use crate::server::{
    async_http::{Inbox, Job},
    request_error_with_context,
};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use std::{
    cell::RefCell,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, oneshot, watch};

// Limit suspended guest state independently of the inbound FIFO. Once full,
// leave arrivals in the shared queue for another instance or backpressure.
const MAX_ACTIVE: usize = 64;
const START: u32 = 0;
const RESUME: u32 = 1;
const CANCEL: u32 = 2;

struct Signal(Notify);

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }
}

pub(super) fn link_readiness(linker: &mut Linker, context: &Arc<WasiCtx>, exchange: &Exchange) {
    let context = context.clone();
    let exchange = exchange.clone();
    let signature = FunctionType {
        parameters: vec![I32, I32],
        results: vec![I32],
    };
    let wait = Func::host(signature, move |args| {
        let [Value::I32(fd), Value::I32(write @ 0..=1)] = args else {
            return Ok(vec![Value::I32(1)]);
        };
        let waker = exchange
            .lock()
            .map_err(|_| invalid_exchange())?
            .as_ref()
            .and_then(|request| request.ready.clone())
            .ok_or_else(invalid_exchange)?;
        let status =
            match context.poll_socket_ready(*fd, *write == 1, &mut Context::from_waker(&waker)) {
                Poll::Ready(Err(_)) => 1,
                Poll::Ready(Ok(())) => {
                    waker.wake();
                    0
                }
                Poll::Pending => 0,
            };
        Ok(vec![Value::I32(status)])
    });
    linker.define("wasmd_http_v2", "wait_io", Extern::Function(wait));
}

struct Scheduler<'a> {
    engine: &'a Engine,
    module: &'a Module,
    options: &'a ServeOptions,
    worker: RefCell<Worker>,
    // A trap destroys the entire guest heap. Never resume a task against
    // another instance, even if a new request has already restarted it.
    invalidated: watch::Sender<()>,
}

struct Task {
    id: u32,
    request: Option<Request>,
    deadline: Instant,
    fuel: u64,
    signal: Arc<Signal>,
}

enum Turn {
    Done(GuestResponseData),
    Pending(Duration),
    Cancelled,
}

pub(in crate::server) async fn run(
    id: usize,
    engine: &Engine,
    module: &Module,
    options: &ServeOptions,
    receiver: Arc<Inbox>,
) {
    let scheduler = Scheduler {
        engine,
        module,
        options,
        worker: RefCell::new(Worker::new(id)),
        invalidated: watch::channel(()).0,
    };
    let mut tasks = FuturesUnordered::new();
    let mut next_id = 1_u32;
    loop {
        // Drain before reusing IDs on wraparound.
        if next_id == 0 && tasks.is_empty() {
            next_id = 1;
        }
        tokio::select! {
            _ = tasks.next(), if !tasks.is_empty() => {}
            job = receiver.recv(),
                if tasks.len() < MAX_ACTIVE && next_id != 0 => {
                let Some(job) = job else { break };
                tasks.push(scheduler.serve(next_id, job));
                next_id = next_id.wrapping_add(1);
            }
        }
    }
    while tasks.next().await.is_some() {}
}

impl Scheduler<'_> {
    async fn serve(&self, id: u32, job: Job) {
        let Job {
            head,
            body,
            mut reply,
            queued,
        } = job;
        if reply.is_closed() {
            return;
        }
        let start = Instant::now();
        let signal = Arc::new(Signal(Notify::new()));
        let deadline = start
            .checked_add(Duration::from_millis(self.options.timeout_ms))
            .unwrap_or_else(|| start + Duration::from_secs(u64::from(u32::MAX)));
        let mut task = Task {
            id,
            deadline,
            fuel: self.options.fuel,
            request: Some(Request {
                head,
                body,
                response: None,
                ready: Some(Waker::from(signal.clone())),
            }),
            signal,
        };
        let response = self
            .execute(&mut task, &mut reply)
            .await
            .unwrap_or_else(|error| {
                let execution = serde_json::json!({
                    "abi":"async", "worker":self.worker.borrow().id, "request_id":id,
                    "elapsed_us":start.elapsed().as_micros(), "queue_us":start.duration_since(queued).as_micros(),
                    "timeout_ms":self.options.timeout_ms, "client_closed":reply.is_closed(),
                });
                request_error_with_context(&error, Some(execution))
            });
        if self.options.lifecycle_metrics {
            eprintln!(
                "{}",
                serde_json::json!({
                    "event":"wasmd.serve.lifecycle","policy":"persistent","abi":"async",
                    "status":response.status,"request_id":id,
                    "elapsed_us":start.elapsed().as_micros(),
                    "queue_us":start.duration_since(queued).as_micros(),
                    "reactor":self.worker.borrow().metrics(),
                })
            );
        }
        let _ = reply.send(response);
    }

    async fn execute(
        &self,
        task: &mut Task,
        reply: &mut oneshot::Sender<GuestResponseData>,
    ) -> Result<GuestResponseData, CliError> {
        let mut lost = self.invalidated.subscribe();
        let mut op = START;
        loop {
            let delay = match self.turn(task, op)? {
                Turn::Done(response) => return Ok(response),
                Turn::Cancelled => return Err(guest_error(&Trap::Cancelled, &[])),
                Turn::Pending(delay) => delay,
            };
            let wake = task.deadline.min(Instant::now() + delay);
            tokio::select! {
                biased;
                _ = lost.changed() => {
                    return Err(guest_error(&"async HTTP instance discarded after trap", &[]));
                }
                () = reply.closed() => {}
                () = task.signal.0.notified() => {}
                () = tokio::time::sleep_until(wake.into()) => {}
            }
            // Even an always-ready descriptor must not starve new requests.
            tokio::task::yield_now().await;
            if lost.has_changed().unwrap_or(true) {
                return Err(guest_error(
                    &"async HTTP instance discarded after trap",
                    &[],
                ));
            }
            op = if reply.is_closed() || Instant::now() >= task.deadline {
                CANCEL
            } else {
                RESUME
            };
        }
    }

    fn turn(&self, task: &mut Task, op: u32) -> Result<Turn, CliError> {
        let mut worker = self.worker.borrow_mut();
        let (mut session, timer) = if let Some(session) = worker.live.as_mut() {
            session.store.set_fuel(task.fuel);
            // Cancellation runs guest destructors. Bound that work even if
            // the original deadline has already passed.
            let timer = if op == CANCEL {
                RequestTimer::start(&session.store, self.options.timeout_ms.min(250))?
            } else {
                RequestTimer::until(&session.store, task.deadline)?
            };
            if op == START {
                worker.reused += 1;
            }
            (worker.live.take().expect("live session"), timer)
        } else {
            debug_assert_eq!(op, START);
            worker.starts += 1;
            Session::start(self.engine, self.module, self.options, Some(task.deadline))?
        };
        let result = task.poll_guest(&mut session, op);
        drop(timer);
        let result = result.and_then(|turn| {
            session.store.check_interrupt()?;
            Ok(turn)
        });
        match result {
            Ok(turn) => {
                session.context.clear_output();
                worker.live = Some(session);
                Ok(turn)
            }
            Err(trap) => {
                worker.discarded += 1;
                self.invalidated.send_replace(());
                Err(guest_error(&trap, &session.context.stderr()))
            }
        }
    }
}

impl Task {
    fn poll_guest(&mut self, session: &mut Session, op: u32) -> Result<Turn, Trap> {
        *session.exchange.lock().map_err(|_| invalid_exchange())? = self.request.take();
        session
            .context
            .set_nonblocking_waker(Some(Waker::from(self.signal.clone())));
        let result = session.store.with_async_support(|store| {
            session
                .instance
                .invoke(store, POLL, &[Value::I32(self.id), Value::I32(op)])
        });
        session.context.set_nonblocking_waker(None);
        self.fuel = session.store.fuel().unwrap_or(0);
        let mut request = session
            .exchange
            .lock()
            .map_err(|_| invalid_exchange())?
            .take()
            .ok_or_else(invalid_exchange)?;
        match (op, result?.as_slice(), request.response.take()) {
            (CANCEL, [Value::I32(0)], None) => Ok(Turn::Cancelled),
            (CANCEL, _, _) => Err(Trap::Host("invalid HTTP cancellation result".into())),
            (_, [Value::I32(0)], Some(response)) => Ok(Turn::Done(response)),
            (_, [Value::I32(delay @ 1..=60_000)], None) => {
                self.request = Some(request);
                Ok(Turn::Pending(Duration::from_millis(u64::from(*delay))))
            }
            _ => Err(Trap::Host(
                "invalid async HTTP poll result or response".into(),
            )),
        }
    }
}
