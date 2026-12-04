use crate::app::FlowyApp;
use flowy_ota::{
    AvailableUpdate, BeginUpdateDownload, DownloadProgress, PreparedInstall,
    ReadyPackage, TakeReadyError, UpdateError, UpdatePackageCache, Updater,
};
use flowy_ui as theme;
use gpui::{Context, Task, div, prelude::*};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
type TestHandoffFn =
    Arc<dyn Fn(u32) -> Result<(), UpdateError> + Send + Sync + 'static>;

#[cfg(test)]
type TestInstallHook = Arc<
    dyn Fn(&ReadyPackage) -> Result<TestHandoffFn, UpdateError>
        + Send
        + Sync
        + 'static,
>;

#[derive(Debug, Clone)]
pub enum UpdateStatus {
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

pub struct OtaController {
    pub(crate) status: UpdateStatus,
    pub cache: Arc<UpdatePackageCache>,
    pub error_detail: Option<String>,
    pub task: Option<Task<()>>,
    pub checked: bool,
    /// Retained Stage-1 result if Stage-2 detached launcher spawn failed, so
    /// retrying the same version skips repeating the on-disk bundle/AppImage
    /// swap on macOS/Linux.
    pending_handoff: Option<(String, InstallHandoff)>,
    #[cfg(test)]
    test_install_hook: Option<TestInstallHook>,
    #[cfg(test)]
    quit_requests: usize,
}

impl std::fmt::Debug for OtaController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtaController")
            .field("status", &self.status)
            .field("error_detail", &self.error_detail)
            .field("checked", &self.checked)
            .field("has_pending_handoff", &self.pending_handoff.is_some())
            .finish_non_exhaustive()
    }
}

impl OtaController {
    pub(in crate::app) fn new() -> Self {
        Self {
            status: UpdateStatus::Idle,
            cache: Arc::new(UpdatePackageCache::default()),
            error_detail: None,
            task: None,
            checked: false,
            pending_handoff: None,
            #[cfg(test)]
            test_install_hook: None,
            #[cfg(test)]
            quit_requests: 0,
        }
    }

    pub(in crate::app) fn reset(&mut self) {
        // OTA updates are machine-wide, not account-scoped. Never abandon an
        // in-flight install or its detached post-exit handoff across sign-out.
        if matches!(self.status, UpdateStatus::Installing) {
            self.checked = false;
            return;
        }
        *self = Self::new();
    }
}

impl FlowyApp {
    pub(in crate::app) fn start_update_check(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if matches!(
            self.ota.status,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing
        ) {
            return;
        }
        self.ota.status = UpdateStatus::Checking;
        self.ota.error_detail = None;
        cx.notify();
        self.spawn_ota(cx, OtaJob::Check);
    }

    pub(in crate::app) fn start_update_download(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let UpdateStatus::Available { version, .. } = &self.ota.status else {
            return;
        };
        let version = version.clone();
        self.mark_ota_notification_read(&version, cx);
        match self
            .ota
            .cache
            .begin_download(&version, ReadyPackage::retained_len)
        {
            Ok(BeginUpdateDownload::AlreadyReady { retained_len }) => {
                self.ota.status = UpdateStatus::Ready {
                    version: version.clone(),
                };
                self.ota.error_detail = None;
                self.sync_ota_notification(cx);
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
                cx.notify();
            }
            Ok(
                BeginUpdateDownload::Start
                | BeginUpdateDownload::StartReplacingReady { .. },
            ) => {
                self.ota.status = UpdateStatus::Downloading {
                    version: version.clone(),
                    received: 0,
                    total: None,
                };
                self.ota.error_detail = None;
                self.ota.pending_handoff = None;
                capture_update("update_download_start", &version, |_| {});
                cx.notify();
                self.spawn_ota(cx, OtaJob::Download { version });
            }
            Err(message) => {
                self.ota.error_detail = Some(message);
                self.ota.status = UpdateStatus::Failed {
                    key: "ota.err_busy",
                };
                cx.notify();
            }
        }
    }

