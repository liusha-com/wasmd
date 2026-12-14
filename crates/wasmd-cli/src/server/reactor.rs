//! Core and component HTTP reactors use one owned instance per worker. The transport holds
//! guest-visible request data only while the handler is on the stack.
pub(super) mod scheduler;

use super::{
    CliError, Engine, GuestResponseData, Lifecycle, RequestStore, RequestTimer, ServeOptions,
    WasiCtx, guest_error, header_bytes, link_error,
};
use crate::sdk;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use wasmd::{
    Caller, Extern, Func, FunctionType, Instance, Linker, Memory, Module, NumberType, Trap, Value,
    ValueType, add_wasi_to_linker_async,
};
use wasmd::{
    CanonicalValue, Component, ComponentInstance, ComponentLinker, ComponentPrimitiveType,
    ComponentValueType, Store,
};
use wasmd_wasi_02::Wasi02Ctx;

pub(super) const HANDLE: &str = "wasmd_http_handle";
pub(super) const POLL: &str = "wasmd_http_poll";

pub(super) fn valid_poll(module: &Module) -> bool {
    super::entrypoint_type(module, POLL)
        .is_some_and(|ty| ty.parameters == [I32, I32] && ty.results == [I32])
}

const NAMESPACE: &str = "wasmd_http_v1";
const I32: ValueType = ValueType::Number(NumberType::I32);

#[derive(Default)]
pub(super) struct Worker {
    id: usize,
    live: Option<Session>,
    starts: u64,
    reused: u64,
    discarded: u64,
}

pub(super) enum Artifact {
    Core(Module),
    Component(Box<Component>),
}

enum Guest {
    Core(Instance),
    Component(ComponentInstance, Arc<Wasi02Ctx>),
}

impl Guest {
    fn invoke(&self, store: &mut Store, name: &str, args: &[Value]) -> Result<Vec<Value>, Trap> {
        let guest = match self {
            Self::Core(guest) => return guest.invoke(store, name, args),
            Self::Component(guest, _) => guest,
        };
        let (export, arguments) = match (name, args) {
            (HANDLE, []) => (sdk::HANDLE, vec![]),
            (POLL, [Value::I32(id), Value::I32(op)]) => (
                sdk::POLL,
                vec![
                    CanonicalValue::S32(id.cast_signed()),
                    CanonicalValue::S32(op.cast_signed()),
                ],
            ),
            _ => return Err(invalid_exchange()),
        };
        match guest
            .invoke(store, export, &arguments)
            .map_err(|err| Trap::Host(err.to_string()))?
        {
            Some(CanonicalValue::S32(code)) => Ok(vec![Value::I32(code.cast_unsigned())]),
            None => Ok(vec![]),
            _ => Err(invalid_exchange()),
        }
    }
}

struct Session {
    store: RequestStore,
    instance: Guest,
    context: Arc<WasiCtx>,
    exchange: Exchange,
}

type Exchange = Arc<Mutex<Option<Request>>>;

struct Request {
    head: Vec<u8>,
    body: Vec<u8>,
    response: Option<GuestResponseData>,
    ready: Option<std::task::Waker>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseHead {
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

impl Worker {
    pub(super) fn new(id: usize) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }

    pub(super) fn metrics(&self) -> serde_json::Value {
        serde_json::json!({
            "worker": self.id, "starts": self.starts, "reused": self.reused,
            "discarded": self.discarded,
        })
    }

    pub(super) fn handle(
        &mut self,
        engine: &Engine,
        module: &Artifact,
        options: &ServeOptions,
        head: Vec<u8>,
        body: Vec<u8>,
    ) -> Result<GuestResponseData, CliError> {
        // Take ownership before entry. Only a fully completed request can
        // return a session to this worker, including on an early error.
        let (mut session, timer) = if let Some(mut session) = self.live.take() {
            self.reused += 1;
            session.store.set_fuel(options.fuel);
            let timer = RequestTimer::start(&session.store, options.timeout_ms)?;
            (session, timer)
        } else {
            self.starts += 1;
            Session::start(engine, module, options, None)?
        };
        let result = session.call(Request {
            head,
            body,
            response: None,
            ready: None,
        });
        // Disarm the timer before returning a live store to the worker. A
        // racing cancellation must never be observed by the next request.
        drop(timer);
        let result = result.and_then(|response| {
            session.store.check_interrupt()?;
            Ok(response)
        });
        match result {
            Ok(response) => {
                if options.lifecycle == Lifecycle::Persistent {
                    session.clear_output();
                    self.live = Some(session);
                }
                Ok(response)
            }
            Err(error) => {
                self.discarded += 1;
                Err(guest_error(&error, &session.stderr()))
            }
        }
    }
}

impl Session {
    fn clear_output(&self) {
        match &self.instance {
            Guest::Core(_) => self.context.clear_output(),
            Guest::Component(_, context) => context.clear_output(),
        }
    }

