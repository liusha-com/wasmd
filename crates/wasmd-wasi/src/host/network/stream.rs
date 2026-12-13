use super::{Endpoint, SUCCESS, reactor, socket_errno};
use rustls::{ClientConfig, pki_types::ServerName};
use std::{
    io, net,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsConnector, client::TlsStream};

pub(super) const READ_CHUNK: usize = 16 * 1024;

#[derive(Debug)]
pub(crate) struct Listener {
    socket: TcpListener,
    // A poll must not lose the connection if another subscription also fired.
    pending: Option<TcpStream>,
}

impl Listener {
    pub(crate) fn new(socket: &net::TcpListener) -> io::Result<Self> {
        let _guard = reactor()?.enter();
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket: TcpListener::from_std(socket.try_clone()?)?,
            pending: None,
        })
    }

    pub(super) fn poll_accept(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Stream>> {
        let socket = if let Some(stream) = self.pending.take() {
            stream
        } else {
            ready!(self.socket.poll_accept(cx))?.0
        };
        Poll::Ready(Ok(Stream::plain(socket)))
    }

    pub(in crate::host) fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<(u16, u64, u16)> {
        if self.pending.is_none() {
            match ready!(self.socket.poll_accept(cx)) {
                Ok((stream, _)) => self.pending = Some(stream),
                Err(error) => return Poll::Ready((socket_errno(error), 0, 0)),
            }
        }
        Poll::Ready((SUCCESS, 0, 0))
    }
}

#[derive(Debug)]
enum Transport {
    Plain(BufReader<TcpStream>),
    Tls(Box<BufReader<TlsStream<TcpStream>>>),
}

#[derive(Debug)]
pub(crate) struct Stream {
    io: Transport,
    read_closed: bool,
    write_closed: bool,
}

impl Stream {
    pub(crate) fn new(socket: &net::TcpStream) -> io::Result<Self> {
        let _guard = reactor()?.enter();
        socket.set_nonblocking(true)?;
        Ok(Self::plain(TcpStream::from_std(socket.try_clone()?)?))
    }

    fn plain(socket: TcpStream) -> Self {
        Self {
            io: Transport::Plain(BufReader::with_capacity(READ_CHUNK, socket)),
            read_closed: false,
            write_closed: false,
        }
    }

    pub(super) async fn connect(
        endpoint: &Endpoint,
        tls: Option<(Arc<ClientConfig>, ServerName<'static>)>,
    ) -> io::Result<Self> {
        let socket = TcpStream::connect((endpoint.0.as_str(), endpoint.1)).await?;
        socket.set_nodelay(true)?;
        let Some((config, server)) = tls else {
            return Ok(Self::plain(socket));
        };
        let stream = TlsConnector::from(config).connect(server, socket).await?;
        Ok(Self {
            io: Transport::Tls(Box::new(BufReader::with_capacity(READ_CHUNK, stream))),
            read_closed: false,
            write_closed: false,
        })
    }

    // A TLS close must flush accepted plaintext and send close_notify.
    // Dropping a plain socket already gives the kernel its queued data.
    pub(super) async fn close(&mut self) -> io::Result<()> {
        if !self.write_closed {
            if let Transport::Tls(stream) = &mut self.io {
                stream.shutdown().await?;
            }
        }
        Ok(())
    }

    fn reader(&mut self) -> Pin<&mut (dyn AsyncBufRead + Unpin)> {
        match &mut self.io {
            Transport::Plain(stream) => Pin::new(stream),
            Transport::Tls(stream) => Pin::new(stream.as_mut()),
        }
    }

    fn writer(&mut self) -> Pin<&mut (dyn AsyncWrite + Unpin)> {
        match &mut self.io {
            Transport::Plain(stream) => Pin::new(stream),
            Transport::Tls(stream) => Pin::new(stream.as_mut()),
        }
    }

    fn poll_input<'a>(&'a mut self, cx: &mut Context<'_>) -> Poll<io::Result<&'a [u8]>> {
        if self.read_closed {
            return Poll::Ready(Ok(&[]));
        }
        // TLS writes can leave pending ciphertext. Register a write wakeup
        // even while the guest is only waiting for the server's reply.
        if !self.write_closed && matches!(&self.io, Transport::Tls(_)) {
            if let Poll::Ready(Err(error)) = self.writer().poll_flush(cx) {
                return Poll::Ready(Err(error));
            }
        }
        self.reader().poll_fill_buf(cx)
    }

    pub(super) fn poll_read(
        &mut self,
        cx: &mut Context<'_>,
        bytes: &mut [u8],
        peek: bool,
    ) -> Poll<io::Result<usize>> {
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let available = ready!(self.poll_input(cx))?;
        let count = available.len().min(bytes.len());
        bytes[..count].copy_from_slice(&available[..count]);
        if !peek {
            self.reader().consume(count);
        }
        Poll::Ready(Ok(count))
    }

    pub(super) fn poll_write(
        &mut self,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.write_closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let count = ready!(self.writer().poll_write(cx, bytes))?;
        if let Poll::Ready(Err(error)) = self.writer().poll_flush(cx) {
            return Poll::Ready(Err(error));
        }
        Poll::Ready(Ok(count))
    }

    pub(super) fn poll_shutdown(&mut self, cx: &mut Context<'_>, how: u32) -> Poll<io::Result<()>> {
        if how & 2 != 0 && !self.write_closed {
            ready!(self.writer().poll_shutdown(cx))?;
            self.write_closed = true;
        }
        if how & 1 != 0 {
            self.read_closed = true;
        }
        Poll::Ready(Ok(()))
    }

    pub(in crate::host) fn poll_ready(
        &mut self,
        cx: &mut Context<'_>,
        event: u8,
    ) -> Poll<(u16, u64, u16)> {
        self.poll_io_ready(cx, event != 1)
            .map(|result| match result {
                Ok((nbytes, flags)) => (SUCCESS, nbytes, flags),
                Err(error) => (socket_errno(error), 0, 0),
            })
    }

    pub(super) fn poll_io_ready(
        &mut self,
        cx: &mut Context<'_>,
        write: bool,
    ) -> Poll<io::Result<(u64, u16)>> {
        if !write {
            return self
                .poll_input(cx)
                .map_ok(|bytes| (bytes.len() as u64, u16::from(bytes.is_empty())));
        }
        if self.write_closed {
            return Poll::Ready(Ok((0, 1)));
        }
        ready!(self.writer().poll_flush(cx))?;
        let socket = match &self.io {
            Transport::Plain(stream) => stream.get_ref(),
            Transport::Tls(stream) => stream.get_ref().get_ref().0,
        };
        socket.poll_write_ready(cx).map_ok(|()| (0, 0))
    }
}