    pub(in crate::app) fn start_update_install(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let UpdateStatus::Ready { version } = &self.ota.status else {
            self.ota.status = UpdateStatus::Failed {
                key: "ota.err_not_ready",
            };
            cx.notify();
            return;
        };
        let version = version.clone();
        match self.ota.cache.take_ready(&version) {
            Ok(package) => {
                self.mark_ota_notification_read(&version, cx);
                self.ota.error_detail = None;
                self.ota.status = UpdateStatus::Installing;
                cx.notify();
                if let Some((pending_version, handoff)) =
                    self.ota.pending_handoff.take()
                    && pending_version == version
                {
                    self.spawn_install_handoff(cx, version, package, handoff);
                    return;
                }
                self.spawn_ota(cx, OtaJob::Install { package });
            }
            Err(TakeReadyError::NotRetained { .. }) => {
                self.ota.status = UpdateStatus::Failed {
                    key: "ota.err_not_ready",
                };
                cx.notify();
            }
            Err(error) => {
                self.ota.error_detail = Some(error.message());
                self.ota.status = UpdateStatus::Failed {
                    key: "ota.err_busy",
                };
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
        let cache = Arc::clone(&self.ota.cache);
        self.ota.task = Some(cx.spawn(async move |weak, cx| {
            run_stage2_handoff(weak, cx, cache, version, package, handoff)
                .await;
        }));
    }

    fn spawn_ota(&mut self, cx: &mut Context<'_, Self>, job: OtaJob) {
        let locale = self.i18n.locale().code().to_owned();
        let data_dir = self.store.root().to_path_buf();
        let cache = Arc::clone(&self.ota.cache);
        let outcome_slot: Arc<Mutex<Option<OtaOutcome>>> =
            Arc::new(Mutex::new(None));
        let progress_slot: Arc<Mutex<Option<DownloadProgress>>> =
            Arc::new(Mutex::new(None));
        let outcome_writer = Arc::clone(&outcome_slot);
        let progress_writer = Arc::clone(&progress_slot);
        let progress_counters = cache.progress_counters();
        #[cfg(test)]
        let test_install_hook = self.ota.test_install_hook.clone();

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
                self.ota.task = None;
                self.apply_ota_outcome(outcome, cx);
                cx.notify();
                return;
            }
        }
        self.ota.task = Some(cx.spawn(async move |weak, cx| {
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
                    let updated = weak.update(cx, |app, cx| {
                        if let UpdateStatus::Downloading {
                            received,
                            total,
                            ..
                        } = &mut app.ota.status
                        {
                            *received = progress.received;
                            *total = progress.total;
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
                        let _ = weak.update(cx, |app, cx| {
                            app.apply_ota_outcome(other, cx);
                            cx.notify();
                        });
                    }
                }
                break;
            }
        }));
    }

