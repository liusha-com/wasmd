//! Both listeners read HTTP bodies asynchronously before scheduling guest work.
use super::{
    CliError, Engine, GuestResponseData, ServeOptions, ServiceArtifact, announce, dispatch,
    guest_head, ingress_limit_response, reactor::scheduler, request_error,
};
use futures_util::stream::{FuturesUnordered, StreamExt as _};
use http_body_util::{BodyExt as _, Full};
use hyper::{
    Request, Response,
    body::{Body as _, Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    runtime::Builder,
    sync::{mpsc, oneshot, watch},
};

pub(super) struct Job {
    pub head: Vec<u8>,
    pub body: Vec<u8>,
    pub reply: oneshot::Sender<GuestResponseData>,
    pub queued: Instant,
}

enum Handler<'a> {
    Cooperative(mpsc::UnboundedSender<Job>),
    Blocking(&'a dispatch::Submit<'a>),
}

struct Ingress<'a> {
    handler: Handler<'a>,
    options: &'a ServeOptions,
    stopping: watch::Receiver<bool>,
}

pub(super) fn serve(
    engine: &Engine,
    artifact: &ServiceArtifact,
    options: &ServeOptions,
    detached: bool,
    listeners: super::Listeners,
) -> Result<(), CliError> {
    let transport_error =
        |error: io::Error| CliError::input(format!("cannot start async HTTP service: {error}"));
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(transport_error)?;
    let register = |socket: std::net::TcpListener| {
        socket.set_nonblocking(true).map_err(transport_error)?;
        let _guard = runtime.enter();
        TcpListener::from_std(socket).map_err(transport_error)
    };
    let public = register(listeners.public)?;
    let private = listeners.private.map(register).transpose()?;
    let address = public.local_addr().map_err(transport_error)?;
    let internal = private
        .as_ref()
        .map_or(Ok(address), TcpListener::local_addr)
        .map_err(transport_error)?;
    let (stop, stopping) = watch::channel(false);
    let shutdown = Arc::new(move || {
        stop.send_replace(true);
    });
    let serve = |handler: Handler<'_>| {
        let ingress = Ingress {
            handler,
            options,
            stopping: stopping.clone(),
        };
        // Retain the stop signal even if foreground tracking is unavailable.
        let _instance = announce(options, detached, address, internal, Some(shutdown.clone()))?;
        runtime.block_on(async {
            let primary = listen(public, &ingress);
            if let Some(private) = private {
                tokio::try_join!(primary, listen(private, &ingress))?;
            } else {
                primary.await?;
            }
            Ok(())
        })
    };
    let ServiceArtifact::AsyncReactor(module) = artifact else {
        return dispatch::with_workers(engine, artifact, options, |submit| {
            serve(Handler::Blocking(submit))
        });
    };

    // A cooperative guest shares one instance and client pool across requests.
    // Dropping the last sender after HTTP shutdown lets the scheduler drain.
    let (sender, receiver) = mpsc::unbounded_channel();
    let executor = Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(transport_error)?;
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("wasmd-http".into())
            .spawn_scoped(scope, move || {
                executor.block_on(scheduler::run(engine, module, options, receiver));
            })
            .map_err(transport_error)?;
        serve(Handler::Cooperative(sender))
    })
}

async fn listen(listener: TcpListener, ingress: &Ingress<'_>) -> Result<(), CliError> {
    let mut stopping = ingress.stopping.clone();
    let mut connections = FuturesUnordered::new();
    loop {
        tokio::select! {
            _ = stopping.changed() => break,
            Some(()) = connections.next(), if !connections.is_empty() => {}
            result = listener.accept() => {
                let (stream, _) = match result {
                    Ok(accepted) => accepted,
                    Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => continue,
                    Err(e) => return Err(CliError::input(format!("HTTP accept failed: {e}"))),
                };
                let mut stopping = stopping.clone();
                connections.push(async move {
                    let _ = stream.set_nodelay(true);
                    let service = service_fn(|request| async move {
                        Ok::<_, Infallible>(ingress.respond(request).await)
                    });
                    let connection = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(30))
                        .serve_connection(TokioIo::new(stream), service);
                    tokio::pin!(connection);
                    tokio::select! {
                        _ = &mut connection => {}
                        _ = stopping.changed() => {
                            connection.as_mut().graceful_shutdown();
                            let _ = connection.await;
                        }
                    }
                });
            }
        }
    }
    drop(listener);
    while connections.next().await.is_some() {}
    Ok(())
}

