//! A reader that fails, instead of silently stopping, once a byte limit is
//! crossed.
//!
//! `AsyncReadExt::take(limit)` reports a clean EOF at the limit, which would
//! turn an oversized response into a truncated but apparently successful one.
//! Here, reading one byte past the limit is an error and raises a shared flag,
//! so the caller can tell "too large" from any other read failure even when a
//! decoder in between rewraps the I/O error.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, ReadBuf};

/// Set to `true` by any [`BoundedReader`] that crossed its limit.
pub type LimitFlag = Arc<AtomicBool>;

#[derive(Debug)]
struct LimitExceeded;

impl std::fmt::Display for LimitExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("byte limit exceeded")
    }
}

impl std::error::Error for LimitExceeded {}

/// Passes bytes through and errors once more than `limit` bytes were read.
#[derive(Debug)]
pub struct BoundedReader<R> {
    inner: R,
    limit: u64,
    read: u64,
    flag: LimitFlag,
}

impl<R> BoundedReader<R> {
    #[must_use]
    pub const fn new(inner: R, limit: u64, flag: LimitFlag) -> Self {
        Self {
            inner,
            limit,
            read: 0,
            flag,
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for BoundedReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let before = buf.filled().len();
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let delta = buf.filled().len() - before;
                let delta = u64::try_from(delta).unwrap_or(u64::MAX);
                this.read = this.read.saturating_add(delta);
                if this.read > this.limit {
                    this.flag.store(true, Ordering::Release);
                    // An `AsyncRead` that returns an error must leave the buffer
                    // untouched, so drop the bytes that crossed the limit.
                    buf.set_filled(before);
                    return Poll::Ready(Err(io::Error::other(LimitExceeded)));
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}
