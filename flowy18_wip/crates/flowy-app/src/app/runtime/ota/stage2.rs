//! OTA background worker jobs, cache slot rollback guards, Stage-2 detached
//! post-exit handoff execution, telemetry enrichment, and formatting helpers.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use flowy_ota::{
    AvailableUpdate, DownloadProgress, PreparedInstall, ReadyPackage,
    UpdateError, UpdatePackageCache, Updater,
};

use super::OtaController;

#[cfg(test)]
pub(super) type TestHandoffFn =
    Arc<dyn Fn(u32) -> Result<(), UpdateError> + Send + Sync + 'static>;

#[cfg(test)]
pub(super) type TestInstallHook = Arc<
    dyn Fn(&ReadyPackage) -> Result<TestHandoffFn, UpdateError>
        + Send
        + Sync
        + 'static,
>;

pub(super) enum OtaJob {
    Check,
    Download { version: String },
    Install { package: ReadyPackage },
}

#[derive(Clone, Copy)]
enum OtaJobKind {
    Check,
    Download,
    Install,
}

#[derive(Clone)]
pub(super) enum InstallHandoff {
    Real(PreparedInstall),
    #[cfg(test)]
    Mock(TestHandoffFn),
}

impl InstallHandoff {
    fn spawn_after_exit(&self, parent_pid: u32) -> Result<(), UpdateError> {
        match self {
            Self::Real(prepared) => prepared.spawn_after_exit(parent_pid),
            #[cfg(test)]
            Self::Mock(handler) => handler(parent_pid),
        }
    }
}

/// Runs Stage 2 (spawning the detached PID-waiting relauncher/installer)
/// outside any GPUI `AppCell` borrow, guarding `UpdatePackageCache` against
/// cancellation/drop/panic and ensuring `cx.quit()` still fires if the
/// controller entity dropped while the detached waiter was already launched.
#[allow(clippy::future_not_send)]
pub(super) async fn run_stage2_handoff(
    weak: gpui::WeakEntity<OtaController>,
    cx: &mut gpui::AsyncApp,
    cache: Arc<UpdatePackageCache>,
    version: String,
    package: ReadyPackage,
    handoff: InstallHandoff,
) {
    let stage2_guard =
        SlotRollbackGuard::for_install(Arc::clone(&cache), package);
    // Do not launch a detached relauncher if the controller already dropped
    // before Stage 2 started; dropping `stage2_guard` restores the cache slot.
    if weak.upgrade().is_none() {
        return;
    }
    let parent_pid = std::process::id();
    let handoff_for_bg = handoff.clone();
    // Run `Command::spawn()` outside any `AppCell` borrow to prevent Win32
    // `CreateProcessW` message-loop re-entrancy double-borrow panics.
    let spawn_result = cx
        .background_executor()
        .spawn(async move {
            if let Ok(result) = catch_unwind(AssertUnwindSafe(move || {
                handoff_for_bg.spawn_after_exit(parent_pid)
            })) {
                result
            } else {
                tracing::error!(
                    target: "flowy.ota",
                    "OTA post-exit handoff launcher panicked"
                );
                Err(UpdateError::Install(
                    "update handoff launcher panicked".into(),
                ))
            }
        })
        .await;

    match spawn_result {
        Ok(()) => {
            stage2_guard.disarm();
            cache.finish_install(&version);
            let updated = weak.update(cx, |ota, cx| {
                ota.finish_stage2_handoff_ok(cx);
            });
            if updated.is_err() {
                // The detached waiter is already live waiting on our PID;
                // under `QuitMode::Explicit`, still request process quit so
                // the waiter is not stranded for 30s.
                cx.update(|cx| cx.quit());
            }
        }
        Err(error) => {
            // Drop guard first so `cache.status()` reflects `ready` inside
            // `apply_install_error`, and retain `handoff` so retrying this
            // version skips repeating Stage 1's on-disk bundle/`AppImage` swap.
            drop(stage2_guard);
            let _ = weak.update(cx, |ota, cx| {
                ota.finish_stage2_handoff_err(version, handoff, &error, cx);
            });
        }
    }
}

pub(super) enum OtaOutcome {
    Checked(Result<Option<AvailableUpdate>, UpdateError>),
    Downloaded(Result<String, UpdateError>),
    InstallPrepared {
        version: String,
        package: ReadyPackage,
        handoff: InstallHandoff,
    },
    InstallFailed(UpdateError),
}