    fn apply_install_error(&mut self, error: &UpdateError) {
        self.ota.error_detail = Some(error.to_string());
        let key = match error {
            UpdateError::InstallBlocked(key) => *key,
            other => other.key(),
        };
        let status = self.ota.cache.status();
        self.ota.status = if status.state == "ready" {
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
                self.ota.status = UpdateStatus::UpToDate;
            }
            OtaOutcome::Checked(Ok(Some(update))) => {
                let version = update.version.clone();
                self.ota.status = UpdateStatus::Available {
                    version: update.version,
                    notes: update.notes,
                };
                self.sync_ota_notification(cx);
                self.notify_update(
                    flowy_shell::NotifyKind::Available,
                    &version,
                    cx,
                );
            }
            OtaOutcome::Checked(Err(error))
            | OtaOutcome::Downloaded(Err(error)) => {
                self.ota.error_detail = Some(error.to_string());
                self.ota.status = UpdateStatus::Failed { key: error.key() };
            }
            OtaOutcome::Downloaded(Ok(version)) => {
                capture_update("update_download_ready", &version, |props| {
                    props.insert(
                        "phase".into(),
                        serde_json::Value::String("ready".into()),
                    );
                });
                self.notify_update(
                    flowy_shell::NotifyKind::Ready,
                    &version,
                    cx,
                );
                self.ota.status = UpdateStatus::Ready { version };
                self.sync_ota_notification(cx);
            }
            OtaOutcome::InstallFailed(error) => {
                self.apply_install_error(&error);
            }
            OtaOutcome::InstallPrepared { .. } => {
                // Handled directly in `spawn_ota` outside `AppCell` borrow.
            }
        }
    }

    fn notify_update(
        &self,
        kind: flowy_shell::NotifyKind,
        version: &str,
        cx: &Context<'_, Self>,
    ) {
        let (title_key, body_key) = match kind {
            flowy_shell::NotifyKind::Available => {
                ("shell.notify_update_title", "shell.notify_update_body")
            }
            flowy_shell::NotifyKind::Ready => {
                ("shell.notify_ready_title", "shell.notify_ready_body")
            }
        };
        let title = self.t(title_key);
        let body = self.tf(body_key, &[("version", version)]);
        let open = self.t("shell.notify_open");
        flowy_shell::show_update_notification(cx, kind, &title, &body, &open);
    }

    pub(in crate::app) fn about_body(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let version = env!("CARGO_PKG_VERSION");
        let helper_size = self.theme.helper_size();
        let mut column = div().w_full().flex().flex_col().gap_3().child(
            theme::SettingSection::new("")
                .child(
                    theme::SettingRow::new(
                        self.tf("ota.current", &[("version", version)]),
                        self.update_actions(cx),
                    )
                    .description(self.update_status_text())
                    .render(&self.theme),
                )
                .render(&self.theme),
        );
        if let Some(detail) = &self.ota.error_detail {
            column = column.child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(theme::selectable::label(detail.clone())),
            );
        }
        if let UpdateStatus::Available {
            notes: Some(notes), ..
        } = &self.ota.status
        {
            column = column.child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(theme::selectable::label(notes.clone())),
            );
        }
        column
    }

    fn update_status_text(&self) -> String {
        match &self.ota.status {
            UpdateStatus::Idle => self.t("ota.idle"),
            UpdateStatus::Checking => self.t("ota.checking"),
            UpdateStatus::UpToDate => self.t("ota.up_to_date"),
            UpdateStatus::Available { version, .. } => {
                self.tf("ota.available", &[("version", version)])
            }
            UpdateStatus::Downloading {
                version,
                received,
                total,
            } => {
                let progress = match total {
                    Some(total) if *total > 0 => {
                        format!("{} / {}", grouped(*received), grouped(*total))
                    }
                    _ => grouped(*received),
                };
                self.tf(
                    "ota.downloading",
                    &[("version", version), ("progress", &progress)],
                )
            }
            UpdateStatus::Ready { version } => {
                self.tf("ota.ready", &[("version", version)])
            }
            UpdateStatus::Installing => self.t("ota.installing"),
            UpdateStatus::Failed { key } => self.t(key),
        }
    }

    fn update_actions(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let can_check = matches!(
            self.ota.status,
            UpdateStatus::Idle
                | UpdateStatus::UpToDate
                | UpdateStatus::Failed { .. }
                | UpdateStatus::Available { .. }
                | UpdateStatus::Ready { .. }
        );
        let check_is_primary = matches!(
            self.ota.status,
            UpdateStatus::Idle
                | UpdateStatus::Checking
                | UpdateStatus::UpToDate
                | UpdateStatus::Failed { .. }
        );
        let checking = matches!(self.ota.status, UpdateStatus::Checking);
        let mut row = div().flex().gap_2().flex_wrap().child(
            theme::Button::new("ota-check", self.t("ota.check"))
                .variant(if check_is_primary {
                    theme::ControlVariant::Primary
                } else {
                    theme::ControlVariant::Secondary
                })
                .disabled(!can_check && !checking)
                .loading(checking)
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.start_update_check(cx);
                    }),
                ),
        );
        if matches!(self.ota.status, UpdateStatus::Available { .. }) {
            row = row.child(
                theme::Button::new("ota-download", self.t("ota.download"))
                    .variant(theme::ControlVariant::Primary)
                    .render(
                        &self.theme,
                        cx.listener(|app, _event, _window, cx| {
                            app.start_update_download(cx);
                        }),
                    ),
            );
        }
        if matches!(self.ota.status, UpdateStatus::Ready { .. }) {
            row = row.child(
                theme::Button::new("ota-install", self.t("ota.install"))
                    .variant(theme::ControlVariant::Primary)
                    .render(
                        &self.theme,
                        cx.listener(|app, _event, _window, cx| {
                            app.start_update_install(cx);
                        }),
                    ),
            );
        }
        row
    }
}

