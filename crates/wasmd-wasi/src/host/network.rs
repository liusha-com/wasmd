//! Outbound sockets use the same descriptor table and rights as preopens.
//! No resolver, socket or TLS state is shared between guest contexts.
mod stream;
#[cfg(test)]
mod tests;
pub(crate) use stream::{Listener, Stream};

use super::{
    Caller, Descriptor, DescriptorEntry, ERRNO_AGAIN, ERRNO_BADF, ERRNO_FAULT, ERRNO_HOSTUNREACH,
    ERRNO_INVAL, ERRNO_IO, ERRNO_NOTCAPABLE, ERRNO_NOTSOCK, ERRNO_NOTSUP, ERRNO_TIMEDOUT, Extern,
    FDFLAG_NONBLOCK, FunctionHandle, FunctionType, I32, Linker, MODULE, MemoryHandle,
    RIGHT_FD_READ, RIGHT_FD_WRITE, RIGHT_POLL_FD_READWRITE, RIGHT_SOCK_ACCEPT, RIGHT_SOCK_SHUTDOWN,
    SUCCESS, Value, WasiCtx, WasiSocketPerms, audit, fd_read, fd_write, i32_arg, memory, offset,
    poll_oneoff, read_bytes, read_iovecs, socket_errno, write_bytes, write_u32,
};
use crate::{NETWORK_MODULE, WasiState, invalid_preopen, tls};
use rustls::{ClientConfig, pki_types::ServerName};
use std::{
    collections::HashSet,
    future::poll_fn,
    io,
    net::{IpAddr, Ipv6Addr},
    path::Path,
    pin::pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll, Wake, Waker},
    time::Duration,
};
use tokio::{net::lookup_host, runtime::Runtime, time::timeout};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HOST_LEN: usize = 253;
const ERRNO_NOBUFS: u16 = 42;

type Endpoint = (String, u16);

#[derive(Debug)]
pub(crate) struct Network {
    tcp: HashSet<Endpoint>,
    dns: HashSet<String>,
    tls: HashSet<Endpoint>,
    config: tokio::sync::OnceCell<Arc<ClientConfig>>,
}

impl Network {
    pub(crate) fn new(
        tcp: &[String],
        tls: &[String],
        dns: &[String],
        ca: Option<&Path>,
    ) -> io::Result<Self> {
        let grants = |values: &[String]| {
            values
                .iter()
                .map(|value| authority(value))
                .collect::<io::Result<HashSet<_>>>()
        };
        let tcp = grants(tcp)?;
        let tls = grants(tls)?;
        // Validate an explicit bundle immediately. Load the platform trust
        // store only when a permitted handshake actually needs it.
        let config = tokio::sync::OnceCell::new_with(
            ca.map(|path| tls::client_config(Some(path))).transpose()?,
        );
        let dns = dns
            .iter()
            .map(|name| {
                host_name(name)
                    .filter(|key| key.parse::<IpAddr>().is_err())
                    .ok_or_else(|| invalid_preopen("expected an exact DNS name"))
            })
            .collect::<io::Result<HashSet<_>>>()?;
        Ok(Self {
            tcp,
            dns,
            tls,
            config,
        })
    }

    fn permits(&self, operation: &str, endpoint: &Endpoint) -> bool {
        match operation {
            "tcp_connect" => self.tcp.contains(endpoint),
            "tls_connect" => self.tls.contains(endpoint),
            "dns_resolve" => {
                self.dns.contains(&endpoint.0)
                    || self.tcp.contains(endpoint)
                    || self.tls.contains(endpoint)
            }
            _ => false,
        }
    }

    async fn connect(&self, endpoint: &Endpoint, verified: bool) -> io::Result<Stream> {
        let tls = if verified {
            let server = ServerName::try_from(endpoint.0.clone()).map_err(io::Error::other)?;
            let config = self
                .config
                .get_or_try_init(|| async {
                    tokio::task::spawn_blocking(|| tls::client_config(None)).await?
                })
                .await?;
            Some((Arc::clone(config), server))
        } else {
            None
        };
        Stream::connect(endpoint, tls).await
    }
}

