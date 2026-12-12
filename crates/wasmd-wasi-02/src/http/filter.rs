//! The opt-in `wasi:http/filter@0.3.3` embedding entrypoints.

use super::{
    Arc, CanonicalValue, ComponentExecutionError, ComponentFunc, ComponentInstance, Fields,
    FieldsState, Http03Body, Http03Request, Http03Response, Http03ResponseState,
    IncomingHttpRequest, Mutex, OutgoingHttpResponse, Store, Wasi02Ctx, call_http_resource,
    check_http_limits, header_size, host_error, lock_result, read_response, request_resource,
};

/// A request passed between stages of a bounded HTTP filter chain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HttpFilterRequest {
    /// Method, URI, headers and buffered body.
    pub request: IncomingHttpRequest,
    /// Transport options from the guest's request resource.
    pub options: Option<HttpFilterRequestOptions>,
}

impl From<IncomingHttpRequest> for HttpFilterRequest {
    fn from(request: IncomingHttpRequest) -> Self {
        Self {
            request,
            options: None,
        }
    }
}

/// The three optional durations of a WASI HTTP `request-options` resource.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HttpFilterRequestOptions {
    /// Connection timeout in nanoseconds.
    pub connect_timeout_ns: Option<u64>,
    /// Time to the first response byte in nanoseconds.
    pub first_byte_timeout_ns: Option<u64>,
    /// Time between consecutive response bytes in nanoseconds.
    pub between_bytes_timeout_ns: Option<u64>,
}

/// Result of the experimental HTTP filter's request phase.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HttpFilterAction {
    /// Pass this request on to the next filter or origin.
    Forward(HttpFilterRequest),
    /// Send this response directly to the caller.
    Respond(OutgoingHttpResponse),
}

fn filter_function(
    instance: &ComponentInstance,
    name: &str,
) -> Result<ComponentFunc, ComponentExecutionError> {
    let handler = instance
        .get_instance("wasi:http/filter-handler@0.3.3")
        .and_then(|instance| instance.get_func(name))
        .ok_or_else(|| {
            host_error(&format!(
                "component exports no WASI 0.3.3 filter-handler.{name}"
            ))
        })?;
    crate::contract_031::check_filter_entrypoint(&handler, name)?;
    Ok(handler)
}

/// Runs the request phase of a WASI 0.3.3 HTTP filter.
/// The embedder chooses where to route a forwarded request.
/// The embedding boundary buffers finite bodies up to the context limit.
/// It carries the initial header section and currently omits HTTP trailers.
///
/// # Errors
/// Returns an error for an incompatible export, a trap, a guest HTTP error or a body/header limit violation.
pub fn handle_filter_request_03(
    instance: &ComponentInstance,
    store: &mut Store,
    context: &Wasi02Ctx,
    request: impl Into<HttpFilterRequest>,
) -> Result<HttpFilterAction, ComponentExecutionError> {
    let handler = filter_function(instance, "handle-request")?;
    let request = request_resource(context, request.into())?;
    call_http_resource(&handler, store, request, |value| {
        read_action(&handler, value, context)
    })
}

fn read_action(
    handler: &ComponentFunc,
    value: &CanonicalValue,
    context: &Wasi02Ctx,
) -> Result<HttpFilterAction, ComponentExecutionError> {
    let CanonicalValue::Variant {
        case,
        payload: Some(payload),
    } = value
    else {
        return Err(host_error("HTTP filter returned an invalid filter-action"));
    };
    match case.as_str() {
        "forward" => {
            let request = handler.resource::<Http03Request>(payload)?;
            let mut state = lock_result(&request.state)?;
            let headers = lock_result(&state.headers.state)?.entries.clone();
            if header_size(&headers) > context.max_http_header_bytes {
                return Err(host_error(
                    "forwarded HTTP headers exceed the configured limit",
                ));
            }
            let body = state.body.take_bytes(context.max_stream_bytes)?;
            let options = state
                .options
                .as_ref()
                .map(|options| {
                    let state = lock_result(&options.state)?;
                    Ok::<_, ComponentExecutionError>(HttpFilterRequestOptions {
                        connect_timeout_ns: state.connect,
                        first_byte_timeout_ns: state.first_byte,
                        between_bytes_timeout_ns: state.between_bytes,
                    })
                })
                .transpose()?;
            Ok(HttpFilterAction::Forward(HttpFilterRequest {
                options,
                request: IncomingHttpRequest {
                    method: state.method.clone(),
                    path_with_query: state.path_with_query.clone(),
                    scheme: state.scheme.clone(),
                    authority: state.authority.clone(),
                    headers,
                    body,
                },
            }))
        }
        "respond" => read_response(handler, payload, context).map(HttpFilterAction::Respond),
        _ => Err(host_error("HTTP filter returned an unknown filter-action")),
    }
}

