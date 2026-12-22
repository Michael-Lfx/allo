//! One-way write revocation shared by every registry copy of one attempt.

use std::sync::{Arc, Mutex, MutexGuard};

use super::{GuardedWriteHook, PreparedWriteToken};

/// The lock covers just the file replacement. Preparing a backup, flushing
/// temporary bytes, and settling the WAL never block revocation.
#[derive(Clone, Debug, Default)]
pub struct WriteFence {
    revoked: Arc<Mutex<bool>>,
}

impl WriteFence {
    /// Once this returns no further rename can win for this attempt.
    /// Any replacement that already won still needs its WAL commit.
    pub fn revoke(&self) {
        *self.lock() = true;
    }

    #[must_use]
    pub fn is_revoked(&self) -> bool {
        *self.lock()
    }

    fn lock(&self) -> MutexGuard<'_, bool> {
        self.revoked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn permit(&self) -> Option<MutexGuard<'_, bool>> {
        let guard = self.lock();
        if *guard { None } else { Some(guard) }
    }

    /// Bind an existing backup hook (including one-shot approval tokens)
    /// to this attempt without changing the host's WAL protocol.
    #[must_use]
    pub fn guard(&self, hook: Option<GuardedWriteHook>) -> GuardedWriteHook {
        let fence = self.clone();
        Arc::new(move |path| {
            if fence.is_revoked() {
                return Err("write attempt revoked".into());
            }
            let inner = hook.as_ref().map(|begin| begin(path)).transpose()?;
            Ok(Box::new(FencedWrite {
                fence: fence.clone(),
                inner,
            }))
        })
    }
}

struct FencedWrite {
    fence: WriteFence,
    inner: Option<Box<dyn PreparedWriteToken>>,
}

impl PreparedWriteToken for FencedWrite {
    fn write_fence(&self) -> Option<&WriteFence> {
        Some(&self.fence)
    }

    fn commit(self: Box<Self>, bytes: &[u8]) -> Result<(), String> {
        self.inner.map_or(Ok(()), |token| token.commit(bytes))
    }

    fn abort(self: Box<Self>, reason: &str) -> Result<(), String> {
        self.inner.map_or(Ok(()), |token| token.abort(reason))
    }
}