fn host_name(input: &str) -> Option<String> {
    if let Ok(ip) = input.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    if input.len() > MAX_HOST_LEN
        || !input.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return None;
    }
    Some(input.to_ascii_lowercase())
}

fn authority(input: &str) -> io::Result<Endpoint> {
    let invalid = || invalid_preopen("expected an exact HOST:PORT or [IPv6]:PORT network grant");
    let (host, port) = input.rsplit_once(':').ok_or_else(invalid)?;
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|&p| p != 0)
        .ok_or_else(invalid)?;
    let host = if let Some(ip) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        ip.parse::<Ipv6Addr>().map_err(|_| invalid())?.to_string()
    } else {
        if host.contains(':') {
            return Err(invalid());
        }
        host_name(host).ok_or_else(invalid)?
    };
    Ok((host, port))
}

// One reactor for the process. Enter it only during a host future poll, so
// dropping a cancelled invocation drops its I/O before any guest memory write.
fn reactor() -> io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<io::Result<Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .max_blocking_threads(8)
                .thread_name("wasmd-network")
                .enable_io()
                .enable_time()
                .build()
        })
        .as_ref()
        .map_err(io::Error::other)
}

impl WasiCtx {
    /// Tests a WASI TCP or TLS stream for readiness without consuming guest data.
    ///
    /// If `write` is false, buffered input and EOF both count as readable.
    /// A pending result registers the supplied waker with the network reactor.
    /// Keep one waiter per stream direction and retry the nonblocking operation
    /// after a wakeup, which may be spurious. No Tokio runtime is needed on
    /// the calling thread.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid descriptors, missing poll or I/O rights,
    /// or an error encountered when polling the stream.
    pub fn poll_socket_ready(
        &self,
        fd: u32,
        write: bool,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        let _guard = reactor()?.enter();
        let mut state = self
            .state
            .lock()
            .map_err(|_| io::Error::other("WASI state poisoned"))?;
        let entry = state
            .descriptors
            .get_mut(&fd)
            .ok_or(io::ErrorKind::NotFound)?;
        let Descriptor::TcpStream(stream) = &mut entry.resource else {
            return Poll::Ready(Err(io::ErrorKind::InvalidInput.into()));
        };
        let rights = RIGHT_POLL_FD_READWRITE | if write { RIGHT_FD_WRITE } else { RIGHT_FD_READ };
        if entry.rights_base & rights != rights {
            return Poll::Ready(Err(io::ErrorKind::PermissionDenied.into()));
        }
        stream.poll_io_ready(cx, write).map_ok(|_| ())
    }
}

// A synchronous embedder may itself be running in Tokio. Polling with our
// own thread waker avoids nesting a Tokio block_on inside another runtime.
struct ThreadWake(std::thread::Thread);

impl Wake for ThreadWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn wait<T>(future: impl Future<Output = T>) -> T {
    let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(result) => return result,
            Poll::Pending => std::thread::park(),
        }
    }
}

pub(crate) fn add_to_linker(linker: &mut Linker, context: &Arc<WasiCtx>, asynchronous: bool) {
    for (module, name, count) in [
        (NETWORK_MODULE, "tcp_connect", 5),
        (NETWORK_MODULE, "tls_connect", 5),
        (NETWORK_MODULE, "dns_resolve", 6),
        (NETWORK_MODULE, "mongodb_srv", 5),
        (NETWORK_MODULE, "dns_txt", 5),
        (MODULE, "poll_oneoff", 4),
        (MODULE, "sock_accept", 3),
        (MODULE, "sock_recv", 6),
        (MODULE, "sock_send", 5),
        (MODULE, "sock_shutdown", 2),
        (MODULE, "fd_read", 4),
        (MODULE, "fd_write", 4),
        (MODULE, "fd_close", 1),
    ] {
        let context = Arc::clone(context);
        let signature = FunctionType {
            parameters: vec![I32; count],
            results: vec![I32],
        };
        if asynchronous {
            linker.define_async_host_function_with_caller(
                module,
                name,
                signature,
                move |caller, args| {
                    let context = Arc::clone(&context);
                    async move {
                        let errno = invoke(&context, &caller, &args, name).await;
                        Ok(vec![Value::I32(u32::from(errno))])
                    }
                },
            );
        } else {
            let function = FunctionHandle::host_with_caller(signature, move |caller, args| {
                let errno = wait(invoke(&context, caller, args, name));
                Ok(vec![Value::I32(u32::from(errno))])
            });
            linker.define(module, name, Extern::Function(function));
        }
    }
}

