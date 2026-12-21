//! Standalone GPUI OTA update controller entity (`OtaController`) and event
//! contract (`OtaEvent`) isolated from the top-level app shell.

mod about_view;
mod stage2;

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_ota::{
    BeginUpdateDownload, DownloadProgress, ReadyPackage, TakeReadyError,
    UpdateError, UpdatePackageCache,
};
use gpui::{Context, EventEmitter, Task};

pub(in crate::app) use about_view::{
    AboutSettingsAction, AboutSettingsActionHandler, AboutSettingsView,
};
#[cfg(test)]
use stage2::TestInstallHook;
use stage2::{
    InstallHandoff, OtaJob, OtaOutcome, SlotRollbackGuard, capture_update,
    run_job_guarded, run_stage2_handoff,
};

#[derive(Debug, Clone)]
pub(in crate::app) enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        notes: Option<String>,
    },
    Downloading {
        version: String,
        received: u64,
        total: Option<u64>,
    },
    Ready {
        version: String,
    },
    Installing,
    Failed {
        key: &'static str,
    },
}

/// Host-visible notifications and lifecycle events emitted by [`OtaController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum OtaEvent {
    StatusChanged,
    MarkNotificationRead {
        version: String,
    },
    SyncNotification,
    NotifyUpdate {
        kind: flowy_shell::NotifyKind,
        version: String,
    },
    /// Emitted once Stage-2 post-exit handoff succeeded and requested quit.
    /// The handoff runner invokes `cx.quit()` directly so subscribers only
    /// need to observe this for telemetry or test assertions.
    RequestAppQuit,
}

pub(in crate::app) struct OtaController {
    status: UpdateStatus,
    cache: Arc<UpdatePackageCache>,
    error_detail: Option<String>,
    task: Option<Task<()>>,
    checked: bool,
    generation: u64,
    store_root: PathBuf,
    /// Retained Stage-1 result if Stage-2 detached launcher spawn failed, so
    /// retrying the same version skips repeating the on-disk bundle/`AppImage`
    /// swap on macOS/Linux.
    pending_handoff: Option<(String, InstallHandoff)>,
    #[cfg(test)]
    test_install_hook: Option<TestInstallHook>,
    #[cfg(test)]
    quit_requests: usize,
}

impl EventEmitter<OtaEvent> for OtaController {}

impl fmt::Debug for OtaController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OtaController")
            .field("status", &self.status)
            .field("error_detail", &self.error_detail)
            .field("checked", &self.checked)
            .field("generation", &self.generation)
            .field("has_pending_handoff", &self.pending_handoff.is_some())
            .finish_non_exhaustive()
    }
}

impl OtaController {
    #[must_use]
    pub(in crate::app) fn new(store_root: PathBuf) -> Self {
        Self {
            status: UpdateStatus::Idle,
            cache: Arc::new(UpdatePackageCache::default()),
            error_detail: None,
            task: None,
            checked: false,
            generation: 0,
            store_root,
            pending_handoff: None,
            #[cfg(test)]
            test_install_hook: None,
            #[cfg(test)]
            quit_requests: 0,
        }
    }

    pub(in crate::app) fn reset(&mut self) {
        // OTA updates are machine-wide, not account-scoped. Never abandon an
        // in-flight install or a retained Stage-1/Stage-2 handoff across sign-out.
        if matches!(self.status, UpdateStatus::Installing)
            || self.pending_handoff.is_some()
        {
            self.checked = false;
            return;
        }
        let next_generation = self.generation.wrapping_add(1);
        let store_root = self.store_root.clone();
        *self = Self::new(store_root);
        self.generation = next_generation;
    }

    #[must_use]
    pub(in crate::app) const fn status(&self) -> &UpdateStatus {
        &self.status
    }

    #[must_use]
    pub(in crate::app) const fn error_detail(&self) -> Option<&str> {
        match &self.error_detail {
            Some(detail) => Some(detail.as_str()),
            None => None,
        }
    }

    #[must_use]
    pub(in crate::app) const fn checked(&self) -> bool {
        self.checked
    }

    pub(in crate::app) const fn set_checked(&mut self, checked: bool) {
        self.checked = checked;
    }

    pub(in crate::app) fn start_update_check(
        &mut self,
        locale: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if crate::brand::is_windows_package() {
            return;
        }
        if matches!(
            self.status,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing
        ) {
            return;
        }
        self.status = UpdateStatus::Checking;
        self.error_detail = None;
        cx.emit(OtaEvent::StatusChanged);
        cx.notify();
        self.spawn_ota(locale, cx, OtaJob::Check);
    }

