wit_bindgen::generate!({ world: "service", generate_all });
use wasi::http::types::{ErrorCode, Fields, Method, Request, Response};
struct Service;
impl exports::wasi::http::handler::Guest for Service {
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        assert!(matches!(request.get_method(), Method::Post));
        assert_eq!(
            request.get_path_with_query().as_deref(),
            Some("/m28?case=echo")
        );
        let headers = Fields::new();
        headers.append("X-M28-Rust", b"0.3.1").unwrap();
        let (completion, receiver) = wit_future::new(|| Ok(()));
        let (body, trailers) = Request::consume_body(request, receiver);
        drop(completion);
        let (response, sent) = Response::new(headers, Some(body), trailers);
        response.set_status_code(202).unwrap();
        drop(sent);
        Ok(response)
    }
}
export!(Service);
