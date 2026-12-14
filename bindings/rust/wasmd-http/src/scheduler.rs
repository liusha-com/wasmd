use crate::{Request, Response};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    future::{Future, poll_fn},
    io,
    pin::Pin,
    rc::Rc,
    task::Poll,
};
use tokio::runtime::{Builder, Runtime};

struct Task {
    future: Pin<Box<dyn Future<Output = Response>>>,
    delay_ms: i32,
}

/// One persistent instance, with one owned handler future per active request.
///
/// The caller chooses which request to poll. Other handlers are never polled
/// implicitly, even when the Tokio runtime drives a shared client's tasks.
pub struct AsyncWorker<S> {
    state: Rc<S>,
    tasks: BTreeMap<i32, Task>,
    runtime: Runtime,
}

impl<S> Drop for AsyncWorker<S> {
    fn drop(&mut self) {
        let _guard = self.runtime.enter();
        self.tasks.clear();
    }
}

impl<S> AsyncWorker<S> {
    /// Create a worker with a shared application state and a timer driver.
    pub fn new(state: S) -> io::Result<Self> {
        Ok(Self {
            state: Rc::new(state),
            tasks: BTreeMap::new(),
            runtime: Builder::new_current_thread()
                .enable_time()
                .event_interval(8)
                .build()?,
        })
    }

    /// Take ownership of a new request and poll its handler once.
    pub fn start<F>(
        &mut self,
        id: i32,
        request: Request,
        handle: impl FnOnce(Rc<S>, Request) -> F,
    ) -> io::Result<Poll<Response>>
    where
        F: Future<Output = Response> + 'static,
    {
        let Entry::Vacant(slot) = self.tasks.entry(id) else {
            return Err(io::ErrorKind::AlreadyExists.into());
        };
        let guard = self.runtime.enter();
        slot.insert(Task {
            future: Box::pin(handle(Rc::clone(&self.state), request)),
            delay_ms: 0,
        });
        drop(guard);
        self.resume(id)
    }

    /// Drive ready background tasks and poll this handler once, without
    /// parking the host thread until the handler finishes.
    pub fn resume(&mut self, id: i32) -> io::Result<Poll<Response>> {
        let Entry::Occupied(mut slot) = self.tasks.entry(id) else {
            return Err(io::ErrorKind::NotFound.into());
        };
        Ok(self.runtime.block_on(async {
            // Let Tokio process timer expirations and queued tasks. The root
            // task is immediately runnable again after this scheduler turn.
            tokio::task::yield_now().await;
            let task = slot.get_mut();
            let result = poll_fn(|cx| Poll::Ready(task.future.as_mut().poll(cx))).await;
            if result.is_ready() {
                slot.remove();
            } else {
                // Tokio timers and client tasks can notify the guest waker
                // without a host I/O event. Schedule a bounded fallback tick.
                task.delay_ms = (task.delay_ms * 2).clamp(1, 16);
            }
            result
        }))
    }

    /// Drop a pending request in the worker's runtime context. Application
    /// state and unrelated requests survive cancellation.
    pub fn cancel(&mut self, id: i32) -> io::Result<()> {
        let _guard = self.runtime.enter();
        self.tasks.remove(&id).ok_or(io::ErrorKind::NotFound)?;
        Ok(())
    }