    fn stderr(&self) -> Vec<u8> {
        match &self.instance {
            Guest::Core(_) => self.context.stderr(),
            Guest::Component(_, context) => context.stderr_bytes().unwrap_or_default(),
        }
    }

    fn start(
        engine: &Engine,
        module: &Artifact,
        options: &ServeOptions,
        deadline: Option<std::time::Instant>,
    ) -> Result<(Self, RequestTimer), CliError> {
        let mut store = options.new_store(engine);
        store.set_fuel(options.fuel);
        let timer = if let Some(deadline) = deadline {
            RequestTimer::until(&store, deadline)?
        } else {
            RequestTimer::start(&store, options.timeout_ms)?
        };
        let exchange = Exchange::default();
        let (context, instance) = match module {
            Artifact::Core(module) => {
                let context = options.core_context(None)?;
                let linker = linker(&context, &exchange, options);
                let instance = store
                    .with_async_support(|s| engine.instantiate(module, &linker, s))
                    .map_err(|e| link_error(&store, &e))?;
                if instance.export("_initialize").is_some() {
                    store
                        .with_async_support(|s| instance.invoke(s, "_initialize", &[]))
                        .map_err(|e| guest_error(&e, &context.stderr()))?;
                }
                (context, Guest::Core(instance))
            }
            Artifact::Component(component) => {
                let context = sdk::network_context(&options.network)?;
                let core = linker(&context, &exchange, options);
                let wasi = options.component_context(sdk::uses_network(component))?;
                let mut imports = ComponentLinker::new();
                wasmd_wasi_02::add_to_linker(&mut imports, &wasi);
                sdk::link_http(&mut imports, &core);
                sdk::link_network(&mut imports, &core);
                let instance = store
                    .with_async_support(|s| engine.instantiate_component(component, &imports, s))
                    .map_err(|e| link_error(&store, &e))?;
                check_component_handler(component, &instance)?;
                (context, Guest::Component(instance, wasi))
            }
        };
        Ok((
            Self {
                store,
                instance,
                context,
                exchange,
            },
            timer,
        ))
    }

