//! Local HTTP/1.1 transport for the node API.
use super::{Endpoint, Runtime};
use crate::CliError;
use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use hyper::body::{Body as _, Bytes, Incoming};
use hyper::{HeaderMap, Request, Response, header, server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

const MAX_CONNECTIONS: usize = 32;
const MAX_BODY: usize = 64 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(10);

struct Api {
    runtime: Runtime,
    token_hash: Option<[u8; 32]>,
}

pub(super) fn serve(
    runtime: Runtime,
    endpoint: &Endpoint,
    token: Option<String>,
    detached: bool,
) -> Result<(), CliError> {
    let api = Arc::new(Api {
        runtime,
        token_hash: token.map(|value| Sha256::digest(value.as_bytes()).into()),
    });
    let reactor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CliError::input(format!("cannot start API runtime: {e}")))?;
    let stop = Arc::new(Notify::new());
    let signal = stop.clone();
    ctrlc::set_handler(move || signal.notify_one())
        .map_err(|e| CliError::input(format!("cannot install API signal handler: {e}")))?;
    let ready =
        |address: &str| super::background::register(&api.runtime.root, address, &stop, detached);
    reactor.block_on(async {
        let serving = async {
            match endpoint {
                Endpoint::Tcp(address) => {
                    let listener = tokio::net::TcpListener::bind(address).await?;
                    let addr = listener.local_addr()?;
                    let _lease = ready(&addr.to_string())?;
                    listen(|| listener.accept(), api.clone()).await
                }
                #[cfg(unix)]
                Endpoint::Unix(path) => {
                    let (listener, _socket) = unix::bind(path).await?;
                    let _lease = ready(&path.to_string_lossy())?;
                    listen(|| listener.accept(), api.clone()).await
                }
            }
        };
        tokio::select! {
            biased;
            () = stop.notified() => Ok(()),
            result = serving => result.map_err(|e| CliError::input(format!("Wasmd API listener: {e}"))),
        }
    })
}

async fn listen<F, S, A>(accept: impl Fn() -> F, api: Arc<Api>) -> io::Result<()>
where
    F: Future<Output = io::Result<(S, A)>>,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let capacity = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let slot = Arc::new(
            capacity
                .clone()
                .acquire_owned()
                .await
                .expect("open semaphore"),
        );
        let (stream, _) = match accept().await {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            result => result?,
        };
        let api = api.clone();
        tokio::spawn(async move {
            let handler = service_fn(move |request| {
                let api = api.clone();
                let slot = slot.clone();
                async move { Ok::<_, Infallible>(api.respond(request, slot).await) }
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(READ_TIMEOUT)
                .max_buf_size(16 * 1024)
                .keep_alive(false)
                .serve_connection(TokioIo::new(stream), handler)
                .await;
        });
    }
}

impl Api {
    async fn respond(
        self: Arc<Self>,
        request: Request<Incoming>,
        slot: Arc<OwnedSemaphorePermit>,
    ) -> Response<Full<Bytes>> {
        let (parts, body) = request.into_parts();
        if let Some(expected) = &self.token_hash
            && !authenticated(&parts.headers, expected)
        {
            let mut result = error(401, "unauthorized", "a valid bearer token is required");
            result.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static("Bearer"),
            );
            return result;
        }
        if !same_origin(&parts.headers) {
            return error(403, "forbidden", "cross-origin requests are not allowed");
        }
        if parts.uri.query().is_some()
            || parts.uri.authority().is_some()
            || !parts.uri.path().starts_with('/')
        {
            return error(
                400,
                "invalid_request",
                "expected a local path without a query",
            );
        }
        if body.size_hint().lower() > MAX_BODY as u64 {
            return error(413, "payload_too_large", "request body exceeds 64 KiB");
        }
        let body = match tokio::time::timeout(READ_TIMEOUT, Limited::new(body, MAX_BODY).collect())
            .await
        {
            Ok(Ok(collected)) => collected.to_bytes(),
            Ok(Err(e)) if e.is::<LengthLimitError>() => {
                return error(413, "payload_too_large", "request body exceeds 64 KiB");
            }
            Ok(Err(_)) => return error(400, "invalid_request", "invalid request body"),
            Err(_) => return error(408, "request_timeout", "timed out reading request body"),
        };
        if !body.is_empty()
            && !single(&parts.headers, &header::CONTENT_TYPE).is_some_and(|v| {
                let mime = v.split(';').next().unwrap_or_default();
                mime.trim().eq_ignore_ascii_case("application/json")
            })
        {
            return error(415, "unsupported_media_type", "expected application/json");
        }
        tokio::task::spawn_blocking(move || {
            // A disconnected client may leave an operation running. Count it until completion.
            let _slot = slot;
            let (status, value) =
                self.runtime
                    .handle(parts.method.as_str(), parts.uri.path(), &body);
            response(status, &value)
        })
        .await
        .unwrap_or_else(|_| error(500, "internal_error", "API worker failed"))
    }
}

