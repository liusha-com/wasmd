use crate::{SrvRecord, decode_srv, decode_txt};
use std::io::{self, ErrorKind, Read, Write};
use std::net::IpAddr;
use std::os::fd::RawFd;
use std::time::{Duration, Instant};
use wasi::{
    Event, Eventtype, Subscription, SubscriptionClock, SubscriptionFdReadwrite, SubscriptionU,
    SubscriptionUU,
};

#[used]
#[unsafe(link_section = "component-type:wasmd:network")]
static NETWORK: [u8; include_bytes!("network.wit.bin").len()] = *include_bytes!("network.wit.bin");

#[link(wasm_import_module = "wasmd:guest/net-v1@1.0.0")]
unsafe extern "C" {
    #[link_name = "mongodb-srv"]
    fn query_srv(
        host: *const u8,
        len: usize,
        output: *mut u8,
        capacity: usize,
        written: *mut usize,
    ) -> u32;
    #[link_name = "dns-txt"]
    fn query_txt(
        host: *const u8,
        len: usize,
        output: *mut u8,
        capacity: usize,
        written: *mut usize,
    ) -> u32;
    #[link_name = "dns-resolve"]
    fn dns_resolve(
        host: *const u8,
        len: usize,
        port: u32,
        output: *mut u8,
        capacity: usize,
        written: *mut usize,
    ) -> u32;
    #[link_name = "tcp-connect"]
    fn tcp_connect(host: *const u8, len: usize, port: u32, timeout_ms: u32, fd: *mut u32) -> u32;
    #[link_name = "tls-connect"]
    fn tls_connect(host: *const u8, len: usize, port: u32, timeout_ms: u32, fd: *mut u32) -> u32;
    #[link_name = "fd-read"]
    fn fd_read(fd: u32, iovs: *const wasi::Iovec, len: usize, count: *mut usize) -> u32;
    #[link_name = "fd-write"]
    fn fd_write(fd: u32, iovs: *const wasi::Ciovec, len: usize, count: *mut usize) -> u32;
    #[link_name = "fd-close"]
    fn fd_close(fd: u32) -> u32;
    #[link_name = "poll-oneoff"]
    fn poll_oneoff(
        input: *const Subscription,
        output: *mut Event,
        len: usize,
        count: *mut usize,
    ) -> u32;
}

/// Resolve the IPv4 and IPv6 addresses of an allowed TCP or TLS endpoint.
/// Connect using the original host name to preserve the grant and TLS identity.
pub fn resolve(host: &str, port: u16) -> io::Result<Vec<IpAddr>> {
    // SAFETY: all buffers are live, disjoint and bounded for the call.
    let bytes = query(16 * 1024 * 1024, |output, written| unsafe {
        dns_resolve(
            host.as_ptr(),
            host.len(),
            port.into(),
            output.as_mut_ptr(),
            output.len(),
            written,
        )
    })?;
    std::str::from_utf8(&bytes)
        .map_err(|_| ErrorKind::InvalidData)?
        .split('\n')
        .map(|ip| ip.parse().map_err(|_| ErrorKind::InvalidData.into()))
        .collect()
}

/// Return service records for `_mongodb._tcp.host` under a DNS discovery grant.
/// Discovery grants do not authorize connections to the returned targets.
pub fn mongodb_srv(host: &str) -> io::Result<Vec<SrvRecord>> {
    // SAFETY: all buffers are live, disjoint and bounded for the call.
    let bytes = query(64 * 1024, |output, written| unsafe {
        query_srv(
            host.as_ptr(),
            host.len(),
            output.as_mut_ptr(),
            output.len(),
            written,
        )
    })?;
    decode_srv(&bytes)
}

/// Resolve a permitted TXT name, concatenating the strings of each DNS record.
/// The bytes of a TXT record need not be UTF-8.
pub fn dns_txt(host: &str) -> io::Result<Vec<Vec<u8>>> {
    // SAFETY: all buffers are live, disjoint and bounded for the call.
    let bytes = query(64 * 1024, |output, written| unsafe {
        query_txt(
            host.as_ptr(),
            host.len(),
            output.as_mut_ptr(),
            output.len(),
            written,
        )
    })?;
    decode_txt(&bytes)
}