async fn invoke(context: &WasiCtx, caller: &Caller, args: &[Value], name: &'static str) -> u16 {
    if matches!(name, "fd_read" | "fd_write") {
        let socket = context.state.lock().is_ok_and(|state| {
            state
                .descriptors
                .get(&i32_arg(args, 0))
                .is_some_and(|entry| matches!(entry.resource, Descriptor::TcpStream(_)))
        });
        if !socket {
            return if name == "fd_read" {
                fd_read(context, caller, args)
            } else {
                fd_write(context, caller, args)
            };
        }
    }
    let closed = if name == "fd_close" {
        let Ok(mut state) = context.state.lock() else {
            return ERRNO_IO;
        };
        match state.descriptors.remove(&i32_arg(args, 0)) {
            None => return ERRNO_BADF,
            Some(DescriptorEntry {
                resource: Descriptor::TcpStream(stream),
                ..
            }) => Some(stream),
            Some(_) => return SUCCESS,
        }
    } else {
        None
    };
    let Ok(runtime) = reactor() else {
        return ERRNO_IO;
    };
    let mut operation = pin!(async {
        if let Some(mut stream) = closed {
            return timeout(context.limits.max_poll_duration, stream.close())
                .await
                .map_err(|_| ERRNO_TIMEDOUT)?
                .map_err(socket_errno);
        }
        match name {
            "poll_oneoff" => poll_oneoff(context, caller, args).await,
            "sock_accept" => accept(context, caller, args).await,
            "sock_shutdown" => shutdown(context, args).await,
            "sock_recv" | "fd_read" => receive(context, caller, args, name == "sock_recv").await,
            "sock_send" | "fd_write" => send(context, caller, args, name == "sock_send").await,
            _ => outbound(context, caller, args, name).await,
        }
    });
    let result = poll_fn(|cx| {
        let _guard = runtime.enter();
        operation.as_mut().poll(cx)
    })
    .await;
    let errno = result.err().unwrap_or(SUCCESS);
    audit(context, name, None, errno);
    errno
}

