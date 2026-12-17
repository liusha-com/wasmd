//! HTTP request/response bindings for a Wasmd component.
//!
//! [`export!`] handles requests serially with exclusive access to state.
//! [`export_async!`] lets one instance interleave requests with shared state.
//! Both use one Tokio current-thread runtime per instance.

// rustc's component linker must see only the entry point selected by the
// caller's export macro. Keep the type sections for each handler separate.
#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
#[doc(hidden)]
pub const SERIAL_TYPE: &[u8; include_bytes!("serial-handler.wit.bin").len()] =
    include_bytes!("serial-handler.wit.bin");
#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
#[doc(hidden)]
pub const ASYNC_TYPE: &[u8; include_bytes!("async-handler.wit.bin").len()] =
    include_bytes!("async-handler.wit.bin");

mod scheduler;
pub use scheduler::AsyncWorker;
#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
pub use scheduler::wait_io;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, io};
use tokio::runtime::{Builder, Runtime};

/// An owned request. The raw query excludes the leading question mark.
#[derive(Debug, Default, Deserialize)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, String>,
    #[serde(skip)]
    pub body: Vec<u8>,
}

impl Request {
    /// Deserialize the request body independently of the headers.
    pub fn json<T: DeserializeOwned>(&self) -> serde_json::Result<T> {
        serde_json::from_slice(&self.body)
    }
}

/// Response metadata and a separate binary body.
#[derive(Debug, Serialize)]
pub struct Response {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    #[serde(skip)]
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: BTreeMap::new(),
            body: body.into(),
        }
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name.to_ascii_lowercase(), value.into());
        self
    }

    pub fn text(status: u16, body: impl Into<String>) -> Self {
        Self::new(status, body.into()).header("content-type", "text/plain; charset=utf-8")
    }

    /// Return a generic 500 on serialization failure without exposing internals.
    pub fn json(status: u16, value: &impl Serialize) -> Self {
        match serde_json::to_vec(value) {
            Ok(bytes) => Self::new(status, bytes).header("content-type", "application/json"),
            Err(_) => Self::text(500, "response encoding failed"),
        }
    }
}

/// One worker's state and current-thread runtime. Tokio tasks resume when the
/// next request enters this runtime. They do not run while the worker is idle.
pub struct Worker<S> {
    state: S,
    runtime: Runtime,
}

impl<S> Worker<S> {
    pub fn new(state: S) -> io::Result<Self> {
        let runtime = Builder::new_current_thread().enable_time().build()?;
        Ok(Self { state, runtime })
    }

    pub fn call(
        &mut self,
        request: Request,
        handle: impl AsyncFnOnce(&mut S, Request) -> Response,
    ) -> Response {
        self.runtime.block_on(handle(&mut self.state, request))
    }

    #[cfg(all(target_os = "wasi", not(target_env = "p1")))]
    #[doc(hidden)]
    pub fn serve(&mut self, handle: impl AsyncFnOnce(&mut S, Request) -> Response) {
        let request = abi::request().expect("invalid wasmd HTTP request");
        let response = self.call(request, handle);
        abi::respond(&response).expect("wasmd rejected HTTP response");
    }
}

// Rust's Preview 3 task-local storage is destroyed on return from an export,
// including each poll of a suspended request. Keep the runtime, state and
// pending futures in the component's private linear memory across calls.
#[cfg(all(target_os = "wasi", not(any(target_env = "p1", target_env = "p2"))))]
#[doc(hidden)]
pub struct InstanceWorker<T>(std::cell::RefCell<Option<T>>);

// SAFETY: Without atomics the guest's private linear memory cannot be shared
// between threads. Wasmd serializes calls into each instance, and RefCell also
// checks for re-entrant borrows. Never use this for shared Wasm memories.
#[cfg(all(
    target_os = "wasi",
    not(any(target_env = "p1", target_env = "p2")),
    not(target_feature = "atomics")
))]
unsafe impl<T> Sync for InstanceWorker<T> {}

#[cfg(all(target_os = "wasi", not(any(target_env = "p1", target_env = "p2"))))]
impl<T> InstanceWorker<T> {
    pub const fn empty() -> Self {
        Self(std::cell::RefCell::new(None))
    }