fn single<'a>(headers: &'a HeaderMap, key: &header::HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let first = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(first)
}

fn authenticated(headers: &HeaderMap, expected: &[u8; 32]) -> bool {
    let Some((scheme, value)) =
        single(headers, &header::AUTHORIZATION).and_then(|v| v.split_once(' '))
    else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("Bearer") || value.is_empty() {
        return false;
    }
    let actual = Sha256::digest(value.as_bytes());
    actual
        .iter()
        .zip(expected)
        .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

fn same_origin(headers: &HeaderMap) -> bool {
    if !headers.contains_key(header::ORIGIN) {
        return true;
    }
    let Some(origin) = single(headers, &header::ORIGIN).and_then(|v| v.strip_prefix("http://"))
    else {
        return false;
    };
    single(headers, &header::HOST).is_some_and(|host| {
        !host.is_empty()
            && !host.contains(['/', '?', '#', '@', ',', ' '])
            && host
                .strip_suffix(":80")
                .unwrap_or(host)
                .eq_ignore_ascii_case(origin.strip_suffix(":80").unwrap_or(origin))
    })
}

fn error(status: u16, code: &str, message: &str) -> Response<Full<Bytes>> {
    response(
        status,
        &json!({"error": {"code": code, "message": message}}),
    )
}

fn response(status: u16, value: &Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Full::from(serde_json::to_vec(value).expect("JSON value")))
        .expect("API response status")
}

#[cfg(unix)]
mod unix {
    use super::{READ_TIMEOUT, io};
    use std::fs;
    use std::os::unix::fs::{
        DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _,
    };
    use std::path::{Path, PathBuf};
    use tokio::net::{UnixListener, UnixStream};

    pub(super) struct SocketFile {
        path: PathBuf,
        dev: u64,
        ino: u64,
    }

    impl SocketFile {
        fn new(path: &Path) -> io::Result<Self> {
            let meta = fs::symlink_metadata(path)?;
            if !meta.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "API socket path is occupied by another file",
                ));
            }
            Ok(Self {
                path: path.to_owned(),
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }

        fn remove(&self) -> io::Result<()> {
            let meta = fs::symlink_metadata(&self.path)?;
            if meta.file_type().is_socket() && (meta.dev(), meta.ino()) == (self.dev, self.ino) {
                fs::remove_file(&self.path)?;
            }
            Ok(())
        }
    }

    pub(super) struct BoundSocket(SocketFile);

    impl Drop for BoundSocket {
        fn drop(&mut self) {
            let _ = self.0.remove();
        }
    }

    pub(super) async fn bind(path: &Path) -> io::Result<(UnixListener, BoundSocket)> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let directory = fs::symlink_metadata(parent)?;
        if !directory.is_dir()
            || directory.mode() & 0o077 != 0
            || directory.uid() != tempfile::tempfile_in(parent)?.metadata()?.uid()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "API socket requires a private directory owned by the current user",
            ));
        }
        match SocketFile::new(path) {
            Ok(stale) => {
                match tokio::time::timeout(READ_TIMEOUT, UnixStream::connect(path)).await {
                    Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => stale.remove()?,
                    Ok(Err(e)) => return Err(e),
                    Ok(Ok(_)) | Err(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "API socket is already listening",
                        ));
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = UnixListener::bind(path)?;
        let guard = BoundSocket(SocketFile::new(path)?);
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok((listener, guard))
    }
}