    pub(in crate::app) fn start_update_download(
        &mut self,
        locale: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if crate::brand::is_windows_package() {
            return;
        }
        let UpdateStatus::Available { version, .. } = &self.status else {
            return;
        };
        let version = version.clone();
        cx.emit(OtaEvent::MarkNotificationRead {
            version: version.clone(),
        });
        match self
            .cache
            .begin_download(&version, ReadyPackage::retained_len)
        {
            Ok(BeginUpdateDownload::AlreadyReady { retained_len }) => {
                self.status = UpdateStatus::Ready {
                    version: version.clone(),
                };
                self.error_detail = None;
                capture_update("update_already_ready", &version, |props| {
                    props.insert(
                        "already_ready".into(),
                        serde_json::Value::Bool(true),
                    );
                    props.insert(
                        "bytes_total".into(),
                        serde_json::Value::from(retained_len),
                    );
                });
                cx.emit(OtaEvent::SyncNotification);
                cx.emit(OtaEvent::StatusChanged);
                cx.notify();
            }
            Ok(
                BeginUpdateDownload::Start
                | BeginUpdateDownload::StartReplacingReady { .. },
            ) => {
                self.status = UpdateStatus::Downloading {
                    version: version.clone(),
                    received: 0,
                    total: None,
                };
                self.error_detail = None;
                self.pending_handoff = None;
                capture_update("update_download_start", &version, |_| {});
                cx.emit(OtaEvent::StatusChanged);
                cx.notify();
                self.spawn_ota(locale, cx, OtaJob::Download { version });
            }
            Err(message) => {
                self.error_detail = Some(message);
                self.status = UpdateStatus::Failed {
                    key: "ota.err_busy",
                };
                cx.emit(OtaEvent::StatusChanged);
                cx.notify();
            }
        }
    }

    pub(in crate::app) fn start_update_install(
        &mut self,
        locale: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if crate::brand::is_windows_package() {
            return;
        }
        let UpdateStatus::Ready { version } = &self.status else {
            self.status = UpdateStatus::Failed {
                key: "ota.err_not_ready",
            };
            cx.emit(OtaEvent::StatusChanged);
            cx.notify();
            return;
        };
        let version = version.clone();
        match self.cache.take_ready(&version) {
            Ok(package) => {
                cx.emit(OtaEvent::MarkNotificationRead {
                    version: version.clone(),
                });
                self.error_detail = None;
                self.status = UpdateStatus::Installing;
                cx.emit(OtaEvent::StatusChanged);
                cx.notify();
                if let Some((pending_version, handoff)) =
                    self.pending_handoff.take()
                    && pending_version == version
                {
                    self.spawn_install_handoff(cx, version, package, handoff);
                    return;
                }
                self.spawn_ota(locale, cx, OtaJob::Install { package });
            }
            Err(TakeReadyError::NotRetained { .. }) => {
                self.status = UpdateStatus::Failed {
                    key: "ota.err_not_ready",
                };
                cx.emit(OtaEvent::StatusChanged);
                cx.notify();
            }
            Err(error) => {
                self.error_detail = Some(error.message());
                self.status = UpdateStatus::Failed {
                    key: "ota.err_busy",
                };
                cx.emit(OtaEvent::StatusChanged);
                cx.notify();
            }
        }
    }

    fn spawn_install_handoff(
        &mut self,
        cx: &Context<'_, Self>,
        version: String,
        package: ReadyPackage,
        handoff: InstallHandoff,
    ) {
        let cache = Arc::clone(&self.cache);
        self.task = Some(cx.spawn(async move |weak, cx| {
            run_stage2_handoff(weak, cx, cache, version, package, handoff)
                .await;
        }));
    }