enum OtaJob {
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
enum InstallHandoff {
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
/// cancellation/drop/panic and ensuring `cx.quit()` still fires if `FlowyApp`
/// dropped while the detached waiter was already launched.
#[allow(clippy::future_not_send)]
async fn run_stage2_handoff(
    weak: gpui::WeakEntity<FlowyApp>,
    cx: &mut gpui::AsyncApp,
    cache: Arc<UpdatePackageCache>,
    version: String,
    package: ReadyPackage,
    handoff: InstallHandoff,
) {
    let stage2_guard =
        SlotRollbackGuard::for_install(Arc::clone(&cache), package);
    // Do not launch a detached relauncher if the app already dropped before
    // Stage 2 started; dropping `stage2_guard` restores the cache slot.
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
            let updated = weak.update(cx, |app, cx| {
                app.ota.pending_handoff = None;
                app.ota.error_detail = None;
                app.ota.status = UpdateStatus::Installing;
                cx.notify();
                #[cfg(test)]
                {
                    app.ota.quit_requests += 1;
                }
                cx.quit();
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
            // version skips repeating Stage 1's on-disk bundle/AppImage swap.
            drop(stage2_guard);
            let _ = weak.update(cx, |app, cx| {
                app.ota.pending_handoff = Some((version, handoff));
                app.apply_install_error(&error);
                cx.notify();
            });
        }
    }
}

enum OtaOutcome {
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
struct SlotRollbackGuard {
    cache: Arc<UpdatePackageCache>,
    slot: RollbackSlot,
}

impl SlotRollbackGuard {
    fn for_job(cache: Arc<UpdatePackageCache>, job: &OtaJob) -> Self {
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

    fn disarm(mut self) {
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

    fn fail_spawn(mut self, message: &str) -> OtaOutcome {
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

fn run_job_guarded(
    job: OtaJob,
    data_dir: std::path::PathBuf,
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
    data_dir: std::path::PathBuf,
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

fn capture_update(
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

fn grouped(value: u64) -> String {
    let raw = value.to_string();
    let mut out = String::new();
    for (index, ch) in raw.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Screen;
    use crate::app::test_support::{open_sized_app, test_root};
    use gpui::TestAppContext;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn seed_ready_update(
        app: &gpui::Entity<FlowyApp>,
        vcx: &mut gpui::VisualTestContext,
        root: &std::path::Path,
        version: &str,
        hook: TestInstallHook,
    ) {
        let pkg_path =
            root.join("updates").join(format!("package-{version}.bin"));
        std::fs::create_dir_all(pkg_path.parent().unwrap()).unwrap();
        std::fs::write(&pkg_path, b"verified-update").unwrap();
        let pkg = ReadyPackage::for_host_test(version, pkg_path);
        app.update(vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            app.ota.test_install_hook = Some(hook);
            app.ota
                .cache
                .begin_download(version, ReadyPackage::retained_len)
                .unwrap();
            app.ota.cache.finish_download(version, pkg).unwrap();
            app.ota.status = UpdateStatus::Ready {
                version: version.to_owned(),
            };
            cx.notify();
        });
    }

    fn drain_ota_task(
        app: &gpui::Entity<FlowyApp>,
        vcx: &gpui::VisualTestContext,
        done: impl Fn(&FlowyApp) -> bool,
    ) {
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(5));
            vcx.background_executor
                .advance_clock(Duration::from_millis(50));
            vcx.run_until_parked();
            if app.read_with(vcx, |app, _| done(app)) {
                return;
            }
        }
    }

    #[gpui::test]
    fn install_handoff_finishes_cache_and_requests_main_thread_quit(
        cx: &TestAppContext,
    ) {
        let root = test_root("ota-handoff-ok");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let observed_pid = Arc::new(AtomicU32::new(0));
        let observed_pid_clone = Arc::clone(&observed_pid);
        seed_ready_update(
            &app,
            &mut vcx,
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

        app.update(&mut vcx, |app, cx| {
            app.start_update_install(cx);
        });
        drain_ota_task(&app, &vcx, |app| app.ota.quit_requests > 0);

        app.read_with(&vcx, |app, _| {
            assert_eq!(app.ota.quit_requests, 1);
            assert_eq!(observed_pid.load(Ordering::SeqCst), std::process::id());
            assert_eq!(app.ota.cache.status().state, "empty");
            assert!(matches!(app.ota.status, UpdateStatus::Installing));
            assert!(app.ota.error_detail.is_none());
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn prepare_failure_restores_ready_slot_without_quitting(
        cx: &TestAppContext,
    ) {
        let root = test_root("ota-prepare-fail");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        seed_ready_update(
            &app,
            &mut vcx,
            &root,
            "1.9.1",
            Arc::new(|_| Err(UpdateError::Install("swap disk full".into()))),
        );

        app.update(&mut vcx, |app, cx| {
            app.start_update_install(cx);
        });
        drain_ota_task(&app, &vcx, |app| app.ota.error_detail.is_some());

        app.read_with(&vcx, |app, _| {
            assert_eq!(app.ota.quit_requests, 0);
            assert_eq!(app.ota.cache.status().state, "ready");
            assert!(matches!(
                &app.ota.status,
                UpdateStatus::Ready { version } if version == "1.9.1"
            ));
            assert!(
                app.ota
                    .error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("swap disk full"))
            );
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn handoff_spawn_failure_retains_prepared_handoff_and_skips_stage1_on_retry(
        cx: &TestAppContext,
    ) {
        let root = test_root("ota-spawn-fail-retry");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let prepare_calls = Arc::new(AtomicU32::new(0));
        let handoff_calls = Arc::new(AtomicU32::new(0));
        let prepare_calls_bg = Arc::clone(&prepare_calls);
        let handoff_calls_bg = Arc::clone(&handoff_calls);
        seed_ready_update(
            &app,
            &mut vcx,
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

        app.update(&mut vcx, |app, cx| {
            app.start_update_install(cx);
        });
        drain_ota_task(&app, &vcx, |app| app.ota.error_detail.is_some());

        app.read_with(&vcx, |app, _| {
            assert_eq!(app.ota.quit_requests, 0);
            assert_eq!(app.ota.cache.status().state, "ready");
            assert!(app.ota.pending_handoff.is_some());
            assert!(matches!(
                &app.ota.status,
                UpdateStatus::Ready { version } if version == "1.9.2"
            ));
            assert!(
                app.ota
                    .error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("transient spawn failure"))
            );
        });

        // Retry must reuse retained Stage-1 handoff without re-running prepare_install.
        app.update(&mut vcx, |app, cx| {
            app.start_update_install(cx);
        });
        drain_ota_task(&app, &vcx, |app| app.ota.quit_requests > 0);

        app.read_with(&vcx, |app, _| {
            assert_eq!(prepare_calls.load(Ordering::SeqCst), 1);
            assert_eq!(handoff_calls.load(Ordering::SeqCst), 2);
            assert_eq!(app.ota.quit_requests, 1);
            assert_eq!(app.ota.cache.status().state, "empty");
            assert!(app.ota.pending_handoff.is_none());
            assert!(app.ota.error_detail.is_none());
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn stage2_handoff_panic_rolls_back_cache_and_unblocks_ui(
        cx: &TestAppContext,
    ) {
        let root = test_root("ota-stage2-panic");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        seed_ready_update(
            &app,
            &mut vcx,
            &root,
            "1.9.4",
            Arc::new(|_| Ok(Arc::new(|_| panic!("simulated stage2 panic")))),
        );

        app.update(&mut vcx, |app, cx| {
            app.start_update_install(cx);
        });
        drain_ota_task(&app, &vcx, |app| app.ota.error_detail.is_some());

        app.read_with(&vcx, |app, _| {
            assert_eq!(app.ota.quit_requests, 0);
            assert_eq!(app.ota.cache.status().state, "ready");
            assert!(
                app.ota
                    .error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("panicked"))
            );
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reset_preserves_in_flight_install_state() {
        let mut ota = OtaController::new();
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
    fn worker_panic_rolls_back_cache_and_unblocks_ui(cx: &TestAppContext) {
        let root = test_root("ota-worker-panic");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        seed_ready_update(
            &app,
            &mut vcx,
            &root,
            "1.9.3",
            Arc::new(|_| panic!("simulated worker panic")),
        );

        app.update(&mut vcx, |app, cx| {
            app.start_update_install(cx);
        });
        drain_ota_task(&app, &vcx, |app| app.ota.error_detail.is_some());

        app.read_with(&vcx, |app, _| {
            assert_eq!(app.ota.quit_requests, 0);
            assert_eq!(app.ota.cache.status().state, "ready");
            assert!(matches!(
                &app.ota.status,
                UpdateStatus::Ready { version } if version == "1.9.3"
            ));
            assert!(
                app.ota
                    .error_detail
                    .as_deref()
                    .is_some_and(|msg| msg.contains("panicked"))
            );
        });

        drop(app);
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