async fn outbound(
    context: &WasiCtx,
    caller: &Caller,
    args: &[Value],
    name: &str,
) -> Result<(), u16> {
    let memory = memory(caller)?;
    let bytes = read_bytes(&memory, i32_arg(args, 0), i32_arg(args, 1), MAX_HOST_LEN)?;
    let host =
        host_name(std::str::from_utf8(&bytes).map_err(|_| ERRNO_INVAL)?).ok_or(ERRNO_INVAL)?;
    if matches!(name, "mongodb_srv" | "dns_txt") {
        if !context.network.dns.contains(&host) {
            return Err(ERRNO_NOTCAPABLE);
        }
        let output = i32_arg(args, 2);
        let capacity = i32_arg(args, 3);
        let size = i32_arg(args, 4);
        read_bytes(&memory, size, 4, 4)?;
        output_range(&memory, output, capacity, context.limits.max_io_bytes)?;
        let records = timeout(
            DEFAULT_TIMEOUT.min(context.limits.max_poll_duration),
            crate::dns::lookup(&host, name == "mongodb_srv"),
        )
        .await
        .map_err(|_| ERRNO_TIMEDOUT)?
        .map_err(|_| ERRNO_HOSTUNREACH)?;
        return write_answer(&memory, output, capacity, size, &records);
    }
    let port = u16::try_from(i32_arg(args, 2)).map_err(|_| ERRNO_INVAL)?;
    if port == 0 {
        return Err(ERRNO_INVAL);
    }
    let endpoint = (host, port);
    if !context.network.permits(name, &endpoint) {
        return Err(ERRNO_NOTCAPABLE);
    }
    if name == "dns_resolve" {
        return resolve(context, &memory, &endpoint, args).await;
    }

    let out = i32_arg(args, 4);
    read_bytes(&memory, out, 4, 4)?;
    check_capacity(context, &*context.state.lock().map_err(|_| ERRNO_IO)?)?;
    let interval = match i32_arg(args, 3) {
        0 => DEFAULT_TIMEOUT,
        millis => Duration::from_millis(u64::from(millis)),
    }
    .min(context.limits.max_poll_duration);
    let stream = timeout(
        interval,
        context.network.connect(&endpoint, name == "tls_connect"),
    )
    .await
    .map_err(|_| ERRNO_TIMEDOUT)?
    .map_err(socket_errno)?;
    let mut entry = DescriptorEntry::new_socket(
        Descriptor::TcpStream(stream),
        WasiSocketPerms::RECEIVE | WasiSocketPerms::SEND | WasiSocketPerms::SHUTDOWN,
    );
    entry.fd_flags = FDFLAG_NONBLOCK;
    insert(context, &memory, out, entry)
}

async fn resolve(
    context: &WasiCtx,
    memory: &MemoryHandle,
    endpoint: &Endpoint,
    args: &[Value],
) -> Result<(), u16> {
    let output = i32_arg(args, 3);
    let capacity = i32_arg(args, 4);
    let size = i32_arg(args, 5);
    read_bytes(memory, size, 4, 4)?;
    output_range(memory, output, capacity, context.limits.max_io_bytes)?;
    let addresses = timeout(
        DEFAULT_TIMEOUT.min(context.limits.max_poll_duration),
        lookup_host((endpoint.0.as_str(), endpoint.1)),
    )
    .await
    .map_err(|_| ERRNO_TIMEDOUT)?
    .map_err(|_| ERRNO_HOSTUNREACH)?;
    let mut seen = HashSet::new();
    let mut result = String::new();
    for address in addresses {
        if seen.insert(address.ip()) {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&address.ip().to_string());
        }
    }
    if result.is_empty() {
        return Err(ERRNO_HOSTUNREACH);
    }
    write_answer(memory, output, capacity, size, result.as_bytes())
}

fn write_answer(
    memory: &MemoryHandle,
    output: u32,
    capacity: u32,
    size: u32,
    result: &[u8],
) -> Result<(), u16> {
    let len = u32::try_from(result.len()).map_err(|_| ERRNO_NOBUFS)?;
    write_u32(memory, size, len)?;
    if len > capacity {
        return Err(ERRNO_NOBUFS);
    }
    write_bytes(memory, output, result)
}

fn check_capacity(context: &WasiCtx, state: &WasiState) -> Result<(), u16> {
    let open = state
        .descriptors
        .values()
        .filter(|entry| !matches!(entry.resource, Descriptor::Stdio(_)))
        .count();
    if open >= context.limits.max_open_files || state.next_fd == u32::MAX {
        return Err(ERRNO_NOTSUP);
    }
    Ok(())
}

// Linear memory is contiguous and cannot shrink. Checking the end offset
// validates an entire output range without copying guest data before I/O.
fn output_range(
    memory: &MemoryHandle,
    pointer: u32,
    length: u32,
    limit: usize,
) -> Result<usize, u16> {
    let len = offset(length)?;
    if len > limit {
        return Err(ERRNO_INVAL);
    }
    let end = offset(pointer)?.checked_add(len).ok_or(ERRNO_FAULT)?;
    memory.read(end, &mut []).map_err(|_| ERRNO_FAULT)?;
    Ok(len)
}