    fn spawn_ota(
        &mut self,
        locale: &str,
        cx: &mut Context<'_, Self>,
        job: OtaJob,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let locale = locale.to_owned();
        let data_dir = self.store_root.clone();
        let cache = Arc::clone(&self.cache);
        let outcome_slot: Arc<Mutex<Option<OtaOutcome>>> =
            Arc::new(Mutex::new(None));
        let progress_slot: Arc<Mutex<Option<DownloadProgress>>> =
            Arc::new(Mutex::new(None));
        let outcome_writer = Arc::clone(&outcome_slot);
        let progress_writer = Arc::clone(&progress_slot);
        let progress_counters = cache.progress_counters();
        #[cfg(test)]
        let test_install_hook = self.test_install_hook.clone();

        let rollback_guard =
            SlotRollbackGuard::for_job(Arc::clone(&cache), &job);
        let worker_cache = Arc::clone(&cache);
        let worker = std::thread::Builder::new()
            .name("flowy-ota".into())
            .spawn(move || {
                let outcome = run_job_guarded(
                    job,
                    data_dir,
                    locale,
                    worker_cache,
                    progress_writer,
                    progress_counters,
                    #[cfg(test)]
                    test_install_hook,
                );
                if let Ok(mut guard) = outcome_writer.lock() {
                    *guard = Some(outcome);
                }
            });
        match worker {
            Ok(_) => {
                // Worker thread owns slot lifecycle now.
                rollback_guard.disarm();
            }
            Err(error) => {
                // Thread spawn failed before worker started: roll back cache
                // immediately and surface error without leaving a 40ms poller.
                let outcome = rollback_guard.fail_spawn(&error.to_string());
                self.task = None;
                self.apply_ota_outcome(outcome, cx);
                cx.notify();
                return;
            }
        }
        self.task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                if weak.upgrade().is_none() {
                    break;
                }
                if let Some(progress) =
                    progress_slot.lock().ok().and_then(|mut guard| guard.take())
                {
                    let updated = weak.update(cx, |ota, cx| {
                        if ota.generation != generation {
                            return;
                        }
                        if let UpdateStatus::Downloading {
                            received,
                            total,
                            ..
                        } = &mut ota.status
                        {
                            *received = progress.received;
                            *total = progress.total;
                            cx.emit(OtaEvent::StatusChanged);
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
                }
                let outcome =
                    outcome_slot.lock().ok().and_then(|mut guard| guard.take());
                let Some(outcome) = outcome else {
                    continue;
                };
                match outcome {
                    OtaOutcome::InstallPrepared {
                        version,
                        package,
                        handoff,
                    } => {
                        run_stage2_handoff(
                            weak, cx, cache, version, package, handoff,
                        )
                        .await;
                    }
                    other => {
                        let _ = weak.update(cx, |ota, cx| {
                            if ota.generation != generation {
                                return;
                            }
                            ota.apply_ota_outcome(other, cx);
                            cx.notify();
                        });
                    }
                }
                break;
            }
        }));
    }

    fn apply_install_error(&mut self, error: &UpdateError) {
        self.error_detail = Some(error.to_string());
        let key = match error {
            UpdateError::InstallBlocked(key) => *key,
            other => other.key(),
        };
        let status = self.cache.status();
        self.status = if status.state == "ready" {
            UpdateStatus::Ready {
                version: status.version.unwrap_or_default(),
            }
        } else {
            UpdateStatus::Failed { key }
        };
    }

    fn apply_ota_outcome(
        &mut self,
        outcome: OtaOutcome,
        cx: &mut Context<'_, Self>,
    ) {
        match outcome {
            OtaOutcome::Checked(Ok(None)) => {
                self.status = UpdateStatus::UpToDate;
                cx.emit(OtaEvent::StatusChanged);
            }
            OtaOutcome::Checked(Ok(Some(update))) => {
                let version = update.version.clone();
                self.status = UpdateStatus::Available {
                    version: update.version,
                    notes: update.notes,
                };
                cx.emit(OtaEvent::SyncNotification);
                cx.emit(OtaEvent::NotifyUpdate {
                    kind: flowy_shell::NotifyKind::Available,
                    version,
                });
                cx.emit(OtaEvent::StatusChanged);
            }
            OtaOutcome::Checked(Err(error))
            | OtaOutcome::Downloaded(Err(error)) => {
                self.error_detail = Some(error.to_string());
                self.status = UpdateStatus::Failed { key: error.key() };
                cx.emit(OtaEvent::StatusChanged);
            }
            OtaOutcome::Downloaded(Ok(version)) => {
                capture_update("update_download_ready", &version, |props| {
                    props.insert(
                        "phase".into(),
                        serde_json::Value::String("ready".into()),
                    );
                });
                self.status = UpdateStatus::Ready {
                    version: version.clone(),
                };
                cx.emit(OtaEvent::NotifyUpdate {
                    kind: flowy_shell::NotifyKind::Ready,
                    version,
                });
                cx.emit(OtaEvent::SyncNotification);
                cx.emit(OtaEvent::StatusChanged);
            }
            OtaOutcome::InstallFailed(error) => {
                self.apply_install_error(&error);
                cx.emit(OtaEvent::StatusChanged);
            }
            OtaOutcome::InstallPrepared { .. } => {
                // Handled directly in `spawn_ota` outside `AppCell` borrow.
            }
        }
    }

    fn finish_stage2_handoff_ok(&mut self, cx: &mut Context<'_, Self>) {
        self.pending_handoff = None;
        self.error_detail = None;
        self.status = UpdateStatus::Installing;
        #[cfg(test)]
        {
            self.quit_requests += 1;
        }
        cx.emit(OtaEvent::StatusChanged);
        cx.emit(OtaEvent::RequestAppQuit);
        cx.notify();
        cx.quit();
    }

    fn finish_stage2_handoff_err(
        &mut self,
        version: String,
        handoff: InstallHandoff,
        error: &UpdateError,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_handoff = Some((version, handoff));
        self.apply_install_error(error);
        cx.emit(OtaEvent::StatusChanged);
        cx.notify();
    }
}