    pub fn with<R>(&self, init: impl FnOnce() -> T, call: impl FnOnce(&mut T) -> R) -> R {
        call(self.0.borrow_mut().get_or_insert_with(init))
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wasmd_with_worker {
    ($ty:ty, $init:expr, $call:expr) => {{
        #[cfg(target_env = "p2")]
        {
            ::std::thread_local! {
                static WORKER: ::std::cell::RefCell<$ty> = ::std::cell::RefCell::new($init);
            }
            WORKER.with_borrow_mut($call)
        }
        #[cfg(not(target_env = "p2"))]
        {
            static WORKER: $crate::InstanceWorker<$ty> = $crate::InstanceWorker::empty();
            WORKER.with(|| $init, $call)
        }
    }};
}

/// Export a `wasmd-http-handle` entry point from a WASI component cdylib.
/// The state implements `Default`. The handler is an async function taking
/// `(&mut State, Request)` and returning a `Response`.
#[macro_export]
macro_rules! export {
    ($state:ty, $handler:path $(,)?) => {
        #[cfg(all(target_os = "wasi", not(target_env = "p1")))]
        #[used]
        #[unsafe(link_section = "component-type:wasmd:serial-handler")]
        static WASMD_SERIAL_TYPE: [u8; $crate::SERIAL_TYPE.len()] = *$crate::SERIAL_TYPE;

        #[cfg(all(target_os = "wasi", not(target_env = "p1")))]
        #[unsafe(export_name = "wasmd-http-handle")]
        pub extern "C" fn wasmd_http_handle() {
            $crate::__wasmd_with_worker!(
                $crate::Worker<$state>,
                $crate::Worker::new(<$state>::default()).expect("cannot start HTTP worker"),
                |worker| worker.serve($handler)
            );
        }
    };
}

#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
mod abi {
    use super::{Request, Response, io};

    type ReadPart = unsafe extern "C" fn(*mut u8, usize) -> i32;

    #[used]
    #[unsafe(link_section = "component-type:wasmd:requests")]
    static REQUESTS: [u8; include_bytes!("requests.wit.bin").len()] =
        *include_bytes!("requests.wit.bin");

    #[link(wasm_import_module = "wasmd:guest/http-v1@1.0.0")]
    unsafe extern "C" {
        #[link_name = "request-head"]
        fn request_head(ptr: *mut u8, capacity: usize) -> i32;
        #[link_name = "request-body"]
        fn request_body(ptr: *mut u8, capacity: usize) -> i32;
        #[link_name = "respond"]
        fn send(head: *const u8, head_len: usize, body: *const u8, body_len: usize) -> i32;
    }

    fn read(part: ReadPart) -> io::Result<Vec<u8>> {
        // SAFETY: a size probe has zero capacity and performs no writes.
        let size = unsafe { part(std::ptr::null_mut(), 0) };
        let len = usize::try_from(size).map_err(|_| io::ErrorKind::InvalidData)?;
        let mut buffer = vec![0; len];
        if len != 0 {
            // SAFETY: the buffer remains valid for all len bytes during this call.
            let actual = unsafe { part(buffer.as_mut_ptr(), len) };
            if actual != size {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(buffer)
    }

    pub(super) fn request() -> io::Result<Request> {
        let mut request: Request = serde_json::from_slice(&read(request_head)?)?;
        request.body = read(request_body)?;
        Ok(request)
    }

    pub(super) fn respond(response: &Response) -> io::Result<()> {
        let head = serde_json::to_vec(response)?;
        let body = &response.body;
        // SAFETY: both buffers are immutable and live through the synchronous copy.
        match unsafe { send(head.as_ptr(), head.len(), body.as_ptr(), body.len()) } {
            0 => Ok(()),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bodies_are_separate_from_headers() {
        let mut request: Request = serde_json::from_value(json!({
            "method": "POST", "path": "/jobs", "query": "id=1", "headers": {}
        }))
        .unwrap();
        request.body = br#"{"id":42}"#.to_vec();
        assert_eq!(request.json::<serde_json::Value>().unwrap()["id"], 42);
        let response = Response::new(201, [0, 255]).header("X-Id", "42");
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({"status":201,"headers":{"x-id":"42"}})
        );
        assert_eq!(response.body, [0, 255]);
    }

    #[test]
    fn tasks_and_state_survive_calls_but_are_private_to_one_worker() {
        type App = Option<tokio::task::JoinHandle<u32>>;
        async fn handler(app: &mut App, _: Request) -> Response {
            if let Some(task) = app.take() {
                return Response::json(200, &task.await.unwrap());
            }
            *app = Some(tokio::spawn(async { 42 }));
            Response::text(200, "first")
        }
        let mut worker = Worker::new(None).unwrap();
        let mut peer = Worker::new(None).unwrap();
        assert_eq!(worker.call(Request::default(), handler).body, b"first");
        assert_eq!(peer.call(Request::default(), handler).body, b"first");
        assert_eq!(worker.call(Request::default(), handler).body, b"42");
    }
}