/// Runs the response phase of a WASI 0.3.3 HTTP filter on a bounded origin response.
/// The host may use a fresh component instance for this phase.
///
/// # Errors
/// Returns an error for an incompatible export, a trap, a guest HTTP error or a body/header limit violation.
pub fn handle_filter_response_03(
    instance: &ComponentInstance,
    store: &mut Store,
    context: &Wasi02Ctx,
    response: OutgoingHttpResponse,
) -> Result<OutgoingHttpResponse, ComponentExecutionError> {
    let handler = filter_function(instance, "handle-response")?;
    check_http_limits(context, &response.headers, &response.body)?;
    let response = Arc::new(Http03Response {
        state: Mutex::new(Http03ResponseState {
            trailers: None,
            status: response.status,
            headers: Arc::new(Fields {
                state: Mutex::new(FieldsState {
                    entries: response.headers,
                    mutable: false,
                }),
            }),
            body: Http03Body::Buffered(response.body),
        }),
    });
    call_http_resource(&handler, store, response, |value| {
        read_response(&handler, value, context)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmd::{ComponentLinker, Engine};

    fn filter_source(request_body: &str) -> String {
        let errors = crate::contract_031::error_declarations("http", "0.3.3");
        format!(
            r#"(component
            (import "wasi:http/types@0.3.3" (instance $types
                {errors}
                (export "request" (type $req (sub resource)))
                (export "response" (type $resp (sub resource)))
                (export "[method]request.set-path-with-query"
                    (func (param "self" (borrow $req)) (param "path-with-query" (option string)) (result (result))))
                (export "[method]response.set-status-code"
                    (func (param "self" (borrow $resp)) (param "status-code" u16) (result (result))))
                (type $action (variant (case "forward" (own $req)) (case "respond" (own $resp))))
                (export "filter-action" (type (eq $action)))))
            (alias export $types "request" (type $req))
            (alias export $types "response" (type $resp))
            (alias export $types "filter-action" (type $action))
            (alias export $types "error-code" (type $error))
            (type $action-result (result $action (error $error)))
            (type $response-result (result (own $resp) (error $error)))
            (import "test:filter/api" (instance $api
                (export "reply" (func (param "req" (own $req)) (result (own $resp))))))
            (core func $reply (canon lower (func $api "reply")))
            (core module $mem (memory (export "mem") 1))
            (core instance $mem (instantiate $mem))
            (core func $path (canon lower (func $types "[method]request.set-path-with-query") (memory (core memory $mem "mem"))))
            (core func $status (canon lower (func $types "[method]response.set-status-code")))
            (canon task.return (result $action-result) (memory (core memory $mem "mem")) (core func $action-return))
            (canon task.return (result $response-result) (memory (core memory $mem "mem")) (core func $response-return))
            (core module $m
                (import "" "mem" (memory 1))
                (import "" "path" (func $path (param i32 i32 i32 i32) (result i32)))
                (import "" "status" (func $status (param i32 i32) (result i32)))
                (import "" "reply" (func $reply (param i32) (result i32)))
                (import "" "action" (func $action (param i32 i32 i32 i64 i32 i32 i32 i32)))
                (import "" "response" (func $response (param i32 i32 i32 i64 i32 i32 i32 i32)))
                (data (i32.const 0) "/modified")
                (func (export "request") (param $req i32)
                    {request_body})
                (func (export "response") (param $resp i32)
                    (if (call $status (local.get $resp) (i32.const 203)) (then unreachable))
                    (call $response (i32.const 0) (local.get $resp) (i32.const 0) (i64.const 0)
                        (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0))))
            (core instance $i (instantiate $m (with "" (instance
                (export "mem" (memory $mem "mem"))
                (export "path" (func $path))
                (export "status" (func $status))
                (export "reply" (func $reply))
                (export "action" (func $action-return))
                (export "response" (func $response-return))))))
            (func $request async (param "req" (own $req)) (result $action-result)
                (canon lift (core func $i "request") async (memory (core memory $mem "mem"))))
            (func $response async (param "resp" (own $resp)) (result $response-result)
                (canon lift (core func $i "response") async (memory (core memory $mem "mem"))))
            (instance $filter (export "handle-request" (func $request)) (export "handle-response" (func $response)))
            (export "wasi:http/filter-handler@0.3.3" (instance $filter)))"#
        )
    }

    fn incoming() -> IncomingHttpRequest {
        IncomingHttpRequest {
            method: "POST".into(),
            path_with_query: Some("/filter?q=1".into()),
            scheme: Some("https".into()),
            authority: Some("example.org".into()),
            headers: vec![("x-test".into(), b"value".to_vec())],
            body: b"request body".to_vec(),
        }
    }

    fn make_linker(context: &Arc<Wasi02Ctx>, filter_enabled: bool) -> ComponentLinker {
        let mut linker = ComponentLinker::new();
        if filter_enabled {
            crate::add_wasi_03_http_filter_to_linker(&mut linker, context);
        } else {
            crate::add_wasi_03_to_linker(&mut linker, context);
        }
        linker.define_instance_resource_func("test:filter/api", "reply", |_, host, values| {
            let [request] = values else {
                panic!("expected a request")
            };
            let _request = host.resource::<Http03Request>(request)?;
            Ok(Some(host.new_owned_result(Arc::new(Http03Response {
                state: Mutex::new(Http03ResponseState {
                    trailers: None,
                    status: 403,
                    headers: Arc::new(Fields {
                        state: Mutex::new(FieldsState {
                            entries: Vec::new(),
                            mutable: false,
                        }),
                    }),
                    body: Http03Body::Buffered(b"denied".to_vec()),
                }),
            }))?))
        });
        linker
    }

    const FORWARD: &str = "(if (call $path (local.get $req) (i32.const 1) (i32.const 0) (i32.const 9)) (then unreachable))
                           (call $action (i32.const 0) (i32.const 0) (local.get $req) (i64.const 0)
                            (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0))";
    const RESPOND: &str =
        "(call $action (i32.const 0) (i32.const 1) (call $reply (local.get $req)) (i64.const 0)
                            (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0))";

    #[test]
    fn filter_forwards_or_responds_and_resumes_on_a_fresh_instance() {
        let engine = Engine::default();
        let context = Arc::new(Wasi02Ctx::builder().max_stream_bytes(32).build().unwrap());
        let linker = make_linker(&context, true);
        let short_reply = OutgoingHttpResponse {
            status: 403,
            headers: Vec::new(),
            body: b"denied".to_vec(),
        };
        let input = HttpFilterRequest {
            request: incoming(),
            options: Some(HttpFilterRequestOptions {
                connect_timeout_ns: Some(1234),
                first_byte_timeout_ns: Some(2345),
                between_bytes_timeout_ns: None,
            }),
        };
        let mut forwarded = input.clone();
        forwarded.request.path_with_query = Some("/modified".into());
        for (body, expected) in [
            (FORWARD, HttpFilterAction::Forward(forwarded)),
            (RESPOND, HttpFilterAction::Respond(short_reply.clone())),
        ] {
            let component = engine
                .compile_component(wasmd_text::encode(&filter_source(body)).unwrap())
                .unwrap();
            let mut store = engine.new_store();
            assert!(
                engine
                    .instantiate_component(&component, &make_linker(&context, false), &mut store)
                    .is_err()
            );
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            let action =
                handle_filter_request_03(&instance, &mut store, &context, input.clone()).unwrap();
            assert_eq!(action, expected);
            if matches!(action, HttpFilterAction::Forward(_)) {
                let mut next_store = engine.new_store();
                let next = engine
                    .instantiate_component(&component, &linker, &mut next_store)
                    .unwrap();
                assert_eq!(
                    handle_filter_response_03(
                        &next,
                        &mut next_store,
                        &context,
                        short_reply.clone()
                    )
                    .unwrap(),
                    OutgoingHttpResponse {
                        status: 203,
                        ..short_reply.clone()
                    }
                );
            }
        }
    }

    #[test]
    fn constructed_response_preserves_the_trailers_endpoint_until_consumed() {
        let errors = crate::contract_031::error_declarations("http", "0.3.3");
        let src = format!(
            r#"(component
            (import "wasi:http/types@0.3.3" (instance $t
                {errors}
                (export "fields" (type $fields (sub resource)))
                (export "response" (type $resp (sub resource)))
                (type $trailers (future (result (option (own $fields)) (error $error))))
                (type $completion (future (result (error $error))))
                (export "[static]response.new" (func (param "headers" (own $fields))
                    (param "contents" (option (stream u8))) (param "trailers" $trailers)
                    (result (tuple (own $resp) $completion))))
                (export "[static]response.consume-body" (func (param "this" (own $resp))
                    (param "res" $completion) (result (tuple (stream u8) $trailers))))))
            (alias export $t "fields" (type $fields))
            (alias export $t "error-code" (type $error))
            (type $trailers (future (result (option (own $fields)) (error $error))))
            (import "test:filter/api" (instance $api
                (export "trailers" (func (result $trailers)))))
            (export "trailers" (func $api "trailers"))
            (export "http" (instance $t)))"#
        );
        let engine = Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode(&src).unwrap())
            .unwrap();
        let context = Arc::new(Wasi02Ctx::builder().build().unwrap());
        let mut linker = ComponentLinker::new();
        crate::add_wasi_03_http_filter_to_linker(&mut linker, &context);
        linker.define_instance_resource_func("test:filter/api", "trailers", |_, host, _| {
            Ok(Some(host.new_ready_future_result(Some(
                super::super::ok(Some(CanonicalValue::Option(None))),
            ))?))
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let http = instance.get_instance("http").unwrap();
        let new = http.get_func("[static]response.new").unwrap();
        let consume = http.get_func("[static]response.consume-body").unwrap();
        let fields = Arc::new(Fields {
            state: Mutex::new(FieldsState {
                entries: Vec::new(),
                mutable: false,
            }),
        });
        let args = [
            new.new_owned_argument_payload(0, fields).unwrap(),
            CanonicalValue::Option(None),
            instance
                .invoke(&mut store, "trailers", &[])
                .unwrap()
                .unwrap(),
        ];
        let Some(CanonicalValue::Tuple(created)) = new
            .call(&mut store, &args)
            .unwrap()
            .finish(&mut store)
            .unwrap()
        else {
            panic!("expected response and completion")
        };
        assert_eq!(instance.futures().live_handle_count().unwrap(), 2);
        let Some(CanonicalValue::Tuple(body)) = consume
            .call(&mut store, &created)
            .unwrap()
            .finish(&mut store)
            .unwrap()
        else {
            panic!("expected contents and trailers")
        };
        assert_eq!(body[1], args[2]);
        assert_eq!(instance.futures().live_handle_count().unwrap(), 1);
        assert!(
            consume
                .drain_stream_argument(&body[0], 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn oversized_filter_response_releases_the_returned_payload() {
        let engine = Engine::default();
        let context = Arc::new(Wasi02Ctx::builder().max_stream_bytes(16).build().unwrap());
        let component = engine
            .compile_component(wasmd_text::encode(&filter_source(RESPOND)).unwrap())
            .unwrap();
        let mut linker = ComponentLinker::new();
        crate::add_wasi_03_http_filter_to_linker(&mut linker, &context);
        let held = Arc::new(Mutex::new(std::sync::Weak::new()));
        let produced = Arc::clone(&held);
        linker.define_instance_resource_func("test:filter/api", "reply", move |_, host, values| {
            let [request] = values else {
                panic!("expected a request")
            };
            host.resource::<Http03Request>(request)?;
            let response = Arc::new(Http03Response {
                state: Mutex::new(Http03ResponseState {
                    trailers: None,
                    status: 200,
                    headers: Arc::new(Fields {
                        state: Mutex::new(FieldsState {
                            entries: Vec::new(),
                            mutable: false,
                        }),
                    }),
                    body: Http03Body::Buffered(vec![0; 17]),
                }),
            });
            *produced.lock().unwrap() = Arc::downgrade(&response);
            Ok(Some(host.new_owned_result(response)?))
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let error =
            handle_filter_request_03(&instance, &mut store, &context, incoming()).unwrap_err();
        assert!(error.to_string().contains("configured limit"), "{error}");
        assert!(held.lock().unwrap().upgrade().is_none());
    }

    #[test]
    fn filter_rejects_swapped_request_resource_before_guest_execution() {
        let engine = Engine::default();
        let context = Arc::new(Wasi02Ctx::builder().build().unwrap());
        let src = filter_source("unreachable").replace(
            "async (param \"req\" (own $req))",
            "async (param \"req\" (own $resp))",
        );
        let component = engine
            .compile_component(wasmd_text::encode(&src).unwrap())
            .unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &make_linker(&context, true), &mut store)
            .unwrap();
        let error =
            handle_filter_request_03(&instance, &mut store, &context, incoming()).unwrap_err();
        assert!(error.to_string().contains("signature"), "{error}");
    }
}