enum RollbackSlot {
    None,
    Download { version: String },
    Install { package: ReadyPackage },
}

/// Ensures `UpdatePackageCache` never leaks in `Downloading` or `Installing`
/// if worker creation fails, the async task is cancelled, or an OTA thread
/// panics.
pub(super) struct SlotRollbackGuard {
    cache: Arc<UpdatePackageCache>,
    slot: RollbackSlot,
}

impl SlotRollbackGuard {
    pub(super) fn for_job(
        cache: Arc<UpdatePackageCache>,
        job: &OtaJob,
    ) -> Self {
        let slot = match job {
            OtaJob::Check => RollbackSlot::None,
            OtaJob::Download { version } => RollbackSlot::Download {
                version: version.clone(),
            },
            OtaJob::Install { package } => RollbackSlot::Install {
                package: package.clone(),
            },
        };
        Self { cache, slot }
    }

    const fn for_download(
        cache: Arc<UpdatePackageCache>,
        version: String,
    ) -> Self {
        Self {
            cache,
            slot: RollbackSlot::Download { version },
        }
    }

    const fn for_install(
        cache: Arc<UpdatePackageCache>,
        package: ReadyPackage,
    ) -> Self {
        Self {
            cache,
            slot: RollbackSlot::Install { package },
        }
    }

    const fn install_package(&self) -> Option<&ReadyPackage> {
        match &self.slot {
            RollbackSlot::Install { package } => Some(package),
            RollbackSlot::None | RollbackSlot::Download { .. } => None,
        }
    }

    pub(super) fn disarm(mut self) {
        self.slot = RollbackSlot::None;
    }

    fn take_install_package(mut self) -> Option<ReadyPackage> {
        match std::mem::replace(&mut self.slot, RollbackSlot::None) {
            RollbackSlot::Install { package } => Some(package),
            other => {
                self.slot = other;
                None
            }
        }
    }

    pub(super) fn fail_spawn(mut self, message: &str) -> OtaOutcome {
        let error = UpdateError::Install(format!(
            "failed to start update worker: {message}"
        ));
        match std::mem::replace(&mut self.slot, RollbackSlot::None) {
            RollbackSlot::None => OtaOutcome::Checked(Err(error)),
            RollbackSlot::Download { version } => {
                self.cache.cancel_download(&version);
                OtaOutcome::Downloaded(Err(error))
            }
            RollbackSlot::Install { package } => {
                self.cache.restore_ready(package.version.clone(), package);
                OtaOutcome::InstallFailed(error)
            }
        }
    }
}

impl Drop for SlotRollbackGuard {
    fn drop(&mut self) {
        match std::mem::replace(&mut self.slot, RollbackSlot::None) {
            RollbackSlot::None => {}
            RollbackSlot::Download { version } => {
                self.cache.cancel_download(&version);
            }
            RollbackSlot::Install { package } => {
                self.cache.restore_ready(package.version.clone(), package);
            }
        }
    }
}

fn panic_outcome(job_kind: OtaJobKind) -> OtaOutcome {
    let error = UpdateError::Install("update worker panicked".into());
    match job_kind {
        OtaJobKind::Check => OtaOutcome::Checked(Err(error)),
        OtaJobKind::Download => OtaOutcome::Downloaded(Err(error)),
        OtaJobKind::Install => OtaOutcome::InstallFailed(error),
    }
}

pub(super) fn run_job_guarded(
    job: OtaJob,
    data_dir: PathBuf,
    locale: String,
    cache: Arc<UpdatePackageCache>,
    progress: Arc<Mutex<Option<DownloadProgress>>>,
    counters: Arc<flowy_ota::DownloadProgressCounters>,
    #[cfg(test)] test_install_hook: Option<TestInstallHook>,
) -> OtaOutcome {
    let job_kind = match &job {
        OtaJob::Check => OtaJobKind::Check,
        OtaJob::Download { .. } => OtaJobKind::Download,
        OtaJob::Install { .. } => OtaJobKind::Install,
    };
    let result = catch_unwind(AssertUnwindSafe(move || {
        run_job(
            job,
            data_dir,
            locale,
            cache,
            progress,
            counters,
            #[cfg(test)]
            test_install_hook,
        )
    }));
    if let Ok(outcome) = result {
        outcome
    } else {
        tracing::error!(target: "flowy.ota", "OTA worker thread panicked");
        panic_outcome(job_kind)
    }
}

