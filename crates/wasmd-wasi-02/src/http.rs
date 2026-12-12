//! HTTP host resources for WASI 0.2 and 0.3.

mod filter;
pub use filter::{
    HttpFilterAction, HttpFilterRequest, HttpFilterRequestOptions, handle_filter_request_03,
    handle_filter_response_03,
};

#[allow(clippy::wildcard_imports)]
use super::*;
use reqwest::blocking::Client;
use reqwest::header::{HOST, HeaderMap, HeaderName, HeaderValue};
use url::Url;
use wasmd::{AsyncExecutor, ComponentExecutionError, ComponentFunc, ComponentInstance, Store};

/// Host-side request supplied to a `wasi:http/incoming-handler` component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncomingHttpRequest {
    /// HTTP method, including extension methods.
    pub method: String,
    /// Path and optional query component.
    pub path_with_query: Option<String>,
    /// URI scheme when known.
    pub scheme: Option<String>,
    /// Request authority when known.
    pub authority: Option<String>,
    /// Ordered header entries.
    pub headers: Vec<(String, Vec<u8>)>,
    /// Complete bounded request body.
    pub body: Vec<u8>,
}

/// Host-side response produced by a `wasi:http/incoming-handler` component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutgoingHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Ordered header entries.
    pub headers: Vec<(String, Vec<u8>)>,
    /// Complete bounded response body.
    pub body: Vec<u8>,
}

#[derive(Debug)]
struct Fields {
    state: Mutex<FieldsState>,
}

#[derive(Clone, Debug)]
struct FieldsState {
    entries: Vec<(String, Vec<u8>)>,
    mutable: bool,
}

#[derive(Debug)]
struct IncomingRequestResource {
    method: String,
    path_with_query: Option<String>,
    scheme: Option<String>,
    authority: Option<String>,
    headers: Arc<Fields>,
    body: Arc<Mutex<Option<Vec<u8>>>>,
}

#[derive(Debug)]
struct IncomingResponseResource {
    status: u16,
    headers: Arc<Fields>,
    body: Arc<Mutex<Option<Vec<u8>>>>,
}

#[derive(Debug)]
struct IncomingBody {
    bytes: Arc<Mutex<Option<Vec<u8>>>>,
    stream_taken: Mutex<bool>,
}

#[derive(Debug)]
struct OutgoingBody {
    bytes: Arc<Mutex<Vec<u8>>>,
    stream_taken: Mutex<bool>,
    finished: Mutex<bool>,
    content_length: Option<u64>,
    body_size_error: &'static str,
}

#[derive(Debug)]
struct OutgoingRequestResource {
    state: Mutex<OutgoingRequestState>,
}

#[derive(Debug)]
struct OutgoingRequestState {
    method: String,
    path_with_query: Option<String>,
    scheme: Option<String>,
    authority: Option<String>,
    headers: Arc<Fields>,
    body: Arc<OutgoingBody>,
    body_taken: bool,
}

#[derive(Debug)]
struct OutgoingResponseResource {
    state: Mutex<OutgoingResponseState>,
}

#[derive(Debug)]
struct OutgoingResponseState {
    status: u16,
    headers: Arc<Fields>,
    body: Arc<OutgoingBody>,
    body_taken: bool,
}

#[derive(Debug, Default)]
struct RequestOptions {
    state: Mutex<RequestOptionsState>,
}

#[derive(Clone, Debug)]
struct RequestOptionsState {
    connect: Option<u64>,
    first_byte: Option<u64>,
    between_bytes: Option<u64>,
    mutable: bool,
}

impl Default for RequestOptionsState {
    fn default() -> Self {
        Self {
            connect: None,
            first_byte: None,
            between_bytes: None,
            mutable: true,
        }
    }
}

#[derive(Debug)]
struct FutureIncomingResponse {
    result: Mutex<Option<Result<Arc<IncomingResponseResource>, CanonicalValue>>>,
}

#[derive(Debug)]
struct FutureTrailers {
    taken: Mutex<bool>,
}

#[derive(Debug)]
struct ResponseOutparam {
    response: SharedOutgoingResult,
}

type SharedOutgoingResult =
    Arc<Mutex<Option<Result<Arc<OutgoingResponseResource>, CanonicalValue>>>>;

#[derive(Debug)]
struct Http03Request {
    state: Mutex<Http03RequestState>,
}

#[derive(Debug)]
struct Http03RequestState {
    method: String,
    path_with_query: Option<String>,
    scheme: Option<String>,
    authority: Option<String>,
    headers: Arc<Fields>,
    body: Http03Body,
    trailers: Option<wasmd::ComponentReadableFuture>,
    options: Option<Arc<RequestOptions>>,
}

#[derive(Debug)]
struct Http03Response {
    state: Mutex<Http03ResponseState>,
}

#[derive(Debug)]
struct Http03ResponseState {
    status: u16,
    headers: Arc<Fields>,
    body: Http03Body,
    trailers: Option<wasmd::ComponentReadableFuture>,
}

#[derive(Debug)]
enum Http03Body {
    Buffered(Vec<u8>),
    Stream(wasmd::ComponentReadableStream),
    Consumed,
}

impl Http03Body {
    fn from_contents(
        host: &ComponentHostContext,
        value: &CanonicalValue,
    ) -> Result<Self, ComponentExecutionError> {
        match value {
            CanonicalValue::Option(None) => Ok(Self::Buffered(Vec::new())),
            CanonicalValue::Option(Some(value)) => {
                host.take_readable_stream(value).map(Self::Stream)
            }
            _ => Err(host_error("HTTP contents is not an option")),
        }
    }

    fn take_stream(
        &mut self,
        host: &ComponentHostContext,
    ) -> Result<CanonicalValue, ComponentExecutionError> {
        match std::mem::replace(self, Self::Consumed) {
            Self::Buffered(bytes) => host.new_ready_stream_result(
                bytes
                    .into_iter()
                    .map(|byte| Some(CanonicalValue::U8(byte)))
                    .collect(),
            ),
            Self::Stream(stream) => Ok(stream.into_value()),
            Self::Consumed => Err(host_error("HTTP body was already consumed")),
        }
    }

    fn take_bytes(&mut self, limit: u64) -> Result<Vec<u8>, ComponentExecutionError> {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        match std::mem::replace(self, Self::Consumed) {
            Self::Buffered(bytes) if bytes.len() <= limit => Ok(bytes),
            Self::Buffered(_) => Err(host_error("HTTP body exceeds the configured limit")),
            Self::Stream(stream) => stream
                .drain(limit)?
                .into_iter()
                .map(|value| match value {
                    Some(CanonicalValue::U8(byte)) => Ok(byte),
                    _ => Err(host_error("HTTP body is not stream<u8>")),
                })
                .collect(),
            Self::Consumed => Err(host_error("HTTP body was already consumed")),
        }
    }
}

fn ready_http_future(
    host: &ComponentHostContext,
    value: CanonicalValue,
) -> Result<wasmd::ComponentReadableFuture, ComponentExecutionError> {
    host.take_readable_future(&host.new_ready_future_result(Some(value))?)
}

fn consume_http_body(
    host: &ComponentHostContext,
    completion: &CanonicalValue,
    body: &mut Http03Body,
    trailers: &mut Option<wasmd::ComponentReadableFuture>,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    // The buffered host has completed its side of the transfer. Release the
    // caller's completion endpoint and pass through any supplied trailers.
    let _completion = host.take_readable_future(completion)?;
    let trailers = match trailers.take() {
        Some(trailers) => trailers,
        None => ready_http_future(host, ok(Some(CanonicalValue::Option(None))))?,
    };
    Ok(Some(CanonicalValue::Tuple(vec![
        body.take_stream(host)?,
        trailers.into_value(),
    ])))
}

pub(super) fn add_wasi_03_to_linker(
    linker: &mut ComponentLinker,
    context: &Arc<Wasi02Ctx>,
    version: &str,
) {
    let interface = format!("wasi:http/types@{version}");
    add_fields(linker, &interface);
    add_http_03_field_aliases(linker, &interface);
    add_options(linker, &interface, "get-");
    add_http_03_requests(linker, &interface);
    add_http_03_responses(linker, &interface);
    let context = Arc::clone(context);
    linker.define_instance_resource_func(
        format!("wasi:http/client@{version}"),
        "send",
        move |_store, host, values| http_03_send(host, values, &context),
    );
    linker.define_instance_namespace(format!("wasi:http/handler@{version}"));
}