impl Ingress<'_> {
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let response = self
            .dispatch(request)
            .await
            .unwrap_or_else(|e| request_error(&e));
        let mut builder = Response::builder().status(response.status);
        for (key, value) in response.headers {
            // The host owns HTTP framing and connection state.
            if !matches!(
                key.to_ascii_lowercase().as_str(),
                "connection" | "content-length" | "transfer-encoding" | "trailer" | "upgrade"
            ) {
                builder = builder.header(key, value);
            }
        }
        builder.body(Full::from(response.body)).unwrap_or_else(|_| {
            let mut error = Response::new(Full::default());
            *error.status_mut() = hyper::StatusCode::INTERNAL_SERVER_ERROR;
            error
        })
    }

    async fn dispatch(&self, request: Request<Incoming>) -> Result<GuestResponseData, CliError> {
        let started = Instant::now();
        let request = self.receive(request).await;
        let (reply, response) = oneshot::channel();
        match &self.handler {
            Handler::Blocking(submit) => {
                // Include rejected uploads in lifecycle metrics without
                // calling the guest or discarding its persistent state.
                if let Err(message) = submit(dispatch::Job {
                    request,
                    reply,
                    started,
                }) {
                    return Ok(busy(message));
                }
            }
            Handler::Cooperative(sender) => {
                let (parts, body) = match request {
                    Ok(request) => request.into_parts(),
                    Err(response) => return Ok(response),
                };
                sender
                    .send(Job {
                        head: guest_head(&parts, false)?,
                        body,
                        reply,
                        queued: Instant::now(),
                    })
                    .map_err(|_| CliError::input("HTTP scheduler stopped"))?;
            }
        }
        response
            .await
            .map_err(|_| CliError::input("HTTP scheduler stopped"))
    }

    async fn receive(
        &self,
        request: Request<Incoming>,
    ) -> Result<Request<Vec<u8>>, GuestResponseData> {
        let (parts, mut incoming) = request.into_parts();
        let header_size = parts.headers.iter().fold(0_u64, |n, (key, value)| {
            n.saturating_add((key.as_str().len() + value.len()) as u64)
        });
        let advertised = usize::try_from(incoming.size_hint().lower()).unwrap_or(usize::MAX);
        if let Some(error) = ingress_limit_response(advertised, header_size, self.options) {
            return Err(error);
        }
        let mut body = Vec::new();
        if !incoming.is_end_stream() {
            let mut stopping = self.stopping.clone();
            let read = async {
                loop {
                    let Ok(frame) =
                        tokio::time::timeout(Duration::from_secs(30), incoming.frame()).await
                    else {
                        return Err(GuestResponseData {
                            status: 408,
                            headers: Vec::new(),
                            body: Vec::new(),
                        });
                    };
                    let Some(frame) = frame else { break };
                    let frame = frame.map_err(|error| {
                        request_error(&CliError::input(format!("cannot read HTTP body: {error}")))
                    })?;
                    if let Ok(data) = frame.into_data() {
                        let len = body.len().saturating_add(data.len());
                        if let Some(error) = ingress_limit_response(len, header_size, self.options)
                        {
                            return Err(error);
                        }
                        body.extend_from_slice(&data);
                    }
                }
                Ok(())
            };
            tokio::select! {
                result = read => result?,
                _ = stopping.changed() => return Err(request_error(&CliError::input("service stopped during HTTP upload"))),
            }
        }
        Ok(Request::from_parts(parts, body))
    }
}

fn busy(message: &str) -> GuestResponseData {
    GuestResponseData {
        status: 503,
        headers: vec![("content-type".into(), b"application/json".to_vec())],
        body: serde_json::json!({"error":{"code":"WASMD_SERVE_BUSY","message":message}})
            .to_string()
            .into_bytes(),
    }
}