fn run_job(
    job: OtaJob,
    data_dir: PathBuf,
    locale: String,
    cache: Arc<UpdatePackageCache>,
    progress: Arc<Mutex<Option<DownloadProgress>>>,
    counters: Arc<flowy_ota::DownloadProgressCounters>,
    #[cfg(test)] test_install_hook: Option<TestInstallHook>,
) -> OtaOutcome {
    match job {
        OtaJob::Check => {
            let updater = match Updater::new(
                crate::brand::channel_config(),
                data_dir,
                Some(locale),
            ) {
                Ok(updater) => updater,
                Err(error) => return OtaOutcome::Checked(Err(error)),
            };
            OtaOutcome::Checked(updater.check())
        }
        OtaJob::Download { version } => {
            let guard = SlotRollbackGuard::for_download(
                Arc::clone(&cache),
                version.clone(),
            );
            let updater = match Updater::new(
                crate::brand::channel_config(),
                data_dir,
                Some(locale),
            ) {
                Ok(updater) => updater,
                Err(error) => return OtaOutcome::Downloaded(Err(error)),
            };
            let result = updater.download(&version, &mut |current| {
                counters.set(current.received, current.total);
                if let Ok(mut slot) = progress.lock() {
                    *slot = Some(current);
                }
            });
            match result {
                Ok(package) => match cache.finish_download(&version, package) {
                    Ok(()) => {
                        guard.disarm();
                        OtaOutcome::Downloaded(Ok(version))
                    }
                    Err(message) => {
                        OtaOutcome::Downloaded(Err(UpdateError::Busy(message)))
                    }
                },
                Err(error) => OtaOutcome::Downloaded(Err(error)),
            }
        }
        OtaJob::Install { package } => {
            let version = package.version.clone();
            let guard =
                SlotRollbackGuard::for_install(Arc::clone(&cache), package);
            let Some(pkg_ref) = guard.install_package() else {
                return OtaOutcome::InstallFailed(UpdateError::NotReady);
            };
            #[cfg(test)]
            if let Some(hook) = test_install_hook {
                return match hook(pkg_ref) {
                    Ok(handoff) => {
                        let Some(package) = guard.take_install_package() else {
                            return OtaOutcome::InstallFailed(
                                UpdateError::NotReady,
                            );
                        };
                        OtaOutcome::InstallPrepared {
                            version,
                            package,
                            handoff: InstallHandoff::Mock(handoff),
                        }
                    }
                    Err(error) => OtaOutcome::InstallFailed(error),
                };
            }
            let updater = match Updater::new(
                crate::brand::channel_config(),
                data_dir,
                Some(locale),
            ) {
                Ok(updater) => updater,
                Err(error) => return OtaOutcome::InstallFailed(error),
            };
            match updater.prepare_install(pkg_ref) {
                Ok(prepared) => {
                    let Some(package) = guard.take_install_package() else {
                        return OtaOutcome::InstallFailed(
                            UpdateError::NotReady,
                        );
                    };
                    OtaOutcome::InstallPrepared {
                        version,
                        package,
                        handoff: InstallHandoff::Real(prepared),
                    }
                }
                Err(error) => OtaOutcome::InstallFailed(error),
            }
        }
    }
}

pub(super) fn capture_update(
    name: &str,
    version: &str,
    enrich: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) {
    let Some(telemetry) = crate::telemetry() else {
        return;
    };
    let mut props = serde_json::Map::new();
    props.insert(
        "to_version".into(),
        serde_json::Value::String(version.to_owned()),
    );
    props.insert(
        "from_version".into(),
        serde_json::Value::String(env!("CARGO_PKG_VERSION").to_owned()),
    );
    enrich(&mut props);
    telemetry.capture(name, props);
}