    fn call(&mut self, request: Request) -> Result<GuestResponseData, Trap> {
        *self.exchange.lock().map_err(|_| invalid_exchange())? = Some(request);
        let result = self
            .store
            .with_async_support(|s| self.instance.invoke(s, HANDLE, &[]));
        let request = self.exchange.lock().map_err(|_| invalid_exchange())?.take();
        result?;
        request
            .and_then(|r| r.response)
            .ok_or_else(|| Trap::Host("HTTP handler did not respond".into()))
    }
}

fn check_component_handler(
    component: &Component,
    instance: &ComponentInstance,
) -> Result<(), CliError> {
    let name =
        sdk::handler(component).ok_or_else(|| CliError::usage("missing SDK HTTP handler"))?;
    let function = instance
        .get_func(name)
        .ok_or_else(|| CliError::usage("missing SDK HTTP function"))?;
    let ty = function.function_type();
    let s32_type = ComponentValueType::Primitive(ComponentPrimitiveType::S32);
    let valid = if name == sdk::POLL {
        ty.params.len() == 2
            && ty.params.iter().all(|(_, ty)| *ty == s32_type)
            && ty.result == Some(s32_type)
    } else {
        ty.params.is_empty() && ty.result.is_none()
    };
    if !valid || ty.async_ {
        return Err(CliError::usage(format!(
            "invalid Wasmd SDK handler signature for {name}"
        )));
    }
    Ok(())
}

pub(super) fn check_imports(
    engine: &Engine,
    module: &Artifact,
    options: &ServeOptions,
) -> Result<(), CliError> {
    let Artifact::Core(module) = module else {
        // Check imports and the lifted handler signature before reporting readiness.
        Session::start(engine, module, options, None)?;
        return Ok(());
    };
    let context = options.core_context(None)?;
    let linker = linker(&context, &Exchange::default(), options);
    engine
        .preinstantiate(module, &linker)
        .map_err(|e| CliError::input(e.to_string()))?;
    Ok(())
}

fn invalid_exchange() -> Trap {
    Trap::Host("HTTP imports require an active request".into())
}

fn linker(context: &Arc<WasiCtx>, exchange: &Exchange, options: &ServeOptions) -> Linker {
    let mut linker = Linker::new();
    add_wasi_to_linker_async(&mut linker, context);
    let max_body = options.max_body_bytes;
    let max_headers = options.max_header_bytes;
    for (name, count) in [("request_head", 2), ("request_body", 2), ("respond", 4)] {
        let exchange = Arc::clone(exchange);
        let signature = FunctionType {
            parameters: vec![I32; count],
            results: vec![I32],
        };
        let function = Func::host_with_caller(signature, move |caller: &Caller, args| {
            let memory = caller.memory(0).ok_or(Trap::MemoryOutOfBounds)?;
            let mut slot = exchange.lock().map_err(|_| invalid_exchange())?;
            let request = slot.as_mut().ok_or_else(invalid_exchange)?;
            let status = match args {
                [Value::I32(pointer), Value::I32(capacity)] => {
                    let bytes = if name == "request_head" {
                        &request.head
                    } else {
                        &request.body
                    };
                    if bytes.len() > i32::MAX as usize {
                        return Err(Trap::Host("HTTP input exceeds the ABI length limit".into()));
                    }
                    if bytes.len() <= *capacity as usize {
                        memory.write(*pointer as usize, bytes)?;
                    }
                    u32::try_from(bytes.len()).map_err(|_| Trap::MemoryOutOfBounds)?
                }
                [
                    Value::I32(head),
                    Value::I32(len),
                    Value::I32(body),
                    Value::I32(size),
                ] => {
                    if request.response.is_some() {
                        return Err(Trap::Host("HTTP handler responded twice".into()));
                    }
                    // Bound the serialized envelope before parsing, allowing
                    // for JSON quoting and the fixed status/headers fields.
                    let limit = max_headers.saturating_mul(6).saturating_add(1024);
                    let bytes = read(&memory, *head, *len, limit)?;
                    let mut response = response_head(&bytes, max_headers)?;
                    response.body = read(&memory, *body, *size, max_body)?;
                    request.response = Some(response);
                    0
                }
                _ => return Err(invalid_exchange()),
            };
            Ok(vec![Value::I32(status)])
        });
        linker.define(NAMESPACE, name, Extern::Function(function));
    }
    scheduler::link_readiness(&mut linker, context, exchange);
    linker
}

fn read(memory: &Memory, pointer: u32, size: u32, limit: u64) -> Result<Vec<u8>, Trap> {
    if u64::from(size) > limit {
        return Err(Trap::Host("HTTP response exceeds configured limits".into()));
    }
    let end = (pointer as usize)
        .checked_add(size as usize)
        .ok_or(Trap::MemoryOutOfBounds)?;
    memory.read(end, &mut [])?;
    let mut bytes = vec![0; size as usize];
    memory.read(pointer as usize, &mut bytes)?;
    Ok(bytes)
}

fn response_head(bytes: &[u8], limit: u64) -> Result<GuestResponseData, Trap> {
    let invalid = || Trap::Host("invalid HTTP response metadata".into());
    let head: ResponseHead = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !(200..=599).contains(&head.status) {
        return Err(invalid());
    }
    let mut headers = Vec::with_capacity(head.headers.len());
    for (name, value) in head.headers {
        let name =
            reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
        if matches!(
            name.as_str(),
            "connection"
                | "content-length"
                | "transfer-encoding"
                | "upgrade"
                | "trailer"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
        ) || !value.is_ascii()
        {
            return Err(invalid());
        }
        reqwest::header::HeaderValue::from_bytes(value.as_bytes()).map_err(|_| invalid())?;
        headers.push((name.to_string(), value.into_bytes()));
    }
    if header_bytes(&headers) > limit {
        return Err(Trap::Host("HTTP response headers are too large".into()));
    }
    Ok(GuestResponseData {
        status: head.status,
        headers,
        body: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::response_head;

    #[test]
    fn response_metadata_respects_http_and_host_limits() {
        for invalid in [
            r#"{"status":101}"#,
            r#"{"status":600}"#,
            r#"{"status":200,"body_file":"file"}"#,
            r#"{"status":200,"headers":{"Content-Length":"3"}}"#,
            r#"{"status":200,"headers":{"transfer-encoding":"chunked"}}"#,
            r#"{"status":200,"headers":{"x-test":"ok\r\nx-extra: value"}}"#,
            r#"{"status":200,"headers":{"invalid key":"value"}}"#,
        ] {
            assert!(
                response_head(invalid.as_bytes(), 1024).is_err(),
                "{invalid}"
            );
        }
        let valid = br#"{"status":201,"headers":{"X-Test":"ok"}}"#;
        assert!(response_head(valid, 7).is_err());
        assert_eq!(response_head(valid, 8).unwrap().status, 201);
    }
}