fn add_http_03_field_aliases(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[method]fields.copy-all",
        |_store, host, values| {
            let [fields] = values else {
                return Err(host_error("fields.copy-all expects self"));
            };
            let fields = host.resource::<Fields>(fields)?;
            Ok(Some(CanonicalValue::List(
                lock_result(&fields.state)?
                    .entries
                    .iter()
                    .map(|(name, value)| {
                        CanonicalValue::Tuple(vec![
                            CanonicalValue::String(name.clone()),
                            byte_list(value),
                        ])
                    })
                    .collect(),
            )))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.get-and-delete",
        |_store, host, values| {
            let [fields, CanonicalValue::String(name)] = values else {
                return Err(host_error("fields.get-and-delete arguments are invalid"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let mut state = lock_result(&fields.state)?;
            if !state.mutable {
                return Ok(Some(header_err("immutable")));
            }
            if !valid_header_name(name) {
                return Ok(Some(header_err("invalid-syntax")));
            }
            let mut removed = Vec::new();
            state.entries.retain(|(entry, value)| {
                if entry.eq_ignore_ascii_case(name) {
                    removed.push(byte_list(value));
                    false
                } else {
                    true
                }
            });
            Ok(Some(ok(Some(CanonicalValue::List(removed)))))
        },
    );
}

#[allow(clippy::too_many_lines)]
fn add_http_03_requests(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[static]request.new",
        |_store, host, values| {
            let [headers, contents, trailers, options] = values else {
                return Err(host_error("request.new arguments are invalid"));
            };
            let headers = host.resource::<Fields>(headers)?;
            let body = Http03Body::from_contents(host, contents)?;
            let trailers = Some(host.take_readable_future(trailers)?);
            let options = match options {
                CanonicalValue::Option(Some(value)) => {
                    let options = host.resource::<RequestOptions>(value)?;
                    Some(Arc::new(RequestOptions {
                        state: Mutex::new(RequestOptionsState {
                            mutable: false,
                            ..lock_result(&options.state)?.clone()
                        }),
                    }))
                }
                CanonicalValue::Option(None) => None,
                _ => return Err(host_error("request.new options are invalid")),
            };
            let transmitted = ready_http_future(host, ok(None))?;
            let request = host.new_owned_result_payload(Arc::new(Http03Request {
                state: Mutex::new(Http03RequestState {
                    trailers,
                    method: "GET".to_owned(),
                    path_with_query: None,
                    scheme: None,
                    authority: None,
                    headers: immutable_fields(&headers)?,
                    body,
                    options,
                }),
            }))?;
            Ok(Some(CanonicalValue::Tuple(vec![
                request,
                transmitted.into_value(),
            ])))
        },
    );
    for (name, getter) in [
        ("get-method", Http03RequestGetter::Method),
        ("get-path-with-query", Http03RequestGetter::Path),
        ("get-scheme", Http03RequestGetter::Scheme),
        ("get-authority", Http03RequestGetter::Authority),
    ] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]request.{name}"),
            move |_store, host, values| http_03_request_get(host, values, getter),
        );
    }
    for (name, setter) in [
        ("set-method", OutgoingSetter::Method),
        ("set-path-with-query", OutgoingSetter::Path),
        ("set-scheme", OutgoingSetter::Scheme),
        ("set-authority", OutgoingSetter::Authority),
    ] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]request.{name}"),
            move |_store, host, values| http_03_request_set(host, values, setter),
        );
    }
    linker.define_instance_resource_func(
        interface,
        "[method]request.get-headers",
        |_store, host, values| {
            let [request] = values else {
                return Err(host_error("request.get-headers expects self"));
            };
            let request = host.resource::<Http03Request>(request)?;
            let headers = Arc::clone(&lock_result(&request.state)?.headers);
            Ok(Some(host.new_owned_result(headers)?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]request.get-options",
        |_store, host, values| {
            let [request] = values else {
                return Err(host_error("request.get-options expects self"));
            };
            let request = host.resource::<Http03Request>(request)?;
            let options = lock_result(&request.state)?.options.clone();
            Ok(Some(CanonicalValue::Option(
                options
                    .map(|options| host.new_owned_result_payload(options).map(Box::new))
                    .transpose()?,
            )))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]request-options.clone",
        |_store, host, values| {
            let [options] = values else {
                return Err(host_error("request-options.clone expects self"));
            };
            let options = host.resource::<RequestOptions>(options)?;
            let mut state = lock_result(&options.state)?.clone();
            state.mutable = true;
            Ok(Some(host.new_owned_result(Arc::new(RequestOptions {
                state: Mutex::new(state),
            }))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[static]request.consume-body",
        |_store, host, values| {
            let [request, result] = values else {
                return Err(host_error("request.consume-body arguments are invalid"));
            };
            let request = host.resource::<Http03Request>(request)?;
            let Http03RequestState { body, trailers, .. } = &mut *lock_result(&request.state)?;
            consume_http_body(host, result, body, trailers)
        },
    );
}

#[derive(Clone, Copy)]
enum Http03RequestGetter {
    Method,
    Path,
    Scheme,
    Authority,
}

fn http_03_request_get(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    getter: Http03RequestGetter,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request] = values else {
        return Err(host_error("request getter expects self"));
    };
    let request = host.resource::<Http03Request>(request)?;
    let state = lock_result(&request.state)?;
    Ok(Some(match getter {
        Http03RequestGetter::Method => method_value(&state.method),
        Http03RequestGetter::Path => string_option(state.path_with_query.clone()),
        Http03RequestGetter::Scheme => scheme_option(state.scheme.as_deref()),
        Http03RequestGetter::Authority => string_option(state.authority.clone()),
    }))
}

fn http_03_request_set(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    setter: OutgoingSetter,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request, value] = values else {
        return Err(host_error("request setter arguments are invalid"));
    };
    let request = host.resource::<Http03Request>(request)?;
    let mut state = lock_result(&request.state)?;
    let valid = match setter {
        OutgoingSetter::Method => parse_method(value)
            .filter(|value| valid_method(value))
            .map(|value| state.method = value),
        OutgoingSetter::Path => parse_string_option(value)
            .filter(|value| value.as_ref().is_none_or(|value| valid_path(value)))
            .map(|value| state.path_with_query = value),
        OutgoingSetter::Scheme => parse_scheme_option(value)
            .filter(|value| value.as_ref().is_none_or(|value| valid_scheme(value)))
            .map(|value| state.scheme = value),
        OutgoingSetter::Authority => parse_string_option(value)
            .filter(|value| value.as_ref().is_none_or(|value| valid_authority(value)))
            .map(|value| state.authority = value),
    };
    Ok(Some(CanonicalValue::Result {
        ok: valid.is_some(),
        payload: None,
    }))
}

fn add_http_03_responses(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[static]response.new",
        |_store, host, values| {
            let [headers, contents, trailers] = values else {
                return Err(host_error("response.new arguments are invalid"));
            };
            let headers = host.resource::<Fields>(headers)?;
            let trailers = host.take_readable_future(trailers)?;
            let body = Http03Body::from_contents(host, contents)?;
            let transmitted = ready_http_future(host, ok(None))?;
            let response = host.new_owned_result_payload(Arc::new(Http03Response {
                state: Mutex::new(Http03ResponseState {
                    trailers: Some(trailers),
                    status: 200,
                    headers: immutable_fields(&headers)?,
                    body,
                }),
            }))?;
            Ok(Some(CanonicalValue::Tuple(vec![
                response,
                transmitted.into_value(),
            ])))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]response.get-status-code",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("response.get-status-code expects self"));
            };
            let response = host.resource::<Http03Response>(response)?;
            Ok(Some(CanonicalValue::U16(
                lock_result(&response.state)?.status,
            )))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]response.set-status-code",
        |_store, host, values| {
            let [response, CanonicalValue::U16(status)] = values else {
                return Err(host_error("response.set-status-code arguments are invalid"));
            };
            let response = host.resource::<Http03Response>(response)?;
            if !(100..=599).contains(status) {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            lock_result(&response.state)?.status = *status;
            Ok(Some(ok(None)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]response.get-headers",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("response.get-headers expects self"));
            };
            let response = host.resource::<Http03Response>(response)?;
            let headers = Arc::clone(&lock_result(&response.state)?.headers);
            Ok(Some(host.new_owned_result(headers)?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[static]response.consume-body",
        |_store, host, values| {
            let [response, result] = values else {
                return Err(host_error("response.consume-body arguments are invalid"));
            };
            let response = host.resource::<Http03Response>(response)?;
            let Http03ResponseState { body, trailers, .. } = &mut *lock_result(&response.state)?;
            consume_http_body(host, result, body, trailers)
        },
    );
}

#[allow(clippy::too_many_lines)]
fn http_03_send(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    context: &Wasi02Ctx,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request] = values else {
        return Err(host_error("client.send expects one request"));
    };
    let request = host.resource::<Http03Request>(request)?;
    let mut state = lock_result(&request.state)?;
    let body = state.body.take_bytes(context.max_stream_bytes)?;
    let scheme = state.scheme.as_deref().unwrap_or("https");
    let Some(authority) = state.authority.as_deref() else {
        return Ok(Some(http_result_err("HTTP-request-URI-invalid", None)));
    };
    let path = state.path_with_query.as_deref().unwrap_or("/");
    let target = match OutgoingTarget::new(context, scheme, authority, path) {
        Ok(target) => target,
        Err(case) => return Ok(Some(http_result_err(case, None))),
    };
    let headers = lock_result(&state.headers.state)?.entries.clone();
    if header_size(&headers) > context.max_http_header_bytes {
        return Ok(Some(http_result_err(
            "HTTP-request-header-section-size",
            None,
        )));
    }
    let (connect_timeout, response_timeout) =
        state
            .options
            .as_deref()
            .map_or((None, context.http_timeout), |options| {
                let options = lock(&options.state);
                let response_timeout = [options.first_byte, options.between_bytes]
                    .into_iter()
                    .flatten()
                    .map(Duration::from_nanos)
                    .fold(context.http_timeout, Duration::min);
                (options.connect.map(Duration::from_nanos), response_timeout)
            });
    let Ok(method) = reqwest::Method::from_bytes(state.method.as_bytes()) else {
        return Ok(Some(http_result_err("HTTP-request-method-invalid", None)));
    };
    drop(state);
    let client = target
        .client(connect_timeout, response_timeout)
        .map_err(|error| host_error(&format!("cannot build HTTP client: {error}")))?;
    let builder = match target.request(&client, method, headers, body) {
        Ok(builder) => builder,
        Err(case) => return Ok(Some(http_result_err(case, None))),
    };
    let response = match builder.send() {
        Ok(response) => response,
        Err(error) => {
            return Ok(Some(CanonicalValue::Result {
                ok: false,
                payload: Some(Box::new(transport_error(&error))),
            }));
        }
    };
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    if header_size(&headers) > context.max_http_header_bytes {
        return Ok(Some(http_result_err(
            "HTTP-response-header-section-size",
            None,
        )));
    }
    let body = match response.bytes() {
        Ok(body) if u64::try_from(body.len()).unwrap_or(u64::MAX) <= context.max_stream_bytes => {
            body.to_vec()
        }
        Ok(_) => return Ok(Some(http_result_err("HTTP-response-body-size", None))),
        Err(error) => {
            return Ok(Some(CanonicalValue::Result {
                ok: false,
                payload: Some(Box::new(transport_error(&error))),
            }));
        }
    };
    let response = host.new_owned_result_payload(Arc::new(Http03Response {
        state: Mutex::new(Http03ResponseState {
            trailers: None,
            status,
            headers: Arc::new(Fields {
                state: Mutex::new(FieldsState {
                    entries: headers,
                    mutable: false,
                }),
            }),
            body: Http03Body::Buffered(body),
        }),
    }))?;
    Ok(Some(ok(Some(response))))
}

fn immutable_fields(fields: &Fields) -> Result<Arc<Fields>, ComponentExecutionError> {
    Ok(Arc::new(Fields {
        state: Mutex::new(FieldsState {
            entries: lock_result(&fields.state)?.entries.clone(),
            mutable: false,
        }),
    }))
}

pub(super) fn add_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    let interface = format!("wasi:http/types@{version}");
    add_fields(linker, &interface);
    add_incoming(linker, &interface);
    add_outgoing(linker, &interface);
    add_options(linker, &interface, "");
    add_futures(linker, &interface);
    add_response_outparam(linker, &interface);
    linker.define_instance_resource_func(&interface, "http-error-code", |_store, host, values| {
        let [error] = values else {
            return Err(host_error("http-error-code expects one io-error"));
        };
        let error = host.resource::<IoError>(error)?;
        Ok(Some(CanonicalValue::Option(
            error
                .filesystem_code
                .is_none()
                .then(|| Box::new(http_error("internal-error", Some(&error.message)))),
        )))
    });

    let outgoing_context = Arc::clone(context);
    linker.define_instance_resource_func(
        format!("wasi:http/outgoing-handler@{version}"),
        "handle",
        move |_store, host, values| outgoing_handle(host, values, &outgoing_context),
    );
}

#[allow(clippy::too_many_lines)]
fn add_fields(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[constructor]fields",
        |_store, host, values| {
            expect_no_arguments(values)?;
            Ok(Some(host.new_owned_result(Arc::new(Fields {
                state: Mutex::new(FieldsState {
                    entries: Vec::new(),
                    mutable: true,
                }),
            }))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[static]fields.from-list",
        |_store, host, values| {
            let [CanonicalValue::List(entries)] = values else {
                return Err(host_error("fields.from-list expects a list"));
            };
            match parse_field_entries(entries) {
                Ok(entries) => Ok(Some(ok(Some(host.new_owned_result_payload(Arc::new(
                    Fields {
                        state: Mutex::new(FieldsState {
                            entries,
                            mutable: true,
                        }),
                    },
                ))?)))),
                Err(error) => Ok(Some(header_err(error))),
            }
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.get",
        |_store, host, values| {
            let [fields, CanonicalValue::String(name)] = values else {
                return Err(host_error("fields.get arguments are invalid"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let state = lock_result(&fields.state)?;
            let values = if valid_header_name(name) {
                state
                    .entries
                    .iter()
                    .filter(|(entry, _)| entry.eq_ignore_ascii_case(name))
                    .map(|(_, value)| byte_list(value))
                    .collect()
            } else {
                Vec::new()
            };
            Ok(Some(CanonicalValue::List(values)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.has",
        |_store, host, values| {
            let [fields, CanonicalValue::String(name)] = values else {
                return Err(host_error("fields.has arguments are invalid"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let state = lock_result(&fields.state)?;
            Ok(Some(CanonicalValue::Bool(
                valid_header_name(name)
                    && state
                        .entries
                        .iter()
                        .any(|(entry, _)| entry.eq_ignore_ascii_case(name)),
            )))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.set",
        |_store, host, values| {
            let [
                fields,
                CanonicalValue::String(name),
                CanonicalValue::List(values),
            ] = values
            else {
                return Err(host_error("fields.set arguments are invalid"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let mut state = lock_result(&fields.state)?;
            if !state.mutable {
                return Ok(Some(header_err("immutable")));
            }
            let parsed = values
                .iter()
                .map(|value| match value {
                    CanonicalValue::List(bytes) => canonical_bytes(bytes),
                    _ => Err(host_error("field value is not list<u8>")),
                })
                .collect::<Result<Vec<_>, _>>()?;
            if let Err(error) = validate_header(name, &parsed) {
                return Ok(Some(header_err(error)));
            }
            state
                .entries
                .retain(|(entry, _)| !entry.eq_ignore_ascii_case(name));
            state
                .entries
                .extend(parsed.into_iter().map(|value| (name.clone(), value)));
            Ok(Some(ok(None)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.delete",
        |_store, host, values| {
            let [fields, CanonicalValue::String(name)] = values else {
                return Err(host_error("fields.delete arguments are invalid"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let mut state = lock_result(&fields.state)?;
            if !state.mutable {
                return Ok(Some(header_err("immutable")));
            }
            if !valid_header_name(name) {
                return Ok(Some(header_err("invalid-syntax")));
            }
            state
                .entries
                .retain(|(entry, _)| !entry.eq_ignore_ascii_case(name));
            Ok(Some(ok(None)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.append",
        |_store, host, values| {
            let [
                fields,
                CanonicalValue::String(name),
                CanonicalValue::List(value),
            ] = values
            else {
                return Err(host_error("fields.append arguments are invalid"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let mut state = lock_result(&fields.state)?;
            if !state.mutable {
                return Ok(Some(header_err("immutable")));
            }
            let value = canonical_bytes(value)?;
            if let Err(error) = validate_header(name, std::slice::from_ref(&value)) {
                return Ok(Some(header_err(error)));
            }
            state.entries.push((name.clone(), value));
            Ok(Some(ok(None)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.entries",
        |_store, host, values| {
            let [fields] = values else {
                return Err(host_error("fields.entries expects self"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let entries = lock_result(&fields.state)?
                .entries
                .iter()
                .map(|(name, value)| {
                    CanonicalValue::Tuple(vec![
                        CanonicalValue::String(name.clone()),
                        byte_list(value),
                    ])
                })
                .collect();
            Ok(Some(CanonicalValue::List(entries)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]fields.clone",
        |_store, host, values| {
            let [fields] = values else {
                return Err(host_error("fields.clone expects self"));
            };
            let fields = host.resource::<Fields>(fields)?;
            let entries = lock_result(&fields.state)?.entries.clone();
            Ok(Some(host.new_owned_result(Arc::new(Fields {
                state: Mutex::new(FieldsState {
                    entries,
                    mutable: true,
                }),
            }))?))
        },
    );
}

#[allow(clippy::too_many_lines)]
fn add_incoming(linker: &mut ComponentLinker, interface: &str) {
    for (name, accessor) in [
        ("method", IncomingAccessor::Method),
        ("path-with-query", IncomingAccessor::Path),
        ("scheme", IncomingAccessor::Scheme),
        ("authority", IncomingAccessor::Authority),
    ] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]incoming-request.{name}"),
            move |_store, host, values| incoming_accessor(host, values, accessor),
        );
    }
    linker.define_instance_resource_func(
        interface,
        "[method]incoming-request.headers",
        |_store, host, values| {
            let [request] = values else {
                return Err(host_error("incoming-request.headers expects self"));
            };
            let request = host.resource::<IncomingRequestResource>(request)?;
            Ok(Some(host.new_owned_result(Arc::clone(&request.headers))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]incoming-request.consume",
        |_store, host, values| {
            let [request] = values else {
                return Err(host_error("incoming-request.consume expects self"));
            };
            let request = host.resource::<IncomingRequestResource>(request)?;
            let mut body = lock_result(&request.body)?;
            if body.is_none() {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            let incoming = IncomingBody {
                bytes: Arc::new(Mutex::new(body.take())),
                stream_taken: Mutex::new(false),
            };
            Ok(Some(ok(Some(
                host.new_owned_result_payload(Arc::new(incoming))?,
            ))))
        },
    );

    linker.define_instance_resource_func(
        interface,
        "[method]incoming-response.status",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("incoming-response.status expects self"));
            };
            Ok(Some(CanonicalValue::U16(
                host.resource::<IncomingResponseResource>(response)?.status,
            )))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]incoming-response.headers",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("incoming-response.headers expects self"));
            };
            let response = host.resource::<IncomingResponseResource>(response)?;
            Ok(Some(host.new_owned_result(Arc::clone(&response.headers))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]incoming-response.consume",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("incoming-response.consume expects self"));
            };
            let response = host.resource::<IncomingResponseResource>(response)?;
            let mut body = lock_result(&response.body)?;
            if body.is_none() {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            let incoming = IncomingBody {
                bytes: Arc::new(Mutex::new(body.take())),
                stream_taken: Mutex::new(false),
            };
            Ok(Some(ok(Some(
                host.new_owned_result_payload(Arc::new(incoming))?,
            ))))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]incoming-body.stream",
        |_store, host, values| {
            let [body] = values else {
                return Err(host_error("incoming-body.stream expects self"));
            };
            let body = host.resource::<IncomingBody>(body)?;
            let mut taken = lock_result(&body.stream_taken)?;
            if *taken {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            let bytes = lock_result(&body.bytes)?.clone().unwrap_or_default();
            *taken = true;
            Ok(Some(ok(Some(host.new_owned_result_payload(Arc::new(
                Mutex::new(InputStream { bytes, cursor: 0 }),
            ))?))))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[static]incoming-body.finish",
        |_store, host, values| {
            let [body] = values else {
                return Err(host_error("incoming-body.finish expects a body"));
            };
            host.resource::<IncomingBody>(body)?;
            Ok(Some(host.new_owned_result(Arc::new(FutureTrailers {
                taken: Mutex::new(false),
            }))?))
        },
    );
}

#[derive(Clone, Copy)]
enum IncomingAccessor {
    Method,
    Path,
    Scheme,
    Authority,
}

fn incoming_accessor(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    accessor: IncomingAccessor,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request] = values else {
        return Err(host_error("incoming request accessor expects self"));
    };
    let request = host.resource::<IncomingRequestResource>(request)?;
    Ok(Some(match accessor {
        IncomingAccessor::Method => method_value(&request.method),
        IncomingAccessor::Path => string_option(request.path_with_query.clone()),
        IncomingAccessor::Scheme => scheme_option(request.scheme.as_deref()),
        IncomingAccessor::Authority => string_option(request.authority.clone()),
    }))
}

#[allow(clippy::too_many_lines)]
fn add_outgoing(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[constructor]outgoing-request",
        move |_store, host, values| {
            let [headers] = values else {
                return Err(host_error("outgoing-request constructor expects headers"));
            };
            let fields = host.resource::<Fields>(headers)?;
            let headers = immutable_clone(&fields)?;
            let body = new_outgoing_body(&headers, "HTTP-request-body-size")?;
            let request = OutgoingRequestResource {
                state: Mutex::new(OutgoingRequestState {
                    method: "GET".into(),
                    path_with_query: None,
                    scheme: None,
                    authority: None,
                    headers,
                    body,
                    body_taken: false,
                }),
            };
            Ok(Some(host.new_owned_result(Arc::new(request))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-request.body",
        |_store, host, values| {
            let [request] = values else {
                return Err(host_error("outgoing-request.body expects self"));
            };
            let request = host.resource::<OutgoingRequestResource>(request)?;
            let mut state = lock_result(&request.state)?;
            if state.body_taken {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            state.body_taken = true;
            Ok(Some(ok(Some(
                host.new_owned_result_payload(Arc::clone(&state.body))?,
            ))))
        },
    );
    for (name, accessor) in [
        ("method", OutgoingAccessor::Method),
        ("path-with-query", OutgoingAccessor::Path),
        ("scheme", OutgoingAccessor::Scheme),
        ("authority", OutgoingAccessor::Authority),
    ] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]outgoing-request.{name}"),
            move |_store, host, values| outgoing_request_accessor(host, values, accessor),
        );
    }
    for (name, setter) in [
        ("set-method", OutgoingSetter::Method),
        ("set-path-with-query", OutgoingSetter::Path),
        ("set-scheme", OutgoingSetter::Scheme),
        ("set-authority", OutgoingSetter::Authority),
    ] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]outgoing-request.{name}"),
            move |_store, host, values| outgoing_request_setter(host, values, setter),
        );
    }
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-request.headers",
        |_store, host, values| {
            let [request] = values else {
                return Err(host_error("outgoing-request.headers expects self"));
            };
            let request = host.resource::<OutgoingRequestResource>(request)?;
            let headers = Arc::clone(&lock_result(&request.state)?.headers);
            Ok(Some(host.new_owned_result(headers)?))
        },
    );

    linker.define_instance_resource_func(
        interface,
        "[constructor]outgoing-response",
        |_store, host, values| {
            let [headers] = values else {
                return Err(host_error("outgoing-response constructor expects headers"));
            };
            let fields = host.resource::<Fields>(headers)?;
            let headers = immutable_clone(&fields)?;
            let body = new_outgoing_body(&headers, "HTTP-response-body-size")?;
            Ok(Some(host.new_owned_result(Arc::new(
                OutgoingResponseResource {
                    state: Mutex::new(OutgoingResponseState {
                        status: 200,
                        headers,
                        body,
                        body_taken: false,
                    }),
                },
            ))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-response.status-code",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("outgoing-response.status-code expects self"));
            };
            Ok(Some(CanonicalValue::U16(
                lock_result(&host.resource::<OutgoingResponseResource>(response)?.state)?.status,
            )))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-response.set-status-code",
        |_store, host, values| {
            let [response, CanonicalValue::U16(status)] = values else {
                return Err(host_error("set-status-code arguments are invalid"));
            };
            if !(100..=599).contains(status) {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            lock_result(&host.resource::<OutgoingResponseResource>(response)?.state)?.status =
                *status;
            Ok(Some(ok(None)))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-response.headers",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("outgoing-response.headers expects self"));
            };
            let response = host.resource::<OutgoingResponseResource>(response)?;
            let headers = Arc::clone(&lock_result(&response.state)?.headers);
            Ok(Some(host.new_owned_result(headers)?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-response.body",
        |_store, host, values| {
            let [response] = values else {
                return Err(host_error("outgoing-response.body expects self"));
            };
            let response = host.resource::<OutgoingResponseResource>(response)?;
            let mut state = lock_result(&response.state)?;
            if state.body_taken {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            state.body_taken = true;
            Ok(Some(ok(Some(
                host.new_owned_result_payload(Arc::clone(&state.body))?,
            ))))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]outgoing-body.write",
        |_store, host, values| {
            let [body] = values else {
                return Err(host_error("outgoing-body.write expects self"));
            };
            let body = host.resource::<OutgoingBody>(body)?;
            let mut taken = lock_result(&body.stream_taken)?;
            if *taken {
                return Ok(Some(CanonicalValue::Result {
                    ok: false,
                    payload: None,
                }));
            }
            *taken = true;
            Ok(Some(ok(Some(host.new_owned_result_payload(Arc::new(
                Mutex::new(OutputStream {
                    bytes: Vec::new(),
                    permit: 0,
                    target: Some(OutputTarget::HttpBody(Arc::clone(&body.bytes))),
                }),
            ))?))))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[static]outgoing-body.finish",
        |_store, host, values| {
            let [body, _trailers] = values else {
                return Err(host_error("outgoing-body.finish arguments are invalid"));
            };
            let body = host.resource::<OutgoingBody>(body)?;
            let length = u64::try_from(lock_result(&body.bytes)?.len()).unwrap_or(u64::MAX);
            if body
                .content_length
                .is_some_and(|expected| expected != length)
            {
                return Ok(Some(http_result_err(body.body_size_error, None)));
            }
            *lock_result(&body.finished)? = true;
            Ok(Some(ok(None)))
        },
    );
}

#[derive(Clone, Copy)]
enum OutgoingAccessor {
    Method,
    Path,
    Scheme,
    Authority,
}
#[derive(Clone, Copy)]
enum OutgoingSetter {
    Method,
    Path,
    Scheme,
    Authority,
}

fn outgoing_request_accessor(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    accessor: OutgoingAccessor,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request] = values else {
        return Err(host_error("outgoing request accessor expects self"));
    };
    let request = host.resource::<OutgoingRequestResource>(request)?;
    let state = lock_result(&request.state)?;
    Ok(Some(match accessor {
        OutgoingAccessor::Method => method_value(&state.method),
        OutgoingAccessor::Path => string_option(state.path_with_query.clone()),
        OutgoingAccessor::Scheme => scheme_option(state.scheme.as_deref()),
        OutgoingAccessor::Authority => string_option(state.authority.clone()),
    }))
}

fn outgoing_request_setter(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    setter: OutgoingSetter,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request, value] = values else {
        return Err(host_error("outgoing request setter arguments are invalid"));
    };
    let request = host.resource::<OutgoingRequestResource>(request)?;
    let mut state = lock_result(&request.state)?;
    let valid = match setter {
        OutgoingSetter::Method => parse_method(value)
            .filter(|value| valid_method(value))
            .map(|value| state.method = value),
        OutgoingSetter::Path => parse_string_option(value)
            .filter(|value| value.as_ref().is_none_or(|value| valid_path(value)))
            .map(|value| state.path_with_query = value),
        OutgoingSetter::Scheme => parse_scheme_option(value)
            .filter(|value| value.as_ref().is_none_or(|value| valid_scheme(value)))
            .map(|value| state.scheme = value),
        OutgoingSetter::Authority => parse_string_option(value)
            .filter(|value| value.as_ref().is_none_or(|value| valid_authority(value)))
            .map(|value| state.authority = value),
    };
    Ok(Some(CanonicalValue::Result {
        ok: valid.is_some(),
        payload: None,
    }))
}

fn add_options(linker: &mut ComponentLinker, interface: &str, getter_prefix: &str) {
    linker.define_instance_resource_func(
        interface,
        "[constructor]request-options",
        |_store, host, values| {
            expect_no_arguments(values)?;
            Ok(Some(
                host.new_owned_result(Arc::new(RequestOptions::default()))?,
            ))
        },
    );
    for (name, field) in [
        ("connect-timeout", OptionField::Connect),
        ("first-byte-timeout", OptionField::FirstByte),
        ("between-bytes-timeout", OptionField::BetweenBytes),
    ] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]request-options.{getter_prefix}{name}"),
            move |_store, host, values| {
                let [options] = values else {
                    return Err(host_error("request option getter expects self"));
                };
                let options = host.resource::<RequestOptions>(options)?;
                let state = lock_result(&options.state)?;
                let value = match field {
                    OptionField::Connect => state.connect,
                    OptionField::FirstByte => state.first_byte,
                    OptionField::BetweenBytes => state.between_bytes,
                };
                Ok(Some(CanonicalValue::Option(
                    value.map(|value| Box::new(CanonicalValue::U64(value))),
                )))
            },
        );
        linker.define_instance_resource_func(
            interface,
            format!("[method]request-options.set-{name}"),
            move |_store, host, values| {
                let [options, value] = values else {
                    return Err(host_error("request option setter arguments are invalid"));
                };
                let Some(value) = parse_u64_option(value) else {
                    return Ok(Some(CanonicalValue::Result {
                        ok: false,
                        payload: None,
                    }));
                };
                let options = host.resource::<RequestOptions>(options)?;
                let mut state = lock_result(&options.state)?;
                if !state.mutable {
                    return Ok(Some(CanonicalValue::Result {
                        ok: false,
                        payload: Some(Box::new(CanonicalValue::Variant {
                            case: "immutable".into(),
                            payload: None,
                        })),
                    }));
                }
                match field {
                    OptionField::Connect => state.connect = value,
                    OptionField::FirstByte => state.first_byte = value,
                    OptionField::BetweenBytes => state.between_bytes = value,
                }
                Ok(Some(ok(None)))
            },
        );
    }
}

#[derive(Clone, Copy)]
enum OptionField {
    Connect,
    FirstByte,
    BetweenBytes,
}

fn add_futures(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[method]future-incoming-response.subscribe",
        |_store, host, values| {
            let [future] = values else {
                return Err(host_error("future response subscribe expects self"));
            };
            host.resource::<FutureIncomingResponse>(future)?;
            Ok(Some(host.new_owned_result(Arc::new(Pollable(
                PollSource::Deterministic(true),
            )))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]future-incoming-response.get",
        |_store, host, values| {
            let [future] = values else {
                return Err(host_error("future response get expects self"));
            };
            let future = host.resource::<FutureIncomingResponse>(future)?;
            let Some(result) = lock_result(&future.result)?.take() else {
                return Ok(Some(CanonicalValue::Option(Some(Box::new(
                    CanonicalValue::Result {
                        ok: false,
                        payload: None,
                    },
                )))));
            };
            let inner = match result {
                Ok(response) => CanonicalValue::Result {
                    ok: true,
                    payload: Some(Box::new(host.new_owned_result_payload(response)?)),
                },
                Err(error) => CanonicalValue::Result {
                    ok: false,
                    payload: Some(Box::new(error)),
                },
            };
            Ok(Some(CanonicalValue::Option(Some(Box::new(ok(Some(
                inner,
            )))))))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]future-trailers.subscribe",
        |_store, host, values| {
            let [future] = values else {
                return Err(host_error("future trailers subscribe expects self"));
            };
            host.resource::<FutureTrailers>(future)?;
            Ok(Some(host.new_owned_result(Arc::new(Pollable(
                PollSource::Deterministic(true),
            )))?))
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]future-trailers.get",
        |_store, host, values| {
            let [future] = values else {
                return Err(host_error("future trailers get expects self"));
            };
            let future = host.resource::<FutureTrailers>(future)?;
            let mut taken = lock_result(&future.taken)?;
            if *taken {
                return Ok(Some(CanonicalValue::Option(Some(Box::new(
                    CanonicalValue::Result {
                        ok: false,
                        payload: None,
                    },
                )))));
            }
            *taken = true;
            let inner = ok(Some(CanonicalValue::Option(None)));
            Ok(Some(CanonicalValue::Option(Some(Box::new(ok(Some(
                inner,
            )))))))
        },
    );
}

fn add_response_outparam(linker: &mut ComponentLinker, interface: &str) {
    linker.define_instance_resource_func(
        interface,
        "[static]response-outparam.set",
        |_store, host, values| {
            let [
                param,
                CanonicalValue::Result {
                    ok: success,
                    payload,
                },
            ] = values
            else {
                return Err(host_error("response-outparam.set arguments are invalid"));
            };
            let param = host.resource::<ResponseOutparam>(param)?;
            let mut slot = lock_result(&param.response)?;
            if slot.is_some() {
                return Err(host_error("response-outparam was already set"));
            }
            *slot = Some(if *success {
                let Some(response) = payload.as_deref() else {
                    return Err(host_error("response-outparam success has no response"));
                };
                Ok(host.resource::<OutgoingResponseResource>(response)?)
            } else {
                Err(payload
                    .as_deref()
                    .cloned()
                    .unwrap_or_else(|| http_error("internal-error", Some("missing error"))))
            });
            Ok(None)
        },
    );
    linker.define_instance_resource_func(
        interface,
        "[method]response-outparam.send-informational",
        |_store, host, values| {
            let [param, CanonicalValue::U16(status), headers] = values else {
                return Err(host_error("send-informational arguments are invalid"));
            };
            host.resource::<ResponseOutparam>(param)?;
            host.resource::<Fields>(headers)?;
            Ok(Some(if (100..=199).contains(status) {
                http_result_err(
                    "internal-error",
                    Some("informational responses are unsupported"),
                )
            } else {
                http_result_err("HTTP-protocol-error", None)
            }))
        },
    );
}

fn outgoing_handle(
    host: &ComponentHostContext,
    values: &[CanonicalValue],
    context: &Wasi02Ctx,
) -> Result<Option<CanonicalValue>, ComponentExecutionError> {
    let [request, options] = values else {
        return Err(host_error("outgoing-handler.handle arguments are invalid"));
    };
    let request = host.resource::<OutgoingRequestResource>(request)?;
    let options = match options {
        CanonicalValue::Option(Some(value)) => Some(host.resource::<RequestOptions>(value)?),
        CanonicalValue::Option(None) => None,
        _ => return Err(host_error("outgoing-handler options are invalid")),
    };
    let result = execute_outgoing(&request, options.as_deref(), context);
    match result {
        Err(error) if matches!(error, OutgoingFailure::Immediate(_)) => {
            let OutgoingFailure::Immediate(error) = error else {
                unreachable!()
            };
            Ok(Some(CanonicalValue::Result {
                ok: false,
                payload: Some(Box::new(error)),
            }))
        }
        result => {
            let future_result = result.map_err(|error| match error {
                OutgoingFailure::Future(error) | OutgoingFailure::Immediate(error) => error,
            });
            let future = FutureIncomingResponse {
                result: Mutex::new(Some(future_result)),
            };
            Ok(Some(ok(Some(
                host.new_owned_result_payload(Arc::new(future))?,
            ))))
        }
    }
}

#[derive(Debug)]
enum OutgoingFailure {
    Immediate(CanonicalValue),
    Future(CanonicalValue),
}

#[allow(clippy::too_many_lines)]
fn execute_outgoing(
    request: &OutgoingRequestResource,
    options: Option<&RequestOptions>,
    context: &Wasi02Ctx,
) -> Result<Arc<IncomingResponseResource>, OutgoingFailure> {
    let state = lock(&request.state);
    if state.body_taken && !*lock(&state.body.finished) {
        return Err(OutgoingFailure::Immediate(http_error(
            "HTTP-request-body-size",
            None,
        )));
    }
    let scheme = state.scheme.as_deref().unwrap_or("https");
    let Some(authority) = state.authority.as_deref() else {
        return Err(OutgoingFailure::Immediate(http_error(
            "HTTP-request-URI-invalid",
            None,
        )));
    };
    let path = state.path_with_query.as_deref().unwrap_or("/");
    let target = OutgoingTarget::new(context, scheme, authority, path)
        .map_err(|case| OutgoingFailure::Immediate(http_error(case, None)))?;
    let headers = lock(&state.headers.state).entries.clone();
    if header_size(&headers) > context.max_http_header_bytes {
        return Err(OutgoingFailure::Immediate(http_error(
            "HTTP-request-header-section-size",
            None,
        )));
    }
    let body = lock(&state.body.bytes).clone();
    if u64::try_from(body.len()).unwrap_or(u64::MAX) > context.max_stream_bytes {
        return Err(OutgoingFailure::Immediate(http_error(
            "HTTP-request-body-size",
            None,
        )));
    }
    let (connect_timeout, response_timeout) =
        options.map_or((None, context.http_timeout), |options| {
            let options = lock(&options.state);
            let response_timeout = [options.first_byte, options.between_bytes]
                .into_iter()
                .flatten()
                .map(Duration::from_nanos)
                .fold(context.http_timeout, Duration::min);
            (options.connect.map(Duration::from_nanos), response_timeout)
        });
    let client = target
        .client(connect_timeout, response_timeout)
        .map_err(|error| {
            OutgoingFailure::Future(http_error("configuration-error", Some(&error.to_string())))
        })?;
    let method = reqwest::Method::from_bytes(state.method.as_bytes())
        .map_err(|_| OutgoingFailure::Immediate(http_error("HTTP-request-method-invalid", None)))?;
    let builder = target
        .request(&client, method, headers, body)
        .map_err(|case| OutgoingFailure::Immediate(http_error(case, None)))?;
    drop(state);
    let response = builder
        .send()
        .map_err(|error| OutgoingFailure::Future(transport_error(&error)))?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    if header_size(&headers) > context.max_http_header_bytes {
        return Err(OutgoingFailure::Future(http_error(
            "HTTP-response-header-section-size",
            None,
        )));
    }
    let bytes = response
        .bytes()
        .map_err(|error| OutgoingFailure::Future(transport_error(&error)))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > context.max_stream_bytes {
        return Err(OutgoingFailure::Future(http_error(
            "HTTP-response-body-size",
            None,
        )));
    }
    Ok(Arc::new(IncomingResponseResource {
        status,
        headers: Arc::new(Fields {
            state: Mutex::new(FieldsState {
                entries: headers,
                mutable: false,
            }),
        }),
        body: Arc::new(Mutex::new(Some(bytes.to_vec()))),
    }))
}

/// Invokes a standard `wasi:http/incoming-handler` export synchronously.
///
/// # Errors
///
/// Returns an execution error when the standard handler is missing, resource injection fails,
/// guest execution traps, or the guest returns without setting its response out-parameter.
pub fn handle_incoming(
    instance: &ComponentInstance,
    store: &mut Store,
    context: &Wasi02Ctx,
    request: IncomingHttpRequest,
) -> Result<OutgoingHttpResponse, ComponentExecutionError> {
    if header_size(&request.headers) > context.max_http_header_bytes {
        return Err(host_error(
            "incoming HTTP headers exceed the configured limit",
        ));
    }
    if u64::try_from(request.body.len()).unwrap_or(u64::MAX) > context.max_stream_bytes {
        return Err(host_error(
            "incoming HTTP body exceeds the configured limit",
        ));
    }
    let (handler_name, handler) = incoming_handler(instance)?;
    let headers = Arc::new(Fields {
        state: Mutex::new(FieldsState {
            entries: request.headers,
            mutable: false,
        }),
    });
    let request = Arc::new(IncomingRequestResource {
        method: request.method,
        path_with_query: request.path_with_query,
        scheme: request.scheme,
        authority: request.authority,
        headers,
        body: Arc::new(Mutex::new(Some(request.body))),
    });
    let response = Arc::new(Mutex::new(None));
    let outparam = Arc::new(ResponseOutparam {
        response: Arc::clone(&response),
    });
    let arguments = [
        handler.new_owned_argument_payload(0, request)?,
        handler.new_owned_argument_payload(1, outparam)?,
    ];
    handler.call(store, &arguments)?.finish(store)?;
    let result = lock_result(&response)?.take().ok_or_else(|| {
        host_error(&format!(
            "{handler_name} returned without setting response-outparam"
        ))
    })?;
    let response = result
        .map_err(|error| host_error(&format!("incoming handler returned HTTP error: {error:?}")))?;
    let state = lock_result(&response.state)?;
    if state.body_taken && !*lock_result(&state.body.finished)? {
        return Err(host_error("outgoing HTTP response body was not finished"));
    }
    let response = OutgoingHttpResponse {
        status: state.status,
        headers: lock_result(&state.headers.state)?.entries.clone(),
        body: lock_result(&state.body.bytes)?.clone(),
    };
    if header_size(&response.headers) > context.max_http_header_bytes {
        return Err(host_error(
            "outgoing HTTP headers exceed the configured limit",
        ));
    }
    if u64::try_from(response.body.len()).unwrap_or(u64::MAX) > context.max_stream_bytes {
        return Err(host_error(
            "outgoing HTTP body exceeds the configured limit",
        ));
    }
    Ok(response)
}

/// Invokes a standard asynchronous WASI 0.3 HTTP service export.
///
/// The request and response bodies cross the component boundary as canonical `stream<u8>`
/// endpoints; the embedding API exposes bounded byte buffers at its outer edge.
///
/// # Errors
///
/// Returns an execution error when the handler is missing, resource transfer fails, the guest
/// traps or returns an error, or configured header/body limits are exceeded.
pub fn handle_incoming_03(
    instance: &ComponentInstance,
    store: &mut Store,
    context: &Wasi02Ctx,
    request: IncomingHttpRequest,
) -> Result<OutgoingHttpResponse, ComponentExecutionError> {
    HttpFilterRequest::from(request).handle_service(instance, store, context)
}

impl HttpFilterRequest {
    /// Passes the request and its transport options to a WASI 0.3 service.
    ///
    /// # Errors
    /// Returns the same execution, resource and size-limit errors as [`handle_incoming_03`].
    pub fn handle_service(
        self,
        instance: &ComponentInstance,
        store: &mut Store,
        context: &Wasi02Ctx,
    ) -> Result<OutgoingHttpResponse, ComponentExecutionError> {
        let mut handlers = super::WASI_03_SUPPORTED_VERSIONS
            .iter()
            .filter_map(|version| {
                let name = format!("wasi:http/handler@{version}");
                instance
                    .get_instance(&name)
                    .map(|instance| (*version, name, instance))
            });
        let (version, name, selected) = handlers
            .next()
            .ok_or_else(|| host_error("component exports no supported WASI 0.3 HTTP handler"))?;
        if handlers.next().is_some() {
            return Err(host_error("ambiguous WASI 0.3 HTTP handler exports"));
        }
        let handler = selected
            .get_func("handle")
            .ok_or_else(|| host_error("component exports no WASI 0.3 handle function"))?;
        if version != "0.3.0" {
            super::contract_031::check_entrypoint(&handler, &name, "handle")?;
        }
        let request = request_resource(context, self)?;
        call_http_resource(&handler, store, request, |response| {
            read_response(&handler, response, context)
        })
    }
}

fn check_http_limits(
    context: &Wasi02Ctx,
    headers: &[(String, Vec<u8>)],
    body: &[u8],
) -> Result<(), ComponentExecutionError> {
    if header_size(headers) > context.max_http_header_bytes {
        return Err(host_error("HTTP headers exceed the configured limit"));
    }
    if u64::try_from(body.len()).unwrap_or(u64::MAX) > context.max_stream_bytes {
        return Err(host_error("HTTP body exceeds the configured limit"));
    }
    Ok(())
}

fn request_resource(
    context: &Wasi02Ctx,
    HttpFilterRequest { request, options }: HttpFilterRequest,
) -> Result<Arc<Http03Request>, ComponentExecutionError> {
    check_http_limits(context, &request.headers, &request.body)?;
    Ok(Arc::new(Http03Request {
        state: Mutex::new(Http03RequestState {
            trailers: None,
            method: request.method,
            path_with_query: request.path_with_query,
            scheme: request.scheme,
            authority: request.authority,
            headers: Arc::new(Fields {
                state: Mutex::new(FieldsState {
                    entries: request.headers,
                    mutable: false,
                }),
            }),
            body: Http03Body::Buffered(request.body),
            options: options.map(|options| {
                Arc::new(RequestOptions {
                    state: Mutex::new(RequestOptionsState {
                        connect: options.connect_timeout_ns,
                        first_byte: options.first_byte_timeout_ns,
                        between_bytes: options.between_bytes_timeout_ns,
                        mutable: false,
                    }),
                })
            }),
        }),
    }))
}

fn call_http_resource<T: Send + Sync + 'static, R>(
    handler: &ComponentFunc,
    store: &mut Store,
    payload: Arc<T>,
    read: impl FnOnce(&CanonicalValue) -> Result<R, ComponentExecutionError>,
) -> Result<R, ComponentExecutionError> {
    let argument = handler.new_owned_argument_payload(0, payload)?;
    let result = call_http_03(handler, store, argument.clone()).and_then(|value| read(&value));
    // A reexported host function or a call rejected before entry may leave
    // the input transfer unclaimed. Consume it after reading the result,
    // since a filter may return the same owned token.
    let _ = handler.resource::<T>(&argument);
    result
}

fn call_http_03(
    handler: &ComponentFunc,
    store: &mut Store,
    argument: CanonicalValue,
) -> Result<CanonicalValue, ComponentExecutionError> {
    let owned_store = std::mem::take(store);
    let executor = AsyncExecutor::default();
    let call = match handler.call_async(&executor, owned_store, vec![argument]) {
        Ok(call) => call,
        Err(error) => {
            let (returned_store, error) = error.into_parts();
            *store = returned_store;
            return Err(error);
        }
    };
    let (returned_store, result) = call.wait().into_parts();
    *store = returned_store;
    match result? {
        Some(CanonicalValue::Result {
            ok: true,
            payload: Some(value),
        }) => Ok(*value),
        Some(CanonicalValue::Result { ok: false, payload }) => {
            if let Some(CanonicalValue::Variant { case, .. }) = payload.as_deref() {
                Err(host_error(&format!("wasi:http handler returned {case}")))
            } else {
                Err(host_error("wasi:http handler returned an HTTP error"))
            }
        }
        _ => Err(host_error("wasi:http handler returned no result payload")),
    }
}

fn read_response(
    handler: &ComponentFunc,
    value: &CanonicalValue,
    context: &Wasi02Ctx,
) -> Result<OutgoingHttpResponse, ComponentExecutionError> {
    let response = handler.resource::<Http03Response>(value)?;
    let mut state = lock_result(&response.state)?;
    let body = state.body.take_bytes(context.max_stream_bytes)?;
    let response = OutgoingHttpResponse {
        status: state.status,
        headers: lock_result(&state.headers.state)?.entries.clone(),
        body,
    };
    if header_size(&response.headers) > context.max_http_header_bytes {
        return Err(host_error(
            "outgoing HTTP headers exceed the configured limit",
        ));
    }
    Ok(response)
}

fn incoming_handler(
    instance: &ComponentInstance,
) -> Result<(&str, ComponentFunc), ComponentExecutionError> {
    for &name in WASI_HTTP_INCOMING_HANDLER_EXPORTS.iter().rev() {
        if let Some(handler) = instance
            .get_instance(name)
            .and_then(|instance| instance.get_func("handle"))
        {
            return Ok((name, handler));
        }
    }
    Err(host_error(
        "component exports no wasi:http/incoming-handler",
    ))
}

fn new_outgoing_body(
    headers: &Fields,
    body_size_error: &'static str,
) -> Result<Arc<OutgoingBody>, ComponentExecutionError> {
    let content_length = lock_result(&headers.state)?
        .entries
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| std::str::from_utf8(value).ok()?.parse().ok());
    Ok(Arc::new(OutgoingBody {
        bytes: Arc::new(Mutex::new(Vec::new())),
        stream_taken: Mutex::new(false),
        finished: Mutex::new(false),
        content_length,
        body_size_error,
    }))
}

fn immutable_clone(fields: &Fields) -> Result<Arc<Fields>, ComponentExecutionError> {
    Ok(Arc::new(Fields {
        state: Mutex::new(FieldsState {
            entries: lock_result(&fields.state)?.entries.clone(),
            mutable: false,
        }),
    }))
}

fn parse_field_entries(values: &[CanonicalValue]) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    let mut entries = Vec::with_capacity(values.len());
    for value in values {
        let CanonicalValue::Tuple(pair) = value else {
            return Err("invalid-syntax");
        };
        let [CanonicalValue::String(name), CanonicalValue::List(value)] = pair.as_slice() else {
            return Err("invalid-syntax");
        };
        let bytes = value
            .iter()
            .map(|value| match value {
                CanonicalValue::U8(value) => Ok(*value),
                _ => Err("invalid-syntax"),
            })
            .collect::<Result<Vec<_>, _>>()?;
        validate_header(name, std::slice::from_ref(&bytes))?;
        entries.push((name.clone(), bytes));
    }
    Ok(entries)
}

fn validate_header(name: &str, values: &[Vec<u8>]) -> Result<(), &'static str> {
    if !valid_header_name(name)
        || values
            .iter()
            .any(|value| value.contains(&b'\r') || value.contains(&b'\n'))
    {
        return Err("invalid-syntax");
    }
    if matches!(
        name.to_ascii_lowercase().as_str(),
        "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade"
    ) {
        return Err("forbidden");
    }
    Ok(())
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn valid_method(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}
fn valid_path(value: &str) -> bool {
    value.starts_with('/') && !value.contains(['\r', '\n', ' '])
}
fn valid_scheme(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphabetic()
                || (index > 0 && (byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.')))
        })
}
fn valid_authority(value: &str) -> bool {
    !value.is_empty() && !value.contains(['/', '\\', '\r', '\n', ' '])
}

fn method_value(method: &str) -> CanonicalValue {
    let case = method.to_ascii_lowercase();
    if matches!(
        case.as_str(),
        "get" | "head" | "post" | "put" | "delete" | "connect" | "options" | "trace" | "patch"
    ) {
        CanonicalValue::Variant {
            case,
            payload: None,
        }
    } else {
        CanonicalValue::Variant {
            case: "other".into(),
            payload: Some(Box::new(CanonicalValue::String(method.into()))),
        }
    }
}

fn parse_method(value: &CanonicalValue) -> Option<String> {
    let CanonicalValue::Variant { case, payload } = value else {
        return None;
    };
    if case == "other" {
        match payload.as_deref()? {
            CanonicalValue::String(value) => Some(value.clone()),
            _ => None,
        }
    } else if payload.is_none() {
        Some(case.to_ascii_uppercase())
    } else {
        None
    }
}

fn scheme_option(value: Option<&str>) -> CanonicalValue {
    CanonicalValue::Option(value.map(|value| {
        Box::new(
            if value.eq_ignore_ascii_case("http") || value.eq_ignore_ascii_case("https") {
                CanonicalValue::Variant {
                    case: value.to_ascii_uppercase(),
                    payload: None,
                }
            } else {
                CanonicalValue::Variant {
                    case: "other".into(),
                    payload: Some(Box::new(CanonicalValue::String(value.into()))),
                }
            },
        )
    }))
}
#[allow(clippy::option_option)]
fn parse_scheme_option(value: &CanonicalValue) -> Option<Option<String>> {
    match value {
        CanonicalValue::Option(None) => Some(None),
        CanonicalValue::Option(Some(value)) => {
            let CanonicalValue::Variant { case, payload } = value.as_ref() else {
                return None;
            };
            if case == "other" {
                match payload.as_deref()? {
                    CanonicalValue::String(value) => Some(Some(value.clone())),
                    _ => None,
                }
            } else if payload.is_none() {
                Some(Some(case.to_ascii_lowercase()))
            } else {
                None
            }
        }
        _ => None,
    }
}
fn string_option(value: Option<String>) -> CanonicalValue {
    CanonicalValue::Option(value.map(|value| Box::new(CanonicalValue::String(value))))
}
#[allow(clippy::option_option)]
fn parse_string_option(value: &CanonicalValue) -> Option<Option<String>> {
    match value {
        CanonicalValue::Option(None) => Some(None),
        CanonicalValue::Option(Some(value)) => match value.as_ref() {
            CanonicalValue::String(value) => Some(Some(value.clone())),
            _ => None,
        },
        _ => None,
    }
}
#[allow(clippy::option_option)]
fn parse_u64_option(value: &CanonicalValue) -> Option<Option<u64>> {
    match value {
        CanonicalValue::Option(None) => Some(None),
        CanonicalValue::Option(Some(value)) => match value.as_ref() {
            CanonicalValue::U64(value) => Some(Some(*value)),
            _ => None,
        },
        _ => None,
    }
}

fn byte_list(bytes: &[u8]) -> CanonicalValue {
    CanonicalValue::List(bytes.iter().copied().map(CanonicalValue::U8).collect())
}
fn header_err(case: &'static str) -> CanonicalValue {
    CanonicalValue::Result {
        ok: false,
        payload: Some(Box::new(CanonicalValue::Variant {
            case: case.into(),
            payload: None,
        })),
    }
}
fn http_result_err(case: &'static str, message: Option<&str>) -> CanonicalValue {
    CanonicalValue::Result {
        ok: false,
        payload: Some(Box::new(http_error(case, message))),
    }
}
fn http_error(case: &'static str, message: Option<&str>) -> CanonicalValue {
    let payload = match case {
        "internal-error" => {
            Some(Box::new(CanonicalValue::Option(message.map(|message| {
                Box::new(CanonicalValue::String(message.into()))
            }))))
        }
        "HTTP-request-body-size" | "HTTP-response-body-size" => {
            Some(Box::new(CanonicalValue::Option(None)))
        }
        "HTTP-request-header-section-size"
        | "HTTP-request-header-size"
        | "HTTP-request-trailer-section-size"
        | "HTTP-response-header-section-size" => Some(Box::new(CanonicalValue::Option(None))),
        _ => None,
    };
    CanonicalValue::Variant {
        case: case.into(),
        payload,
    }
}
fn header_size(headers: &[(String, Vec<u8>)]) -> u64 {
    headers
        .iter()
        .map(|(name, value)| u64::try_from(name.len() + value.len()).unwrap_or(u64::MAX))
        .sum()
}

pub(super) fn build_routes(
    routes: Vec<(String, SocketAddr)>,
) -> Result<BTreeMap<String, SocketAddr>, Wasi02Error> {
    let mut targets = BTreeMap::new();
    for (authority, destination) in routes {
        let key = route_key(&authority)
            .ok_or_else(|| Wasi02Error(format!("invalid HTTP route authority {authority:?}")))?;
        if !destination.ip().is_loopback() || destination.port() == 0 {
            return Err(Wasi02Error(format!(
                "HTTP route {authority:?} requires a loopback listener"
            )));
        }
        if targets
            .insert(key, destination)
            .is_some_and(|old| old != destination)
        {
            return Err(Wasi02Error(format!(
                "conflicting HTTP routes for {authority:?}"
            )));
        }
    }
    Ok(targets)
}

/// Canonical key for a Compose service name and its guest HTTP port.
fn route_key(authority: &str) -> Option<String> {
    let (host, port) = authority.split_once(':').unwrap_or((authority, "80"));
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
    Some(format!("{}:{port}", host.to_ascii_lowercase()))
}

struct OutgoingTarget {
    url: Url,
    logical_host: Option<HeaderValue>,
}

impl OutgoingTarget {
    fn new(
        context: &Wasi02Ctx,
        scheme: &str,
        authority: &str,
        path: &str,
    ) -> Result<Self, &'static str> {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err("HTTP-request-URI-invalid");
        }
        let route = route_key(authority).and_then(|key| context.http_routes.get(&key));
        if route.is_none() && !authority_allowed(context, authority) {
            return Err("HTTP-request-denied");
        }
        if !valid_path(path) || !valid_authority(authority) || authority.contains(['@', '?', '#']) {
            return Err("HTTP-request-URI-invalid");
        }
        if let Some(destination) = route {
            // Deployment servers speak plain HTTP. Never downgrade a request for TLS.
            if !scheme.eq_ignore_ascii_case("http") {
                return Err("HTTP-request-denied");
            }
            let url = Url::parse(&format!("http://{destination}{path}"))
                .map_err(|_| "HTTP-request-URI-invalid")?;
            let logical_host =
                HeaderValue::from_str(authority).map_err(|_| "HTTP-request-URI-invalid")?;
            return Ok(Self {
                url,
                logical_host: Some(logical_host),
            });
        }
        let url = Url::parse(&format!("{scheme}://{authority}{path}"))
            .map_err(|_| "HTTP-request-URI-invalid")?;
        Ok(Self {
            url,
            logical_host: None,
        })
    }

    fn client(&self, connect: Option<Duration>, timeout: Duration) -> reqwest::Result<Client> {
        // Return 3xx to the guest so each subsequent request goes through the capability check.
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout);
        if self.logical_host.is_some() {
            builder = builder.no_proxy();
        }
        if let Some(connect) = connect {
            builder = builder.connect_timeout(connect);
        }
        builder.build()
    }

    fn request(
        self,
        client: &Client,
        method: reqwest::Method,
        headers: Vec<(String, Vec<u8>)>,
        body: Vec<u8>,
    ) -> Result<reqwest::blocking::RequestBuilder, &'static str> {
        let mut outgoing = HeaderMap::new();
        for (name, value) in headers {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| "HTTP-request-header-size")?;
            let value = HeaderValue::from_bytes(&value).map_err(|_| "HTTP-request-header-size")?;
            outgoing
                .try_append(name, value)
                .map_err(|_| "HTTP-request-header-size")?;
        }
        if let Some(host) = self.logical_host {
            outgoing
                .try_insert(HOST, host)
                .map_err(|_| "HTTP-request-header-size")?;
        }
        Ok(client
            .request(method, self.url)
            .headers(outgoing)
            .body(body))
    }
}

fn authority_allowed(context: &Wasi02Ctx, authority: &str) -> bool {
    context
        .http_allowed_authorities
        .as_ref()
        .is_some_and(|allowed| {
            allowed.is_empty()
                || allowed
                    .iter()
                    .any(|value| value.eq_ignore_ascii_case(authority))
        })
}
fn transport_error(error: &reqwest::Error) -> CanonicalValue {
    if error.is_timeout() {
        http_error("connection-timeout", None)
    } else if error.is_connect() {
        http_error("connection-refused", None)
    } else {
        http_error("HTTP-protocol-error", Some(&error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use wasmd::{ComponentLinker, Engine};

    #[test]
    fn outgoing_http_is_denied_by_default() {
        let context = Wasi02Ctx::builder().build().unwrap();
        let request = request("example.com", "/");
        assert!(matches!(
            execute_outgoing(&request, None, &context),
            Err(OutgoingFailure::Immediate(CanonicalValue::Variant { case, .. }))
                if case == "HTTP-request-denied"
        ));
    }

    #[test]
    fn outgoing_http_obeys_authority_and_body_limits() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nX-Test: yes\r\n\r\nok")
                .unwrap();
        });
        let context = Wasi02Ctx::builder()
            .allow_http_to(&authority)
            .max_stream_bytes(16)
            .build()
            .unwrap();
        let response = execute_outgoing(&request(&authority, "/hello"), None, &context).unwrap();
        assert_eq!(response.status, 201);
        assert_eq!(lock(&response.body).as_deref(), Some(b"ok".as_slice()));
        server.join().unwrap();
    }

    #[test]
    fn internal_routes_connect_only_to_the_assigned_port_and_return_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let destination = listener.local_addr().unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect = other.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut reader = std::io::BufReader::new(&stream);
            loop {
                let before = request.len();
                assert_ne!(
                    std::io::BufRead::read_until(&mut reader, b'\n', &mut request).unwrap(),
                    0
                );
                if &request[before..] == b"\r\n" {
                    break;
                }
            }
            let request = std::str::from_utf8(&request).unwrap().to_ascii_lowercase();
            assert!(request.contains(" /hello?q=1 http/1.1\r\n"));
            assert!(request.contains("\r\nhost: api:80\r\n"));
            assert!(!request.contains("spoof.invalid"));
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{redirect}/forbidden\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        let context = Wasi02Ctx::builder()
            .http_route("api", destination)
            .http_timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let request_to_api = request("API:80", "/hello?q=1");
        lock(&lock(&request_to_api.state).headers.state)
            .entries
            .push(("Host".into(), b"spoof.invalid".to_vec()));
        assert_eq!(
            execute_outgoing(&request_to_api, None, &context)
                .unwrap()
                .status,
            302
        );
        server.join().unwrap();
        other.set_nonblocking(true).unwrap();
        assert_eq!(
            other.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        for authority in ["api:81", "other", &destination.to_string()] {
            assert!(matches!(
                execute_outgoing(&request(authority, "/"), None, &context),
                Err(OutgoingFailure::Immediate(CanonicalValue::Variant { case, .. })) if case == "HTTP-request-denied"
            ));
        }
        assert!(matches!(
            OutgoingTarget::new(&context, "https", "api", "/"),
            Err("HTTP-request-denied")
        ));
        assert!(
            Wasi02Ctx::builder()
                .http_route("api", "192.0.2.1:80".parse().unwrap())
                .build()
                .is_err()
        );
        assert!(
            Wasi02Ctx::builder()
                .http_route("user@api", destination)
                .build()
                .is_err()
        );
    }

    #[test]
    fn wasi_03_client_sends_buffered_stream_bodies() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let destination = listener.local_addr().unwrap();
        let authority = "backend:8080".to_owned();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = [0_u8; 2048];
            let mut size = 0;
            // TCP may deliver the headers and body in separate reads.
            while !request[..size].ends_with(b"\r\n\r\nhello p3") {
                assert!(size < request.len(), "request exceeded test buffer");
                let received = stream.read(&mut request[size..]).unwrap();
                assert_ne!(received, 0, "connection closed before the request body");
                size += received;
            }
            assert!(
                std::str::from_utf8(&request[..size])
                    .unwrap()
                    .to_ascii_lowercase()
                    .contains("\r\nhost: backend:8080\r\n")
            );
            stream
                .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
        });
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(
                    r#"(component
                        (import "wasi:http/types@0.3.0" (instance $types
                            (export "request" (type $request (sub resource)))
                            (export "response" (type $response (sub resource)))))
                        (alias export $types "request" (type $request))
                        (alias export $types "response" (type $response))
                        (import "wasi:http/client@0.3.0" (instance $client
                            (export "send" (func async
                                (param "request" (own $request))
                                (result (result (own $response)))))))
                        (alias export $client "send" (func $send))
                        (export "send" (func $send)))"#,
                )
                .unwrap(),
            )
            .unwrap();
        let context = Arc::new(
            Wasi02Ctx::builder()
                .http_route(&authority, destination)
                .max_stream_bytes(64)
                .build()
                .unwrap(),
        );
        let mut linker = ComponentLinker::new();
        super::add_wasi_03_to_linker(&mut linker, &context, "0.3.0");
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let send = instance.get_func("send").unwrap();
        let request = Arc::new(Http03Request {
            state: Mutex::new(Http03RequestState {
                trailers: None,
                method: "POST".into(),
                path_with_query: Some("/echo".into()),
                scheme: Some("http".into()),
                authority: Some(authority),
                headers: Arc::new(Fields {
                    state: Mutex::new(FieldsState {
                        entries: Vec::new(),
                        mutable: false,
                    }),
                }),
                body: Http03Body::Buffered(b"hello p3".to_vec()),
                options: None,
            }),
        });
        let argument = send.new_owned_argument_payload(0, request).unwrap();
        let result = send
            .call(&mut store, &[argument])
            .unwrap()
            .finish(&mut store)
            .unwrap()
            .unwrap();
        let CanonicalValue::Result {
            ok: true,
            payload: Some(response),
        } = result
        else {
            panic!("WASI 0.3 client returned an error: {result:?}");
        };
        let response = send.resource::<Http03Response>(&response).unwrap();
        let state = lock(&response.state);
        assert_eq!(state.status, 201);
        assert!(matches!(&state.body, Http03Body::Buffered(body) if body == b"ok"));
        server.join().unwrap();
    }

    #[test]
    fn outgoing_http_rejects_authority_confusion_and_oversized_responses() {
        let context = Wasi02Ctx::builder()
            .allow_http_to("example.com")
            .build()
            .unwrap();
        for authority in [
            "example.com.evil.invalid",
            "user@example.com",
            "example.com:80",
        ] {
            assert!(matches!(
                execute_outgoing(&request(authority, "/"), None, &context),
                Err(OutgoingFailure::Immediate(CanonicalValue::Variant { case, .. }))
                    if case == "HTTP-request-denied"
            ));
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\n0123456789abcdefg")
                .unwrap();
        });
        let context = Wasi02Ctx::builder()
            .allow_http_to(&authority)
            .max_stream_bytes(16)
            .build()
            .unwrap();
        assert!(matches!(
            execute_outgoing(&request(&authority, "/"), None, &context),
            Err(OutgoingFailure::Future(CanonicalValue::Variant { case, .. }))
                if case == "HTTP-response-body-size"
        ));
        server.join().unwrap();
    }

    #[test]
    fn headers_reject_injection_and_hop_by_hop_fields() {
        assert_eq!(validate_header("x-test", &[b"safe".to_vec()]), Ok(()));
        assert_eq!(
            validate_header("x-test", &[b"safe\r\ninjected: yes".to_vec()]),
            Err("invalid-syntax")
        );
        assert_eq!(
            validate_header("transfer-encoding", &[b"chunked".to_vec()]),
            Err("forbidden")
        );
        assert_eq!(
            validate_header("bad header", &[b"x".to_vec()]),
            Err("invalid-syntax")
        );
    }

    #[test]
    fn incoming_handler_must_set_a_response() {
        let (engine, component, context, mut linker) = fixture(include_str!(
            "../../../examples/component/wasi02-http-no-response.wat"
        ));
        super::add_to_linker(&mut linker, &context, WASI_02_VERSION);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let error =
            handle_incoming(&instance, &mut store, &context, incoming_request()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("without setting response-outparam")
        );
    }

    #[test]
    fn incoming_handler_cancellation_interrupts_runaway_guest() {
        let (engine, component, context, mut linker) = fixture(include_str!(
            "../../../examples/component/wasi02-http-runaway.wat"
        ));
        super::add_to_linker(&mut linker, &context, WASI_02_VERSION);
        let mut store = engine.new_store();
        store.set_fuel(10_000_000);
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let cancellation = store.cancellation_handle();
        let cancel = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            cancellation.cancel();
        });
        let error =
            handle_incoming(&instance, &mut store, &context, incoming_request()).unwrap_err();
        cancel.join().unwrap();
        assert!(error.to_string().contains("cancel"));
    }

    #[test]
    fn incoming_handler_receives_resources_and_sets_a_response() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(
                    r#"(component
                        (import "wasi:http/types@0.2.12" (instance $types
                            (export "incoming-request" (type $request (sub resource)))
                            (export "response-outparam" (type $outparam (sub resource)))))
                        (alias export $types "incoming-request" (type $request))
                        (alias export $types "response-outparam" (type $outparam))
                        (import "test:handler/api" (instance $host
                            (export "handle" (func
                                (param "request" (own $request))
                                (param "response-out" (own $outparam))))))
                        (alias export $host "handle" (func $handle))
                        (instance $handler (export "handle" (func $handle)))
                        (export "wasi:http/incoming-handler@0.2.12" (instance $handler)))"#,
                )
                .unwrap(),
            )
            .unwrap();
        let context = Arc::new(Wasi02Ctx::builder().build().unwrap());
        let mut linker = ComponentLinker::new();
        super::add_to_linker(&mut linker, &context, WASI_02_VERSION);
        linker.define_instance_resource_func(
            "test:handler/api",
            "handle",
            |_store, host, values| {
                let [request, outparam] = values else {
                    return Err(host_error("test handler arguments are invalid"));
                };
                let request = host.resource::<IncomingRequestResource>(request)?;
                assert_eq!(request.method, "POST");
                let outparam = host.resource::<ResponseOutparam>(outparam)?;
                let headers = Arc::new(Fields {
                    state: Mutex::new(FieldsState {
                        entries: vec![("content-type".into(), b"text/plain".to_vec())],
                        mutable: false,
                    }),
                });
                let body = Arc::new(OutgoingBody {
                    bytes: Arc::new(Mutex::new(b"handled".to_vec())),
                    stream_taken: Mutex::new(false),
                    finished: Mutex::new(true),
                    content_length: None,
                    body_size_error: "HTTP-response-body-size",
                });
                *lock_result(&outparam.response)? = Some(Ok(Arc::new(OutgoingResponseResource {
                    state: Mutex::new(OutgoingResponseState {
                        status: 202,
                        headers,
                        body,
                        body_taken: true,
                    }),
                })));
                Ok(None)
            },
        );
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let response = handle_incoming(
            &instance,
            &mut store,
            &context,
            IncomingHttpRequest {
                method: "POST".into(),
                path_with_query: Some("/items?one=1".into()),
                scheme: Some("http".into()),
                authority: Some("localhost".into()),
                headers: Vec::new(),
                body: b"input".to_vec(),
            },
        )
        .unwrap();
        assert_eq!(response.status, 202);
        assert_eq!(response.body, b"handled");

        let limited = Wasi02Ctx::builder()
            .max_http_header_bytes(1)
            .build()
            .unwrap();
        let error = handle_incoming(
            &instance,
            &mut store,
            &limited,
            IncomingHttpRequest {
                method: "GET".into(),
                path_with_query: Some("/".into()),
                scheme: Some("http".into()),
                authority: Some("localhost".into()),
                headers: vec![("x-test".into(), b"value".to_vec())],
                body: Vec::new(),
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("headers exceed"));
    }

    #[test]
    fn wasi_03_handler_receives_and_returns_stream_backed_bodies() {
        handler_roundtrip("0.3.0");
    }

    #[test]
    fn stable_handlers_receive_and_return_stream_backed_bodies() {
        for version in ["0.3.1", "0.3.2", "0.3.3"] {
            handler_roundtrip(version);
        }
    }

    fn handler_roundtrip(version: &str) {
        let engine = Engine::default();
        let mut source = r#"(component
                        (type $body (stream u8))
                        (import "wasi:http/types@0.3.0" (instance $types
                            (export "request" (type $request (sub resource)))
                            (export "response" (type $response (sub resource)))))
                        (alias export $types "request" (type $request))
                        (alias export $types "response" (type $response))
                        (import "test:handler/api" (instance $host
                            (export "handle" (func async
                                (param "request" (own $request))
                                (result (result (own $response)))))))
                        (alias export $host "handle" (func $handle))
                        (instance $handler (export "handle" (func $handle)))
                        (export "wasi:http/handler@0.3.0" (instance $handler)))"#
            .replace("@0.3.0", &format!("@{version}"));
        if version != "0.3.0" {
            source = source.replacen("(instance $types", &format!("(instance $types {}", super::super::contract_031::error_declarations("http", version)), 1)
                .replace("(import \"test:handler/api\"", "(alias export $types \"error-code\" (type $error)) (import \"test:handler/api\"")
                .replace("(result (result (own $response)))", "(result (result (own $response) (error $error)))");
        }
        let component = engine
            .compile_component(wasmd_text::encode(&source).unwrap())
            .unwrap();
        let context = Arc::new(Wasi02Ctx::builder().max_stream_bytes(64).build().unwrap());
        let mut linker = ComponentLinker::new();
        super::super::add_wasi_03_to_linker(&mut linker, &context);
        linker.define_instance_resource_func(
            "test:handler/api",
            "handle",
            |_store, host, values| {
                let [request] = values else {
                    return Err(host_error("test handler expects one request"));
                };
                let request = host.resource::<Http03Request>(request)?;
                let body = lock_result(&request.state)?.body.take_bytes(64)?;
                let response = host.new_owned_result_payload(Arc::new(Http03Response {
                    state: Mutex::new(Http03ResponseState {
                        trailers: None,
                        status: 202,
                        headers: Arc::new(Fields {
                            state: Mutex::new(FieldsState {
                                entries: vec![("content-type".into(), b"text/plain".to_vec())],
                                mutable: false,
                            }),
                        }),
                        body: Http03Body::Buffered(body),
                    }),
                }))?;
                Ok(Some(ok(Some(response))))
            },
        );
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        let response = handle_incoming_03(
            &instance,
            &mut store,
            &context,
            IncomingHttpRequest {
                method: "POST".into(),
                path_with_query: Some("/echo".into()),
                scheme: Some("http".into()),
                authority: Some("localhost".into()),
                headers: Vec::new(),
                body: b"hello p3".to_vec(),
            },
        )
        .unwrap();
        assert_eq!(response.status, 202);
        assert_eq!(response.body, b"hello p3");
    }

    fn request(authority: &str, path: &str) -> OutgoingRequestResource {
        let headers = Arc::new(Fields {
            state: Mutex::new(FieldsState {
                entries: Vec::new(),
                mutable: false,
            }),
        });
        OutgoingRequestResource {
            state: Mutex::new(OutgoingRequestState {
                method: "GET".into(),
                path_with_query: Some(path.into()),
                scheme: Some("http".into()),
                authority: Some(authority.into()),
                headers: Arc::clone(&headers),
                body: new_outgoing_body(&headers, "HTTP-request-body-size").unwrap(),
                body_taken: false,
            }),
        }
    }

    fn fixture(source: &str) -> (Engine, wasmd::Component, Arc<Wasi02Ctx>, ComponentLinker) {
        let engine = Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode(source).unwrap())
            .unwrap();
        (
            engine,
            component,
            Arc::new(Wasi02Ctx::builder().build().unwrap()),
            ComponentLinker::new(),
        )
    }

    fn incoming_request() -> IncomingHttpRequest {
        IncomingHttpRequest {
            method: "GET".into(),
            path_with_query: Some("/".into()),
            scheme: Some("http".into()),
            authority: Some("localhost".into()),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}
