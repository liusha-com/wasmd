//! Keep the WASI test binary a command. Exporting either HTTP handler here
//! makes Wasmd start a server instead of running the test harness.
#![cfg(feature = "http")]

use std::{cell::Cell, rc::Rc, task::Poll};
use wasmd_sdk::http::{AsyncWorker, Request, Response, Worker};

async fn serial(counter: &mut usize, request: Request) -> Response {
    *counter += 1;
    Response::new(200, request.body).header("x-count", counter.to_string())
}

async fn shared(counter: Rc<Cell<usize>>, _: Request) -> Response {
    counter.set(counter.get() + 1);
    Response::json(200, &counter.get())
}

#[test]
fn serial_handler_retains_state_and_echoes_binary_bodies() {
    let mut worker = Worker::new(0).unwrap();
    for n in 1..=2 {
        let request = Request {
            body: vec![0, 255],
            ..Request::default()
        };
        let response = worker.call(request, serial);
        assert_eq!(response.headers["x-count"], n.to_string());
        assert_eq!(response.body, [0, 255]);
    }
}

#[test]
fn async_handler_shares_one_state_across_requests() {
    let mut worker = AsyncWorker::new(Cell::new(0)).unwrap();
    for id in 1..=2 {
        let Poll::Ready(response) = worker.start(id, Request::default(), shared).unwrap() else {
            panic!("expected an immediately ready handler");
        };
        assert_eq!(response.body, id.to_string().as_bytes());
    }
}
