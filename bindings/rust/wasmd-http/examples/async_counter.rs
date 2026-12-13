//! Start /slow, then call /fast. The second request finishes first.
#![cfg(target_os = "wasi")]

use std::{cell::Cell, rc::Rc, time::Duration};
use wasmd_http::{Request, Response};

async fn handle(count: Rc<Cell<u32>>, request: Request) -> Response {
    if request.path == "/count" {
        return Response::json(200, &count.get());
    }

    let entry = count.get() + 1;
    count.set(entry);
    if request.path == "/slow" {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Response::json(200, &entry)
}

wasmd_http::export_async!(Cell<u32>, handle);
