use std::{
    future::Future,
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::time::{self, Instant, Interval, MissedTickBehavior, Sleep};

pub(crate) fn maintenance_interval(period: Duration) -> Interval {
    let mut interval = time::interval(period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    interval
}

// The current-thread guest runtime cannot register WASI descriptors with
// Tokio's native reactor. Keep one timer per blocked direction across polls.
#[derive(Debug)]
pub(crate) struct Retry {
    timeout: Option<Duration>,
    blocked: Option<Blocked>,
}

#[derive(Debug)]
struct Blocked {
    timer: Pin<Box<Sleep>>,
    delay_ms: u64,
    deadline: Option<Instant>,
}

impl Retry {
    pub(crate) fn new(timeout: Option<Duration>) -> Self {
        Self {
            timeout: timeout.filter(|value| !value.is_zero()),
            blocked: None,
        }
    }

    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        result: io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        // Check the actual socket first. Data may have arrived during a long
        // pause between requests, and no timer runs on an idle pooled socket.
        if !matches!(&result, Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
            self.blocked = None;
            return Poll::Ready(result);
        }
        let now = Instant::now();
        let wait = self.blocked.get_or_insert_with(|| Blocked {
            timer: Box::pin(time::sleep_until(now + Duration::from_millis(1))),
            delay_ms: 1,
            deadline: self.timeout.and_then(|duration| now.checked_add(duration)),
        });
        if wait.deadline.is_some_and(|deadline| now >= deadline) {
            self.blocked = None;
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        if wait.timer.as_mut().poll(cx).is_ready() {
            wait.delay_ms = (wait.delay_ms * 2).min(32);
            let next = now + Duration::from_millis(wait.delay_ms);
            wait.timer
                .as_mut()
                .reset(wait.deadline.map_or(next, |deadline| deadline.min(next)));
            if wait.timer.as_mut().poll(cx).is_ready() {
                cx.waker().wake_by_ref();
            }
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::poll_fn, task::Waker};

    fn stalled() -> io::Result<usize> {
        Err(io::ErrorKind::WouldBlock.into())
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn maintenance_skips_an_hour_of_missed_ticks() {
        let mut ticks = maintenance_interval(Duration::from_millis(500));
        let start = ticks.tick().await;
        time::advance(Duration::from_secs(3600)).await;
        ticks.tick().await;
        assert!(ticks.tick().await >= start + Duration::from_secs(3600));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stalled_io_wakes_at_deadline_even_during_backoff() {
        let limit = Duration::from_millis(40);
        let mut retry = Retry::new(Some(limit));
        let start = Instant::now();
        let error = poll_fn(|cx| retry.poll(cx, stalled())).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!((limit..=limit + Duration::from_millis(1)).contains(&start.elapsed()));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn progress_restarts_only_its_own_direction() {
        let mut cx = Context::from_waker(Waker::noop());
        let limit = Duration::from_millis(10);
        let mut read = Retry::new(Some(limit));
        let mut write = Retry::new(Some(limit));
        assert!(read.poll(&mut cx, stalled()).is_pending());
        assert!(write.poll(&mut cx, stalled()).is_pending());
        time::advance(limit / 2).await;
        assert!(matches!(read.poll(&mut cx, Ok(3)), Poll::Ready(Ok(3))));
        assert!(read.poll(&mut cx, stalled()).is_pending());
        time::advance(limit / 2).await;
        assert!(read.poll(&mut cx, stalled()).is_pending());
        assert!(matches!(write.poll(&mut cx, stalled()), Poll::Ready(Err(e))
            if e.kind() == io::ErrorKind::TimedOut));
        // Ready bytes win even if the runtime was paused past the deadline.
        time::advance(limit).await;
        assert!(matches!(read.poll(&mut cx, Ok(1)), Poll::Ready(Ok(1))));
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn no_timeout_by_default_or_when_zero() {
        let mut cx = Context::from_waker(Waker::noop());
        for limit in [None, Some(Duration::ZERO)] {
            let mut retry = Retry::new(limit);
            assert!(retry.poll(&mut cx, stalled()).is_pending());
            time::advance(Duration::from_secs(3600)).await;
            assert!(retry.poll(&mut cx, stalled()).is_pending());
            assert!(matches!(retry.poll(&mut cx, Ok(0)), Poll::Ready(Ok(0))));
        }
    }
}
