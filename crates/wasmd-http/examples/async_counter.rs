//! Start /slow, then call /fast. The second request finishes first.
#![cfg(all(target_os = "wasi", not(target_env = "p1")))]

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
    } else if request.path == "/wait" {
        // A second handler must enter this instance to release the first.
        let next_request = async {
            while count.get() == entry {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(30), next_request)
            .await
            .is_err()
        {
            return Response::new(504, "No second request");
        }
    }
    Response::json(200, &entry)
}

wasmd_http::export_async!(Cell<u32>, handle);