fn query(
    max_response: usize,
    mut lookup: impl FnMut(&mut [u8], &mut usize) -> u32,
) -> io::Result<Vec<u8>> {
    let mut output = vec![0; 1024];
    loop {
        let mut written = 0;
        let status = lookup(&mut output, &mut written);
        if status == u32::from(wasi::ERRNO_NOBUFS.raw())
            && written > output.len()
            && written <= max_response
        {
            output.resize(written.max(output.len() * 2).min(max_response), 0);
            continue;
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if written > output.len() {
            return Err(ErrorKind::InvalidData.into());
        }
        output.truncate(written);
        return Ok(output);
    }
}

/// A nonblocking Wasmd stream. Read/Write wait for readiness on would-block.
/// Network handles belong to the Wasmd extension, outside libc's descriptor table.
#[derive(Debug)]
pub struct Stream {
    fd: u32,
    timeout: Duration,
}

impl Stream {
    /// Open a stream, using host DNS and optional certificate-verified TLS.
    pub fn connect(host: &str, port: u16, tls: bool, timeout: Duration) -> io::Result<Self> {
        if host.is_empty() || port == 0 || timeout.is_zero() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid endpoint or timeout",
            ));
        }
        let timeout_ms = timeout.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
        let mut fd = 0;
        let connect = if tls { tls_connect } else { tcp_connect };
        // SAFETY: host and fd stay alive throughout the call. A successful call
        // returns a fresh guest descriptor and transfers ownership to us.
        let status =
            unsafe { connect(host.as_ptr(), host.len(), port.into(), timeout_ms, &mut fd) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(Self { fd, timeout })
    }

    /// Network descriptor for Wasmd readiness notifications only. Do not
    /// wrap this handle in a file or pass it to libc or WASI file functions.
    #[must_use]
    pub fn descriptor(&self) -> RawFd {
        self.fd as RawFd
    }

    /// Attempt one read without waiting for readiness.
    pub fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let iov = wasi::Iovec {
            buf: buf.as_mut_ptr(),
            buf_len: buf.len(),
        };
        let mut count = 0;
        // SAFETY: the descriptor, vector, writable buffer and result remain valid.
        let status = unsafe { fd_read(self.fd, &iov, 1, &mut count) };
        checked_count(status, count, buf.len())
    }

    /// Attempt one write without waiting for readiness.
    pub fn try_write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let iov = wasi::Ciovec {
            buf: buf.as_ptr(),
            buf_len: buf.len(),
        };
        let mut count = 0;
        // SAFETY: the descriptor, vector, immutable buffer and result remain valid.
        let status = unsafe { fd_write(self.fd, &iov, 1, &mut count) };
        checked_count(status, count, buf.len())
    }

    fn transfer(
        &mut self,
        event: Eventtype,
        mut op: impl FnMut(&mut Self) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            match op(self) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let remaining = self.timeout.saturating_sub(start.elapsed());
                    wait(&[(self.descriptor(), event)], remaining)?;
                }
                result => return result,
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: connect transfers ownership of one handle, released once here.
        let _ = unsafe { fd_close(self.fd) };
    }
}

fn checked_count(status: u32, count: usize, limit: usize) -> io::Result<usize> {
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if count > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(count)
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.transfer(wasi::EVENTTYPE_FD_READ, |stream| stream.try_read(buf))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(wasi::EVENTTYPE_FD_WRITE, |stream| stream.try_write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Wait for any requested direction or a monotonic deadline.
pub fn wait(requests: &[(RawFd, Eventtype)], timeout: Duration) -> io::Result<()> {
    if timeout.is_zero() {
        return Err(ErrorKind::TimedOut.into());
    }
    // A single network poll is capped by the default host policy. Preserve
    // longer application deadlines by renewing the timer after each slice.
    let start = Instant::now();
    let mut remaining = timeout;
    loop {
        let slice = remaining.min(Duration::from_secs(60));
        match poll(requests, slice) {
            Err(e) if e.kind() == ErrorKind::TimedOut && remaining > slice => {
                remaining = (remaining - slice).min(timeout.saturating_sub(start.elapsed()));
                if remaining.is_zero() {
                    return Err(e);
                }
            }
            result => return result,
        }
    }
}

fn poll(requests: &[(RawFd, Eventtype)], timeout: Duration) -> io::Result<()> {
    let mut subscriptions = Vec::with_capacity(requests.len() + 1);
    for &(fd, interest) in requests {
        let descriptor = SubscriptionFdReadwrite {
            file_descriptor: fd as u32,
        };
        let u = match interest {
            wasi::EVENTTYPE_FD_READ => SubscriptionUU {
                fd_read: descriptor,
            },
            wasi::EVENTTYPE_FD_WRITE => SubscriptionUU {
                fd_write: descriptor,
            },
            _ => return Err(ErrorKind::InvalidInput.into()),
        };
        subscriptions.push(Subscription {
            userdata: 1,
            u: SubscriptionU {
                tag: interest.raw(),
                u,
            },
        });
    }
    subscriptions.push(Subscription {
        userdata: 0,
        u: SubscriptionU {
            tag: wasi::EVENTTYPE_CLOCK.raw(),
            u: SubscriptionUU {
                clock: SubscriptionClock {
                    id: wasi::CLOCKID_MONOTONIC,
                    timeout: timeout.as_nanos().min(u128::from(u64::MAX)) as u64,
                    precision: 1_000_000,
                    flags: 0,
                },
            },
        },
    });
    let mut events = vec![std::mem::MaybeUninit::<Event>::uninit(); subscriptions.len()];
    let mut count = 0;
    // SAFETY: inputs and outputs are disjoint and have one slot per subscription.
    let status = unsafe {
        poll_oneoff(
            subscriptions.as_ptr(),
            events.as_mut_ptr().cast(),
            subscriptions.len(),
            &mut count,
        )
    };
    let count = checked_count(status, count, events.len())?;
    for event in events.into_iter().take(count) {
        // SAFETY: only the initialized prefix of poll_oneoff's output is read.
        let event = unsafe { event.assume_init() };
        if event.error != wasi::ERRNO_SUCCESS {
            return Err(io::Error::from_raw_os_error(i32::from(event.error.raw())));
        }
        if event.userdata == 1 {
            return Ok(());
        }
    }
    Err(ErrorKind::TimedOut.into())
}