fn insert(
    context: &WasiCtx,
    memory: &MemoryHandle,
    out: u32,
    descriptor: DescriptorEntry,
) -> Result<(), u16> {
    let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
    check_capacity(context, &state)?;
    let fd = state.next_fd;
    write_u32(memory, out, fd)?;
    state.next_fd += 1;
    state.descriptors.insert(fd, descriptor);
    Ok(())
}

// The descriptor lock protects just one nonblocking attempt. A wakeup
// rechecks the descriptor and its current rights before trying again.
async fn socket_op<T>(
    context: &WasiCtx,
    fd: u32,
    right: u64,
    mut operation: impl FnMut(&mut DescriptorEntry, &mut Context<'_>) -> Poll<io::Result<T>>,
) -> Result<T, u16> {
    let future = poll_fn(|cx| {
        let mut state = context.state.lock().map_err(|_| ERRNO_IO)?;
        let WasiState {
            descriptors,
            nonblocking_waker,
            ..
        } = &mut *state;
        let entry = descriptors.get_mut(&fd).ok_or(ERRNO_BADF)?;
        if !matches!(
            (right, &entry.resource),
            (RIGHT_SOCK_ACCEPT, Descriptor::TcpListener(_))
                | (
                    RIGHT_FD_READ | RIGHT_FD_WRITE | RIGHT_SOCK_SHUTDOWN,
                    Descriptor::TcpStream(_)
                )
        ) {
            return Poll::Ready(Err(ERRNO_NOTSOCK));
        }
        if entry.rights_base & right == 0 {
            return Poll::Ready(Err(ERRNO_NOTCAPABLE));
        }
        // Register the guest task's waker in the same poll that may return
        // EAGAIN. A second read here could consume data after a readiness race.
        let nonblocking = entry.fd_flags & FDFLAG_NONBLOCK != 0;
        let guest_waker = nonblocking_waker.as_ref().filter(|_| {
            nonblocking
                && matches!(right, RIGHT_FD_READ | RIGHT_FD_WRITE)
                && entry.rights_base & RIGHT_POLL_FD_READWRITE != 0
        });
        let result = if let Some(waker) = guest_waker {
            operation(entry, &mut Context::from_waker(waker))
        } else {
            operation(entry, cx)
        };
        match result {
            Poll::Ready(result) => Poll::Ready(result.map_err(socket_errno)),
            Poll::Pending if nonblocking => Poll::Ready(Err(ERRNO_AGAIN)),
            Poll::Pending => Poll::Pending,
        }
    });
    timeout(context.limits.max_poll_duration, future)
        .await
        .map_err(|_| ERRNO_TIMEDOUT)?
}

async fn accept(context: &WasiCtx, caller: &Caller, args: &[Value]) -> Result<(), u16> {
    let fd = i32_arg(args, 0);
    let flags = u16::try_from(i32_arg(args, 1)).map_err(|_| ERRNO_INVAL)?;
    if flags & !FDFLAG_NONBLOCK != 0 {
        return Err(ERRNO_INVAL);
    }
    let memory = memory(caller)?;
    let out = i32_arg(args, 2);
    read_bytes(&memory, out, 4, 4)?;
    check_capacity(context, &*context.state.lock().map_err(|_| ERRNO_IO)?)?;
    let descriptor = socket_op(context, fd, RIGHT_SOCK_ACCEPT, |entry, cx| {
        let Descriptor::TcpListener(listener) = &mut entry.resource else {
            unreachable!()
        };
        listener.poll_accept(cx).map_ok(|stream| DescriptorEntry {
            resource: Descriptor::TcpStream(stream),
            rights_base: entry.rights_inheriting,
            rights_inheriting: 0,
            fd_flags: flags,
        })
    })
    .await?;
    insert(context, &memory, out, descriptor)
}

async fn stream_op<T>(
    context: &WasiCtx,
    fd: u32,
    right: u64,
    mut operation: impl FnMut(&mut Stream, &mut Context<'_>) -> Poll<io::Result<T>>,
) -> Result<T, u16> {
    socket_op(context, fd, right, |entry, cx| {
        let Descriptor::TcpStream(stream) = &mut entry.resource else {
            unreachable!()
        };
        operation(stream, cx)
    })
    .await
}

async fn receive(
    context: &WasiCtx,
    caller: &Caller,
    args: &[Value],
    sock: bool,
) -> Result<(), u16> {
    const PEEK: u32 = 1;
    const WAITALL: u32 = 2;
    let fd = i32_arg(args, 0);
    let memory = memory(caller)?;
    let flags = if sock { i32_arg(args, 3) } else { 0 };
    if flags & !(PEEK | WAITALL) != 0 {
        return Err(ERRNO_INVAL);
    }
    let out = i32_arg(args, if sock { 4 } else { 3 });
    read_bytes(&memory, out, 4, 4)?;
    if sock {
        read_bytes(&memory, i32_arg(args, 5), 2, 2)?;
    }
    let iovecs = read_iovecs(&memory, i32_arg(args, 1), i32_arg(args, 2), 1024)?;
    let mut capacity = 0_usize;
    for &(pointer, length) in &iovecs {
        let remaining = context.limits.max_io_bytes.saturating_sub(capacity);
        capacity += output_range(&memory, pointer, length, remaining)?;
    }
    if flags != WAITALL {
        capacity = capacity.min(stream::READ_CHUNK);
    }
    let mut bytes = vec![0; capacity];
    let mut count = 0;
    let transfer = stream_op(context, fd, RIGHT_FD_READ, |stream, cx| {
        loop {
            match stream.poll_read(cx, &mut bytes[count..], flags & PEEK != 0) {
                Poll::Ready(Ok(size)) => {
                    count += size;
                    if size == 0 || count == capacity || flags != WAITALL {
                        return Poll::Ready(Ok(()));
                    }
                }
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending => return Poll::Pending,
            }
        }
    })
    .await;
    if count == 0 {
        transfer?;
    }
    let mut offset = 0;
    for (pointer, length) in iovecs {
        let size = usize::try_from(length)
            .map_err(|_| ERRNO_INVAL)?
            .min(count - offset);
        write_bytes(&memory, pointer, &bytes[offset..offset + size])?;
        offset += size;
        if offset == count {
            break;
        }
    }
    write_u32(&memory, out, u32::try_from(count).map_err(|_| ERRNO_INVAL)?)?;
    if sock {
        write_bytes(&memory, i32_arg(args, 5), &0_u16.to_le_bytes())?;
    }
    Ok(())
}

async fn send(context: &WasiCtx, caller: &Caller, args: &[Value], sock: bool) -> Result<(), u16> {
    if sock && i32_arg(args, 3) != 0 {
        return Err(ERRNO_INVAL);
    }
    let memory = memory(caller)?;
    let out = i32_arg(args, if sock { 4 } else { 3 });
    read_bytes(&memory, out, 4, 4)?;
    let iovecs = read_iovecs(&memory, i32_arg(args, 1), i32_arg(args, 2), 1024)?;
    let mut bytes = Vec::new();
    for (pointer, length) in iovecs {
        let remaining = context.limits.max_io_bytes.saturating_sub(bytes.len());
        let chunk = read_bytes(&memory, pointer, length, remaining)?;
        bytes.extend_from_slice(&chunk);
    }
    let sent = stream_op(context, i32_arg(args, 0), RIGHT_FD_WRITE, |stream, cx| {
        stream.poll_write(cx, &bytes)
    })
    .await?;
    write_u32(&memory, out, u32::try_from(sent).map_err(|_| ERRNO_INVAL)?)
}

async fn shutdown(context: &WasiCtx, args: &[Value]) -> Result<(), u16> {
    let how = i32_arg(args, 1);
    if !(1..=3).contains(&how) {
        return Err(ERRNO_INVAL);
    }
    stream_op(
        context,
        i32_arg(args, 0),
        RIGHT_SOCK_SHUTDOWN,
        |stream, cx| stream.poll_shutdown(cx, how),
    )
    .await
}
