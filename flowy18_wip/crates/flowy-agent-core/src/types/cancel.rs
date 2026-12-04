//! Cooperative cancellation token shared across turns, tool calls, and transports.

/// Cooperative cancellation for one turn, tool call, or provider request.
///
/// Thin wrapper over `tokio_util` so the loop can pass the same token to a
/// provider request; `race` keeps the tool-side helper shape.
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: tokio_util::sync::CancellationToken,
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl CancelToken {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: tokio_util::sync::CancellationToken::new(),
        }
    }

    /// Fire the cancellation; idempotent.
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    /// Derive a child token cancelled automatically when `self` is cancelled.
    ///
    /// Propagates synchronously if `self` is already cancelled while still
    /// allowing independent child cancellation (e.g. for per-call timeouts).
    #[must_use]
    pub fn child_token(&self) -> Self {
        Self {
            inner: self.inner.child_token(),
        }
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    /// Resolve as soon as the token is cancelled.
    pub async fn cancelled(&self) {
        self.inner.cancelled().await;
    }

    /// Run `fut` until the token fires; `None` means cancelled first.
    pub async fn race<T>(
        &self,
        fut: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        tokio::select! {
            () = self.cancelled() => None,
            value = fut => Some(value),
        }
    }

    /// The underlying token, for crates that speak `tokio_util` directly.
    #[must_use]
    pub fn inner(&self) -> tokio_util::sync::CancellationToken {
        self.inner.clone()
    }

    /// Adopt a token owned by another component (for example a loop signal).
    #[must_use]
    pub const fn from_inner(
        inner: tokio_util::sync::CancellationToken,
    ) -> Self {
        Self { inner }
    }
}