pub(super) fn grouped(value: u64) -> String {
    let raw = value.to_string();
    let mut out = String::new();
    for (index, ch) in raw.chars().rev().enumerate() {
        if index > 0 && index.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::runtime::ota::{OtaController, OtaEvent, UpdateStatus};
    use gpui::{AppContext, Entity, TestAppContext};
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::time::Duration;

    fn temp_ota_root(tag: &str) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("flowy-ota-test-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed_ready_update(
        ota: &Entity<OtaController>,
        cx: &mut TestAppContext,
        root: &Path,
        version: &str,
        hook: TestInstallHook,
    ) {
        let pkg_path =
            root.join("updates").join(format!("package-{version}.bin"));
        std::fs::create_dir_all(pkg_path.parent().unwrap()).unwrap();
        std::fs::write(&pkg_path, b"verified-update").unwrap();
        let pkg = ReadyPackage::for_host_test(version, pkg_path);
        ota.update(cx, |ota, cx| {
            ota.checked = true;
            ota.test_install_hook = Some(hook);
            ota.cache
                .begin_download(version, ReadyPackage::retained_len)
                .unwrap();
            ota.cache.finish_download(version, pkg).unwrap();
            ota.status = UpdateStatus::Ready {
                version: version.to_owned(),
            };
            cx.notify();
        });
    }

    fn drain_ota_task(
        ota: &Entity<OtaController>,
        cx: &TestAppContext,
        done: impl Fn(&OtaController) -> bool,
    ) {
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(5));
            cx.background_executor
                .advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if ota.read_with(cx, |ota, _| done(ota)) {
                return;
            }
        }
    }

    #[gpui::test]
    fn install_handoff_finishes_cache_and_requests_main_thread_quit(
        cx: &mut TestAppContext,
    ) {
        let root = temp_ota_root("handoff-ok");
        let ota = cx.new(|_| OtaController::new(root.clone()));
        let observed_pid = Arc::new(AtomicU32::new(0));
        let observed_pid_clone = Arc::clone(&observed_pid);
        let quit_events = Arc::new(AtomicUsize::new(0));
        let quit_events_sub = Arc::clone(&quit_events);
        let _sub = cx.update(|cx| {
            cx.subscribe(&ota, move |_, event: &OtaEvent, _| {
                if *event == OtaEvent::RequestAppQuit {
                    quit_events_sub.fetch_add(1, Ordering::SeqCst);
                }
            })
        });
        seed_ready_update(
            &ota,
            cx,
            &root,
            "1.9.0",
            Arc::new(move |_| {
                let observed = Arc::clone(&observed_pid_clone);
                Ok(Arc::new(move |pid| {
                    observed.store(pid, Ordering::SeqCst);
                    Ok(())
                }))
            }),
        );

        ota.update(cx, |ota, cx| {
            ota.start_update_install("en-US", cx);
        });
        drain_ota_task(&ota, cx, |ota| ota.quit_requests > 0);

        ota.read_with(cx, |ota, _| {
            assert_eq!(ota.quit_requests, 1);
            assert_eq!(quit_events.load(Ordering::SeqCst), 1);
            assert_eq!(observed_pid.load(Ordering::SeqCst), std::process::id());
            assert_eq!(ota.cache.status().state, "empty");
            assert!(matches!(ota.status, UpdateStatus::Installing));
            assert!(ota.error_detail.is_none());
        });

        drop(ota);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn prepare_failure_restores_ready_slot_without_quitting(
        cx: &mut TestAppContext,
    ) {
        let root = temp_ota_root("prepare-fail");
        let ota = cx.new(|_| OtaController::new(root.clone()));
        seed_ready_update(
            &ota,
            cx,
            &root,
            "1.9.1",
            Arc::new(|_| Err(UpdateError::Install("swap disk full".into()))),
        );

        ota.update(cx, |ota, cx| {
            ota.start_update_install("en-US", cx);
        });
        drain_ota_task(&ota, cx, |ota| ota.error_detail.is_some());

        ota.read_with(cx, |ota, _| {
            assert_eq!(ota.quit_requests, 0);
            assert_eq!(ota.cache.status().state, "ready");
            assert!(matches!(
                &ota.status,
                UpdateStatus::Ready { version } if version == "1.9.1"
            ));
            assert!(
                ota.error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("swap disk full"))
            );
        });

        drop(ota);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn handoff_spawn_failure_retains_prepared_handoff_and_skips_stage1_on_retry(
        cx: &mut TestAppContext,
    ) {
        let root = temp_ota_root("spawn-fail-retry");
        let ota = cx.new(|_| OtaController::new(root.clone()));
        let prepare_calls = Arc::new(AtomicU32::new(0));
        let handoff_calls = Arc::new(AtomicU32::new(0));
        let prepare_calls_bg = Arc::clone(&prepare_calls);
        let handoff_calls_bg = Arc::clone(&handoff_calls);
        seed_ready_update(
            &ota,
            cx,
            &root,
            "1.9.2",
            Arc::new(move |_| {
                prepare_calls_bg.fetch_add(1, Ordering::SeqCst);
                let handoffs = Arc::clone(&handoff_calls_bg);
                Ok(Arc::new(move |_| {
                    if handoffs.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(UpdateError::Install(
                            "transient spawn failure".into(),
                        ))
                    } else {
                        Ok(())
                    }
                }))
            }),
        );

        ota.update(cx, |ota, cx| {
            ota.start_update_install("en-US", cx);
        });
        drain_ota_task(&ota, cx, |ota| ota.error_detail.is_some());

        ota.read_with(cx, |ota, _| {
            assert_eq!(ota.quit_requests, 0);
            assert_eq!(ota.cache.status().state, "ready");
            assert!(ota.pending_handoff.is_some());
            assert!(matches!(
                &ota.status,
                UpdateStatus::Ready { version } if version == "1.9.2"
            ));
            assert!(
                ota.error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("transient spawn failure"))
            );
        });

        // Retry must reuse retained Stage-1 handoff without re-running prepare_install.
        ota.update(cx, |ota, cx| {
            ota.start_update_install("en-US", cx);
        });
        drain_ota_task(&ota, cx, |ota| ota.quit_requests > 0);

        ota.read_with(cx, |ota, _| {
            assert_eq!(prepare_calls.load(Ordering::SeqCst), 1);
            assert_eq!(handoff_calls.load(Ordering::SeqCst), 2);
            assert_eq!(ota.quit_requests, 1);
            assert_eq!(ota.cache.status().state, "empty");
            assert!(ota.pending_handoff.is_none());
            assert!(ota.error_detail.is_none());
        });

        drop(ota);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn stage2_handoff_panic_rolls_back_cache_and_unblocks_ui(
        cx: &mut TestAppContext,
    ) {
        let root = temp_ota_root("stage2-panic");
        let ota = cx.new(|_| OtaController::new(root.clone()));
        seed_ready_update(
            &ota,
            cx,
            &root,
            "1.9.4",
            Arc::new(|_| Ok(Arc::new(|_| panic!("simulated stage2 panic")))),
        );

        ota.update(cx, |ota, cx| {
            ota.start_update_install("en-US", cx);
        });
        drain_ota_task(&ota, cx, |ota| ota.error_detail.is_some());

        ota.read_with(cx, |ota, _| {
            assert_eq!(ota.quit_requests, 0);
            assert_eq!(ota.cache.status().state, "ready");
            assert!(
                ota.error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("panicked"))
            );
        });

        drop(ota);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reset_preserves_in_flight_install_state() {
        let mut ota = OtaController::new(PathBuf::from("test-root"));
        ota.checked = true;
        ota.status = UpdateStatus::Installing;
        ota.reset();
        assert!(matches!(ota.status, UpdateStatus::Installing));
        assert!(!ota.checked);

        ota.status = UpdateStatus::UpToDate;
        ota.reset();
        assert!(matches!(ota.status, UpdateStatus::Idle));
    }

    #[gpui::test]
    fn worker_panic_rolls_back_cache_and_unblocks_ui(cx: &mut TestAppContext) {
        let root = temp_ota_root("worker-panic");
        let ota = cx.new(|_| OtaController::new(root.clone()));
        seed_ready_update(
            &ota,
            cx,
            &root,
            "1.9.3",
            Arc::new(|_| panic!("simulated worker panic")),
        );

        ota.update(cx, |ota, cx| {
            ota.start_update_install("en-US", cx);
        });
        drain_ota_task(&ota, cx, |ota| ota.error_detail.is_some());

        ota.read_with(cx, |ota, _| {
            assert_eq!(ota.quit_requests, 0);
            assert_eq!(ota.cache.status().state, "ready");
            assert!(matches!(
                &ota.status,
                UpdateStatus::Ready { version } if version == "1.9.3"
            ));
            assert!(
                ota.error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("panicked"))
            );
        });

        drop(ota);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn download_rollback_guard_cancels_slot_on_drop() {
        let cache = Arc::new(UpdatePackageCache::default());
        cache
            .begin_download("2.0.0", ReadyPackage::retained_len)
            .unwrap();
        assert_eq!(cache.status().state, "downloading");
        {
            let _guard = SlotRollbackGuard::for_download(
                Arc::clone(&cache),
                "2.0.0".into(),
            );
        }
        assert_eq!(cache.status().state, "empty");
    }
}
