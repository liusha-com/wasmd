//! Explicit endpoint grants and the shared outbound TCP state machine.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Wasi02Error;

pub(crate) const RETRY: Duration = Duration::from_millis(1);
pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONNECTIONS: usize = 64;
const MAX_CHUNK: usize = 64 * 1024;

#[derive(Debug, Default)]
pub(crate) struct Network {
    names: BTreeMap<String, Vec<IpAddr>>,
    endpoints: BTreeSet<SocketAddr>,
    active: Arc<AtomicUsize>,
}

fn parse_authority(authority: &str) -> Option<(String, u16)> {
    let (name, port) = authority.rsplit_once(':')?;
    let port = port.parse::<u16>().ok().filter(|port| *port != 0)?;
    let name = if let Some(ip) = name.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        ip.parse::<Ipv6Addr>().ok()?.to_string()
    } else {
        if name.is_empty()
            || name.len() > 253
            || !name.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        name.to_ascii_lowercase()
    };
    Some((name, port))
}

impl Network {
    pub(crate) fn build(authorities: &[String]) -> Result<Self, Wasi02Error> {
        let mut network = Self::default();
        for authority in authorities {
            let (name, port) = parse_authority(authority)
                .ok_or_else(|| Wasi02Error(format!("invalid TCP authority: {authority}")))?;
            let addresses = network.names.entry(name.clone()).or_default();
            if addresses.is_empty() {
                let resolved = (name.as_str(), port).to_socket_addrs().map_err(|e| {
                    Wasi02Error(format!("cannot resolve TCP authority {authority}: {e}"))
                })?;
                for address in resolved {
                    if !address.ip().is_unspecified()
                        && !address.ip().is_multicast()
                        && !addresses.contains(&address.ip())
                    {
                        addresses.push(address.ip());
                    }
                }
                if addresses.is_empty() {
                    return Err(Wasi02Error(format!(
                        "no unicast address for TCP authority {authority}"
                    )));
                }
            }
            network
                .endpoints
                .extend(addresses.iter().map(|ip| SocketAddr::new(*ip, port)));
        }
        Ok(network)
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&[IpAddr]> {
        let name = name
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(name);
        let key = name
            .parse::<IpAddr>()
            .map_or_else(|_| name.to_ascii_lowercase(), |ip| ip.to_string());
        self.names.get(&key).map(Vec::as_slice)
    }

    pub(super) fn enabled(&self) -> bool {
        !self.endpoints.is_empty()
    }

    fn reserve(&self, address: SocketAddr) -> Result<Lease, &'static str> {
        if !self.endpoints.contains(&address) {
            return Err("access-denied");
        }
        self.active
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < MAX_CONNECTIONS).then_some(count + 1)
            })
            .map_err(|_| "out-of-memory")?;
        Ok(Lease(Arc::clone(&self.active)))
    }
}

#[derive(Debug)]
struct Lease(Arc<AtomicUsize>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(crate) struct Connection {
    pub(super) stream: TcpStream,
    _lease: Lease,
}

impl Connection {
    fn connect(address: SocketAddr, lease: Lease) -> io::Result<Arc<Self>> {
        let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
        stream.set_nonblocking(true)?;
        Ok(Arc::new(Self {
            stream,
            _lease: lease,
        }))
    }

    pub(crate) fn readable(&self) -> bool {
        !matches!(self.stream.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    /// Returns false for a graceful EOF. An empty buffer means no data is ready yet.
    pub(crate) fn read(
        &self,
        buffer: &mut Vec<u8>,
        length: usize,
        blocking: bool,
    ) -> io::Result<bool> {
        buffer.resize(length.min(MAX_CHUNK), 0);
        if buffer.is_empty() {
            return Ok(true);
        }
        let start = Instant::now();
        loop {
            match (&self.stream).read(buffer) {
                Ok(size) => {
                    buffer.truncate(size);
                    return Ok(size != 0);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock && !blocking => {
                    buffer.clear();
                    return Ok(true);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock && start.elapsed() < TIMEOUT => {
                    thread::sleep(RETRY);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => (),
                Err(e) => {
                    buffer.clear();
                    return Err(e);
                }
            }
        }
    }

    /// Retains unwritten bytes under backpressure; check-write stays at zero
    /// until poll or flush can drain the buffer.
    pub(crate) fn flush(&self, bytes: &mut Vec<u8>, blocking: bool) -> io::Result<bool> {
        let start = Instant::now();
        let mut sent = 0;
        while sent < bytes.len() {
            match (&self.stream).write(&bytes[sent..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => sent += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock && !blocking => break,
                Err(e) if e.kind() == ErrorKind::WouldBlock && start.elapsed() < TIMEOUT => {
                    thread::sleep(RETRY);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => (),
                Err(e) => {
                    bytes.drain(..sent);
                    return Err(e);
                }
            }
        }
        bytes.drain(..sent);
        Ok(bytes.is_empty())
    }
}

#[derive(Debug)]
pub(crate) struct Tcp {
    pub(super) ipv6: bool,
    pub(super) send_started: bool,
    pub(super) receive_started: bool,
    state: State,
}

#[derive(Debug)]
enum State {
    New,
    Connecting(JoinHandle<io::Result<Arc<Connection>>>),
    Connected(Arc<Connection>),
    Closed,
}

impl Tcp {
    pub(super) fn new(ipv6: bool) -> Self {
        Self {
            ipv6,
            state: State::New,
            send_started: false,
            receive_started: false,
        }
    }

    pub(super) fn start(
        &mut self,
        network: &Network,
        address: SocketAddr,
    ) -> Result<(), &'static str> {
        if !matches!(self.state, State::New) {
            return Err("invalid-state");
        }
        if address.is_ipv6() != self.ipv6 || address.port() == 0 {
            return Err("invalid-argument");
        }
        let lease = network.reserve(address)?;
        let worker = thread::Builder::new()
            .name("wasmd-connect".into())
            .spawn(move || Connection::connect(address, lease))
            .map_err(|_| "out-of-memory")?;
        self.state = State::Connecting(worker);
        Ok(())
    }

    pub(crate) fn ready(&self) -> bool {
        !matches!(&self.state,State::Connecting(worker) if !worker.is_finished())
    }

    pub(super) fn finish(&mut self, blocking: bool) -> Result<Arc<Connection>, &'static str> {
        if !matches!(self.state, State::Connecting(_)) {
            return Err("not-in-progress");
        }
        if !blocking && !self.ready() {
            return Err("would-block");
        }
        let State::Connecting(worker) = std::mem::replace(&mut self.state, State::Closed) else {
            unreachable!()
        };
        let connection = worker
            .join()
            .map_err(|_| "connection-aborted")?
            .map_err(|e| error_code(&e))?;
        self.state = State::Connected(Arc::clone(&connection));
        Ok(connection)
    }

    pub(super) fn connection(&self) -> Option<&Arc<Connection>> {
        if let State::Connected(connection) = &self.state {
            Some(connection)
        } else {
            None
        }
    }
}

pub(super) fn error_code(error: &io::Error) -> &'static str {
    match error.kind() {
        ErrorKind::ConnectionRefused => "connection-refused",
        ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::WriteZero => {
            "connection-reset"
        }
        ErrorKind::ConnectionAborted => "connection-aborted",
        ErrorKind::PermissionDenied => "access-denied",
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timeout",
        ErrorKind::InvalidInput => "invalid-argument",
        ErrorKind::OutOfMemory => "out-of-memory",
        _ => "remote-unreachable",
    }
}