    #[doc(hidden)]
    #[cfg(all(target_os = "wasi", target_env = "p2"))]
    pub fn serve<F>(
        &mut self,
        id: i32,
        op: i32,
        handle: impl FnOnce(Rc<S>, Request) -> F,
    ) -> io::Result<i32>
    where
        F: Future<Output = Response> + 'static,
    {
        let result = match op {
            0 => self.start(id, crate::abi::request()?, handle)?,
            1 => self.resume(id)?,
            2 => return self.cancel(id).map(|()| 0),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        match result {
            Poll::Ready(response) => crate::abi::respond(&response).map(|()| 0),
            Poll::Pending => Ok(self.tasks[&id].delay_ms),
        }
    }
}

/// Export a cooperative HTTP handler from a `wasm32-wasip2` cdylib.
///
/// The application state must implement `Default`. The handler takes
/// `(Rc<State>, Request)` and returns a future producing a [`Response`].
/// Each request owns its inputs across suspension. Keep mutable borrows of
/// shared state short and release them before every `.await`.
#[macro_export]
macro_rules! export_async {
    ($state:ty, $handler:path $(,)?) => {
        #[cfg(all(target_os = "wasi", target_env = "p2"))]
        #[used]
        #[unsafe(link_section = "component-type:wasmd:async-handler")]
        static WASMD_ASYNC_TYPE: [u8; $crate::ASYNC_TYPE.len()] = *$crate::ASYNC_TYPE;

        #[cfg(all(target_os = "wasi", target_env = "p2"))]
        #[unsafe(export_name = "wasmd-http-poll")]
        pub extern "C" fn wasmd_http_poll(id: i32, op: i32) -> i32 {
            ::std::thread_local! {
                static WORKER: ::std::cell::RefCell<$crate::AsyncWorker<$state>> =
                    ::std::cell::RefCell::new(
                        $crate::AsyncWorker::new(<$state>::default())
                            .expect("cannot start async HTTP worker")
                    );
            }
            WORKER.with_borrow_mut(|worker| worker.serve(id, op, $handler).unwrap_or(-1))
        }
    };
}

/// Register a one-shot readiness notification for a nonblocking WASI socket.
///
/// Use directly in a handler after a read or write returns `WouldBlock`.
/// A timer may resume the request before the socket is ready, so retry the
/// operation and register again if necessary. The host holds no guest buffers.
#[cfg(all(target_os = "wasi", target_env = "p2"))]
pub async fn wait_io(fd: u32, write: bool) -> io::Result<()> {
    #[link(wasm_import_module = "wasmd:guest/http-v2@1.0.0")]
    unsafe extern "C" {
        #[link_name = "wait-io"]
        fn register(fd: u32, write: i32) -> i32;
    }

    let mut registered = false;
    poll_fn(|_| {
        if registered {
            return Poll::Ready(Ok(()));
        }
        // SAFETY: Only integer arguments cross the ABI. The host validates
        // descriptor ownership and subscribes the active request.
        if unsafe { register(fd, i32::from(write)) } != 0 {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the host could not watch this socket",
            )));
        }
        registered = true;
        Poll::Pending
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, time::Duration};

    #[test]
    fn later_request_can_release_an_earlier_one_without_mixing_bodies() {
        async fn handle(state: Rc<Cell<bool>>, request: Request) -> Response {
            if request.path == "/slow" {
                poll_fn(|_| {
                    if state.get() {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
            } else {
                state.set(true);
            }
            Response::new(200, request.body)
        }
        let mut worker = AsyncWorker::new(Cell::new(false)).unwrap();
        let slow = Request {
            path: "/slow".into(),
            body: vec![0, 255],
            ..Request::default()
        };
        let fast = Request {
            path: "/fast".into(),
            body: b"second".to_vec(),
            ..Request::default()
        };
        assert!(worker.start(1, slow, handle).unwrap().is_pending());
        assert_eq!(
            worker
                .start(1, Request::default(), handle)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(worker.resume(1).unwrap().is_pending());
        let Poll::Ready(second) = worker.start(2, fast, handle).unwrap() else {
            panic!("fast handler should not be waiting for the first one");
        };
        assert_eq!(second.body, b"second");
        let Poll::Ready(first) = worker.resume(1).unwrap() else {
            panic!("slow handler should observe the shared state change");
        };
        assert_eq!(first.body, [0, 255]);
        assert_eq!(
            worker.resume(1).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(worker.tasks.is_empty());
    }

    #[test]
    fn cancellation_drops_only_the_selected_future_and_releases_its_id() {
        struct OnDrop(Rc<Cell<u32>>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                assert!(tokio::runtime::Handle::try_current().is_ok());
                self.0.set(self.0.get() + 1);
            }
        }
        async fn pending(state: Rc<Cell<u32>>, _: Request) -> Response {
            let _guard = OnDrop(state);
            std::future::pending().await
        }
        let mut worker = AsyncWorker::new(Cell::new(0)).unwrap();
        for id in [1, 2] {
            assert!(
                worker
                    .start(id, Request::default(), pending)
                    .unwrap()
                    .is_pending()
            );
        }
        worker.cancel(2).unwrap();
        assert_eq!(worker.state.get(), 1);
        assert!(worker.resume(1).unwrap().is_pending());
        assert_eq!(
            worker.cancel(2).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert!(
            worker
                .start(2, Request::default(), pending)
                .unwrap()
                .is_pending()
        );
        worker.cancel(1).unwrap();
        worker.cancel(2).unwrap();
        assert_eq!(worker.state.get(), 3);
    }

    #[test]
    fn tokio_timer_and_background_task_advance_between_polls() {
        async fn handle(_: Rc<()>, _: Request) -> Response {
            let task = tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                42
            });
            Response::json(200, &task.await.unwrap())
        }
        let mut worker = AsyncWorker::new(()).unwrap();
        assert!(
            worker
                .start(1, Request::default(), handle)
                .unwrap()
                .is_pending()
        );
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(2));
            if let Poll::Ready(response) = worker.resume(1).unwrap() {
                assert_eq!(response.body, b"42");
                return;
            }
        }
        panic!("tokio task did not make progress");
    }
}
