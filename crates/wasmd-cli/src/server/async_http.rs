//! HTTP/1 ingress and egress for cooperative Core reactors. A slow client never
//! owns an interpreter thread. Only complete, size-checked bodies enter the FIFO.
use super::reactor::Artifact;
use super::{
    CliError, Engine, GuestRequest, GuestResponseData, ServeOptions, announce,
    ingress_limit_response, reactor::scheduler, request_error,
};
use http_body_util::{BodyExt as _, Full};
use hyper::{
    Request, Response,
    body::{Body as _, Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    collections::VecDeque,
    convert::Infallible,
    io,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    runtime::Builder,
    sync::{Semaphore, oneshot, watch},
    task::JoinSet,
};

pub(super) struct Job {
    pub head: Vec<u8>,
    pub body: Vec<u8>,
    pub reply: oneshot::Sender<GuestResponseData>,
    pub queued: Instant,
}

// Each queued item supplies exactly one permit. No worker holds the queue
// lock while waiting for a request or polling a guest future.
pub(super) struct Inbox {
    jobs: Mutex<VecDeque<Job>>,
    available: Semaphore,
}

impl Inbox {
    pub(super) async fn recv(&self) -> Option<Job> {
        self.available.acquire().await.ok()?.forget();
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    fn enqueue(&self, job: Job, capacity: Option<usize>) -> bool {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        // Reuse a cancelled slot, including its outstanding semaphore permit.
        // Keep FIFO order among live requests.
        if capacity.is_some_and(|limit| jobs.len() >= limit) {
            let Some(index) = jobs.iter().position(|pending| pending.reply.is_closed()) else {
                return false;
            };
            jobs.remove(index);
            jobs.push_back(job);
            return true;
        }
        jobs.push_back(job);
        drop(jobs);
        self.available.add_permits(1);
        true
    }
}

struct Ingress {
    inbox: Arc<Inbox>,
    options: Arc<ServeOptions>,
    readers: Semaphore,
    stopping: watch::Receiver<bool>,
}

impl Drop for Ingress {
    fn drop(&mut self) {
        // The last listener/connection has drained, or startup failed.
        self.inbox.available.close();
    }
}

pub(super) fn serve(
    engine: &Engine,
    module: &Artifact,
    options: ServeOptions,
    detached: bool,
    listeners: super::Listeners,
) -> Result<(), CliError> {
    let transport_error =
        |error: io::Error| CliError::input(format!("cannot start async HTTP service: {error}"));
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(transport_error)?;
    let options = Arc::new(options);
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
    std::thread::scope(|scope| {
        let ingress = Arc::new(Ingress {
            inbox: Arc::new(Inbox {
                jobs: Mutex::new(VecDeque::new()),
                available: Semaphore::new(0),
            }),
            options: options.clone(),
            readers: Semaphore::new(options.queue_capacity.unwrap_or(64).min(64)),
            stopping: stopping.clone(),
        });
        for id in 0..options.workers.unwrap_or(1) {
            let receiver = ingress.inbox.clone();
            let options = options.clone();
            let executor = Builder::new_current_thread()
                .enable_time()
                .build()
                .map_err(transport_error)?;
            std::thread::Builder::new()
                .name(format!("wasmd-http-{id}"))
                .spawn_scoped(scope, move || {
                    executor.block_on(scheduler::run(id, engine, module, &options, receiver));
                })
                .map_err(transport_error)?;
        }
        // Tracking a foreground service is best-effort. Keep the signal alive
        // even if the instance registry could not save the callback.
        let _instance = announce(
            &options,
            detached,
            address,
            internal,
            Some(shutdown.clone()),
        )?;
        let result = runtime.block_on(async move {
            let primary = listen(public, ingress.clone(), stopping.clone());
            if let Some(private) = private {
                tokio::try_join!(primary, listen(private, ingress, stopping))?;
            } else {
                primary.await?;
            }
            Ok(())
        });
        // On an accept error, drop any aborted connection tasks before joining.
        drop(runtime);
        result
    })
}

async fn listen(
    listener: TcpListener,
    ingress: Arc<Ingress>,
    mut stopping: watch::Receiver<bool>,
) -> Result<(), CliError> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = stopping.changed() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            result = listener.accept() => {
                let (stream, _) = match result {
                    Ok(accepted) => accepted,
                    Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => continue,
                    Err(e) => return Err(CliError::input(format!("HTTP accept failed: {e}"))),
                };
                let ingress = ingress.clone();
                let mut stopping = stopping.clone();
                connections.spawn(async move {
                    let _ = stream.set_nodelay(true);
                    let service = service_fn(move |request| {
                        let ingress = ingress.clone();
                        async move { Ok::<_, Infallible>(ingress.respond(request).await) }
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
    while connections.join_next().await.is_some() {}
    Ok(())
}

impl Ingress {
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let response = self
            .dispatch(request)
            .await
            .unwrap_or_else(|e| request_error(&e));
        let mut builder = Response::builder().status(response.status);
        for (key, value) in response.headers {
            builder = builder.header(key, value);
        }
        builder
            .body(Full::from(response.body))
            .expect("validated HTTP response")
    }

    async fn dispatch(&self, request: Request<Incoming>) -> Result<GuestResponseData, CliError> {
        let (parts, mut incoming) = request.into_parts();
        let header_size = parts.headers.iter().fold(0_u64, |n, (key, value)| {
            n.saturating_add((key.as_str().len() + value.len()) as u64)
        });
        let advertised = usize::try_from(incoming.size_hint().lower()).unwrap_or(usize::MAX);
        if let Some(error) = ingress_limit_response(advertised, header_size, &self.options) {
            return Ok(error);
        }
        let mut body = Vec::new();
        if !incoming.is_end_stream() {
            // Apply TCP backpressure before buffering uploads. Header-only
            // requests can still reach the guest while a client is uploading.
            let mut stopping = self.stopping.clone();
            let read = async {
                let _reader = self
                    .readers
                    .acquire()
                    .await
                    .expect("read semaphore stays open");
                loop {
                    let Ok(frame) =
                        tokio::time::timeout(Duration::from_secs(30), incoming.frame()).await
                    else {
                        return Ok(Some(GuestResponseData {
                            status: 408,
                            headers: Vec::new(),
                            body: Vec::new(),
                        }));
                    };
                    let Some(frame) = frame else { break };
                    let frame = frame.map_err(|error| {
                        CliError::input(format!("cannot read HTTP body: {error}"))
                    })?;
                    if let Ok(data) = frame.into_data() {
                        let len = body.len().saturating_add(data.len());
                        if let Some(error) = ingress_limit_response(len, header_size, &self.options)
                        {
                            return Ok::<_, CliError>(Some(error));
                        }
                        body.extend_from_slice(&data);
                    }
                }
                Ok(None)
            };
            tokio::select! {
                result = read => if let Some(error) = result? { return Ok(error); },
                _ = stopping.changed() => return Err(CliError::input("service stopped during HTTP upload")),
            }
        }
        let envelope = GuestRequest {
            method: parts.method.to_string(),
            path: parts.uri.path().to_owned(),
            query: parts.uri.query().unwrap_or_default().to_owned(),
            headers: parts
                .headers
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string(),
                        String::from_utf8_lossy(value.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            body_file: None,
        };
        let head = serde_json::to_vec(&envelope)
            .map_err(|error| CliError::input(format!("cannot encode request: {error}")))?;
        let (reply, response) = oneshot::channel();
        let job = Job {
            head,
            body,
            reply,
            queued: Instant::now(),
        };
        if !self.inbox.enqueue(job, self.options.queue_capacity) {
            return Ok(GuestResponseData {
                status: 503,
                headers: vec![("content-type".into(), b"application/json".to_vec())],
                body: br#"{"error":{"code":"WASMD_SERVE_BUSY","message":"request queue is full"}}"#
                    .to_vec(),
            });
        }
        response
            .await
            .map_err(|_| CliError::input("HTTP scheduler stopped"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queue_reclaims_abandoned_slot_without_duplicating_its_permit() {
        let queue = Inbox {
            jobs: Mutex::new(VecDeque::new()),
            available: Semaphore::new(0),
        };
        let submit = |value| {
            let (reply, response) = oneshot::channel();
            let job = Job {
                head: vec![value],
                body: vec![],
                reply,
                queued: Instant::now(),
            };
            queue.enqueue(job, Some(2)).then_some(response)
        };
        let abandoned = submit(1).unwrap();
        let _live = submit(2).unwrap();
        assert!(submit(3).is_none());
        drop(abandoned);
        let _replacement = submit(4).unwrap();
        assert_eq!(queue.available.available_permits(), 2);
        assert_eq!(queue.recv().await.unwrap().head, [2]);
        assert_eq!(queue.recv().await.unwrap().head, [4]);
        assert_eq!(queue.available.available_permits(), 0);
    }
}
