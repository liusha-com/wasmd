use super::{timing::Retry, TlsConfig};
use crate::{error::Result, options::ServerAddress};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub(crate) const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) enum AsyncStream {
    Null,
    Connected {
        socket: wasmd_net::Stream,
        read: Retry,
        write: Retry,
    },
}

impl AsyncStream {
    pub(crate) async fn connect(
        address: ServerAddress,
        tls: Option<&TlsConfig>,
        timeout: Duration,
        socket_timeout: Option<Duration>,
    ) -> Result<Self> {
        let stream = wasmd_net::Stream::connect(
            &address.host(),
            address.port().unwrap_or(27017),
            tls.is_some(),
            timeout,
        )?;
        Ok(Self::Connected {
            socket: stream,
            read: Retry::new(socket_timeout),
            write: Retry::new(socket_timeout),
        })
    }
}

impl AsyncRead for AsyncStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self::Connected { socket, read, .. } = self.as_mut().get_mut() else {
            return Poll::Ready(Err(io::ErrorKind::NotConnected.into()));
        };
        let count = std::task::ready!(read.poll(cx, socket.try_read(buf.initialize_unfilled())))?;
        buf.advance(count);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for AsyncStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self::Connected { socket, write, .. } = self.as_mut().get_mut() else {
            return Poll::Ready(Err(io::ErrorKind::NotConnected.into()));
        };
        write.poll(cx, socket.try_write(buf))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        *self.get_mut() = Self::Null;
        Poll::Ready(Ok(()))
    }
}
