use std::cell::RefCell;
use std::future::{Future, poll_fn};
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, RawFd};
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use wasmd_net::Stream;

/// Single-threaded reactor for one top-level future using this client's I/O.
/// Outside the task poll, the guest yields through WASI poll_oneoff.
#[derive(Default)]
pub struct Network {
    interests: RefCell<Vec<(RawFd, wasi::Eventtype)>>,
}

impl Network {
    pub fn run<T>(
        &self,
        timeout: Duration,
        future: impl Future<Output = io::Result<T>>,
    ) -> io::Result<T> {
        let mut future = pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        let start = Instant::now();
        loop {
            self.interests.borrow_mut().clear();
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
            let interests = self.interests.borrow();
            if interests.is_empty() {
                return Err(io::Error::other(
                    "pending task did not register network I/O",
                ));
            }
            wasmd_net::wait(&interests, timeout.saturating_sub(start.elapsed()))?;
        }
    }

    async fn transfer(
        &self,
        fd: RawFd,
        event: wasi::Eventtype,
        mut op: impl FnMut() -> io::Result<usize>,
    ) -> io::Result<usize> {
        poll_fn(|_| match op() {
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                self.interests.borrow_mut().push((fd, event));
                Poll::Pending
            }
            Ok(0) => Poll::Ready(Err(ErrorKind::UnexpectedEof.into())),
            result => Poll::Ready(result),
        })
        .await
    }

    pub(crate) async fn read(&self, stream: &mut Stream, mut output: &mut [u8]) -> io::Result<()> {
        while !output.is_empty() {
            let n = self
                .transfer(stream.as_raw_fd(), wasi::EVENTTYPE_FD_READ, || {
                    stream.try_read(output)
                })
                .await?;
            output = &mut output[n..];
        }
        Ok(())
    }

    pub(crate) async fn write(&self, stream: &mut Stream, mut input: &[u8]) -> io::Result<()> {
        while !input.is_empty() {
            let n = self
                .transfer(stream.as_raw_fd(), wasi::EVENTTYPE_FD_WRITE, || {
                    stream.try_write(input)
                })
                .await?;
            input = &input[n..];
        }
        Ok(())
    }
}
