use wasip3::http::types::{ErrorCode, Fields, Method, Request, Response};
use wasip3::{spawn_local, wit_future, wit_stream};

struct Echo;

wasip3::http::service::export!(Echo);

impl wasip3::exports::http::handler::Guest for Echo {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        let fields = Fields::new();
        let method = request.get_method();
        let bytes = match method {
            Method::Get => {
                fields
                    .append("content-type", b"text/plain; charset=utf-8")
                    .unwrap();
                request
                    .get_path_with_query()
                    .unwrap_or_default()
                    .into_bytes()
            }
            Method::Post | Method::Put => {
                fields
                    .append("content-type", b"application/octet-stream")
                    .unwrap();
                let (done, result) = wit_future::new(|| Ok(()));
                let (body, trailers) = Request::consume_body(request, result);
                drop(done);
                if matches!(method, Method::Post) {
                    // Forward both endpoints without buffering the body in the guest.
                    return Ok(Response::new(fields, Some(body), trailers).0);
                }
                let mut bytes = body.collect().await;
                trailers.await?;
                bytes.make_ascii_uppercase();
                bytes
            }
            _ => {
                fields.append("allow", b"GET, POST, PUT").unwrap();
                let (done, trailers) = wit_future::new(|| Ok(None));
                let (response, _) = Response::new(fields, None, trailers);
                drop(done);
                response.set_status_code(405).unwrap();
                return Ok(response);
            }
        };
        let (mut writer, body) = wit_stream::new();
        let (done, trailers) = wit_future::new(|| Ok(None));
        let (response, _) = Response::new(fields, Some(body), trailers);
        drop(done);
        spawn_local(async move {
            let _ = writer.write_all(bytes).await;
        });
        Ok(response)
    }
}
