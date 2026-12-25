//! Per-root host execution authority guard wired into [`super::WorkPoolCoordinator`].

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use flowy_agent_store::{
    BootId, HostExecutionLease, RuntimeStore, StoreError, StoreResult,
};

use crate::handle::lock;

/// Owns the exclusive `<root>/runtime.sqlite-exec.lock` lease and lifecycle flags
/// for one [`super::WorkPoolCoordinator`] instance.
pub(super) struct ExecutionAuthorityGate {
    lease: Mutex<Option<HostExecutionLease>>,
    denied: AtomicBool,
    unclean_prev_host: AtomicBool,
}

impl ExecutionAuthorityGate {
    pub(super) const fn new(lease: Option<HostExecutionLease>) -> Self {
        Self {
            lease: Mutex::new(lease),
            denied: AtomicBool::new(false),
            unclean_prev_host: AtomicBool::new(false),
        }
    }

    pub(super) fn acquire_for_root(
        &self,
        root: &Path,
        existing_store: Option<&RuntimeStore>,
    ) -> StoreResult<()> {
        if self.denied.load(Ordering::Acquire) {
            return Err(StoreError::ExecutionAuthorityRequired {
                reason: "execution host authority was revoked or closed; refusing to re-acquire"
                    .to_owned(),
            });
        }
        if lock(&self.lease).is_some() {
            return Ok(());
        }
        let db_path = root.join("runtime.sqlite");
        let lease = match HostExecutionLease::acquire_for_db(
            &db_path,
            BootId::generate(),
        ) {
            Ok(lease) => lease,
            Err(err) => {
                self.denied.store(true, Ordering::Release);
                return Err(err);
            }
        };
        *lock(&self.lease) = Some(lease);
        self.denied.store(false, Ordering::Release);
        if let Some(store) = existing_store {
            self.bind_to_store(store)?;
        }
        Ok(())
    }

    /// Hold the lease through one short store operation. The callback cannot
    /// acquire pool locks or perform work outside the store.
    pub(super) fn with_lease<T>(
        &self,
        action: impl FnOnce(&HostExecutionLease) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let guard = lock(&self.lease);
        let lease =
            guard
                .as_ref()
                .filter(|_| !self.is_denied())
                .ok_or_else(|| StoreError::ExecutionAuthorityRequired {
                    reason: "execution authority revoked or closed".to_owned(),
                })?;
        let result = action(lease);
        drop(guard);
        result
    }

    pub(super) fn has_authority(&self) -> bool {
        !self.denied.load(Ordering::Acquire) && lock(&self.lease).is_some()
    }

    pub(super) fn is_denied(&self) -> bool {
        self.denied.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn observed_unclean_prev_host(&self) -> bool {
        self.unclean_prev_host.load(Ordering::Acquire)
    }

    pub(super) fn ensure_authority(
        &self,
        root: &Path,
        existing_store: Option<&RuntimeStore>,
    ) -> Result<(), &'static str> {
        if self.denied.load(Ordering::Acquire) {
            return Err("notice.session_storage_failed");
        }
        if lock(&self.lease).is_some() {
            return Ok(());
        }
        self.acquire_for_root(root, existing_store).map_err(|err| {
            tracing::error!(
                target: "flowy.storage",
                root = %root.display(),
                error = %err,
                "execution host authority denied"
            );
            "notice.session_storage_failed"
        })
    }

    pub(super) fn bind_to_store(
        &self,
        store: &RuntimeStore,
    ) -> StoreResult<()> {
        if self.denied.load(Ordering::Acquire) {
            return Err(StoreError::ExecutionAuthorityRequired {
                reason:
                    "host execution authority denied; refusing to bind store"
                        .to_owned(),
            });
        }
        let mut guard = lock(&self.lease);
        let unclean = if let Some(lease) = guard.as_mut()
            && lease.bound_host_epoch().is_none()
        {
            lease.bind_store(store)?.unclean_prev_host
        } else {
            false
        };
        drop(guard);
        if unclean {
            self.unclean_prev_host.store(true, Ordering::Release);
        }
        Ok(())
    }

    pub(super) fn mark_clean_exit(
        &self,
        store: Option<&RuntimeStore>,
    ) -> StoreResult<()> {
        self.denied.store(true, Ordering::Release);
        let lease = lock(&self.lease).take();
        if let (Some(lease), Some(store)) = (lease, store) {
            lease.mark_clean_exit(store)?;
        }
        Ok(())
    }

    /// Permanently revokes new execution admissions on this host without
    /// releasing `<db>-exec.lock` or marking `clean_exit` (used when graceful
    /// shutdown timed out while turns were still active, preventing concurrent
    /// takeover until those turns/runtime actually exit).
    pub(super) fn revoke_without_releasing_lock(&self) {
        self.denied.store(true, Ordering::Release);
    }

    pub(super) fn release_on_drop(&self) {
        self.denied.store(true, Ordering::Release);
        drop(lock(&self.lease).take());
    }
}
