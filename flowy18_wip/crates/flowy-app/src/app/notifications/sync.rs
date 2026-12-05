//! Multi-source Notification Center synchronization, cold-start reconciliation,
//! cross-page unread clearing, and per-account lifecycle management.

use flowy_agent::SettledSessionResult;
use flowy_automation::{RunId, RunStatus};
use flowy_studio::ports::{now_epoch_ms, redact_trace_text};
use flowy_studio::{AutomationView, StudioSurface};
use gpui::Context;

use crate::app::runtime::ota::UpdateStatus;
use crate::app::{FlowyApp, Screen, Section, settings};
use crate::notifications::{
    NotificationAction, NotificationItem, NotificationKind, NotificationStore,
    NotificationTab, account_storage_key,
};

impl FlowyApp {
    /// Loads the signed-in account's persisted notification inbox (or clears
    /// in-memory state when signed out) and reconciles post-baseline completions.
    pub(in crate::app) fn load_account_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let now_ms = now_epoch_ms();
        let Some(session) = self.auth.session.as_ref() else {
            self.clear_notifications_for_sign_out();
            return;
        };
        let account_key = account_storage_key(session.user_id, &session.email);
        let store = NotificationStore::new(self.store.root().to_path_buf());
        self.notifications = store.load_or_init(&account_key, now_ms);
        self.last_automation_runs_rev = 0;
        self.reconcile_notifications(cx);
    }

    /// Reconciles post-baseline settled sessions, finished automation runs, and
    /// active OTA update status into the current account's inbox.
    pub(in crate::app) fn reconcile_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.account_key().is_none() {
            return;
        }
        let baseline_ms = self.notifications.baseline_ms();
        let settled = self
            .studio
            .read(cx)
            .agent
            .settled_session_results_since(baseline_ms);
        let mut changed = false;
        for result in settled {
            let viewing =
                self.is_currently_viewing_session(&result.root_session_id, cx);
            let item = self.session_result_to_notification(&result);
            changed |= self.notifications.ingest(item, viewing);
        }
        changed |= self.sync_automation_runs(cx);
        changed |= self.sync_ota_status();
        self.persist_notifications();
        if changed {
            cx.notify();
        }
    }

    pub(in crate::app) fn toggle_notification_popover(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.prepare_dock_popover_toggle(cx);
        self.user_menu = false;
        self.notification_popover = !self.notification_popover;
        cx.notify();
    }

    pub(in crate::app) fn close_notification_popover(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.notification_popover {
            return;
        }
        self.notification_popover = false;
        cx.notify();
    }

    pub(in crate::app) fn select_notification_tab(
        &mut self,
        tab: NotificationTab,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notification_tab == tab {
            return;
        }
        self.notification_tab = tab;
        cx.notify();
    }

    pub(in crate::app) fn mark_all_notifications_read(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.mark_all_read(self.notification_tab) {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn activate_notification(
        &mut self,
        event_key: &str,
        action: NotificationAction,
        cx: &mut Context<'_, Self>,
    ) {
        self.notification_popover = false;
        let _ = self.notifications.mark_read(event_key);
        match action {
            NotificationAction::Session { root_session_id } => {
                let _ = self.notifications.mark_session_read(&root_session_id);
                self.persist_notifications();
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(&root_session_id, cx);
                });
            }
            NotificationAction::AutomationRun {
                run_id,
                conversation_id,
            } => {
                if let Some(conv_id) = conversation_id
                    && !conv_id.trim().is_empty()
                {
                    let _ = self.notifications.mark_session_read(&conv_id);
                    self.persist_notifications();
                    self.push_section(Section::Studio, cx);
                    self.studio.update(cx, |panel, cx| {
                        panel.open_session(&conv_id, cx);
                    });
                } else if let Ok(parsed) = RunId::parse(&run_id) {
                    self.persist_notifications();
                    self.automations.view = AutomationView::Run(parsed);
                    self.automations.feedback = None;
                    if self.section == Section::Automation {
                        self.refresh_automation(cx);
                        self.mark_automation_notifications_read(cx);
                    } else {
                        self.push_section(Section::Automation, cx);
                    }
                } else {
                    self.persist_notifications();
                }
            }
            NotificationAction::SettingsAbout => {
                self.persist_notifications();
                self.open_settings_page(settings::Page::About, cx);
            }
        }
        cx.notify();
    }

    pub(in crate::app) fn on_session_result_settled(
        &mut self,
        result: &SettledSessionResult,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.account_key().is_none() {
            return;
        }
        let viewing =
            self.is_currently_viewing_session(&result.root_session_id, cx);
        let item = self.session_result_to_notification(result);
        if self.notifications.ingest(item, viewing) {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn sync_automation_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.sync_automation_runs(cx) {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn sync_ota_notification(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.sync_ota_status() {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_session_notifications_read(
        &mut self,
        root_session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.mark_session_read(root_session_id) {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_automation_notifications_read(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.mark_all_automations_read() {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_ota_notification_read(
        &mut self,
        version: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .notifications
            .mark_read(&NotificationItem::app_update_key(version))
        {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_current_ota_notification_read(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let version = match &self.ota.status {
            UpdateStatus::Available { version, .. }
            | UpdateStatus::Downloading { version, .. }
            | UpdateStatus::Ready { version } => Some(version.clone()),
            _ => None,
        };
        if let Some(version) = version {
            self.mark_ota_notification_read(&version, cx);
        }
    }

    pub(in crate::app) fn prune_session_notifications(
        &mut self,
        root_session_id: &str,
        permanent: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.prune_session(root_session_id, permanent) {
            self.persist_notifications();
            cx.notify();
        }
    }

    pub(in crate::app) fn clear_notifications_for_sign_out(&mut self) {
        self.notification_popover = false;
        self.notification_tab = NotificationTab::All;
        self.last_automation_runs_rev = 0;
        self.notifications.clear_for_sign_out(now_epoch_ms());
    }

    fn is_currently_viewing_session(
        &self,
        root_session_id: &str,
        cx: &Context<'_, Self>,
    ) -> bool {
        if cx.active_window().is_none()
            || self.screen != Screen::Main
            || self.section != Section::Studio
        {
            return false;
        }
        let studio = self.studio.read(cx);
        if studio.surface != StudioSurface::Chat {
            return false;
        }
        studio
            .agent
            .active_session_id()
            .map(|id| studio.agent.root_session_id(&id))
            .as_deref()
            == Some(root_session_id)
    }

    fn session_result_to_notification(
        &self,
        result: &SettledSessionResult,
    ) -> NotificationItem {
        let title = if result.title.trim().is_empty() {
            self.t("dock.new_task")
        } else {
            redact_trace_text(result.title.trim())
        };
        let sanitized_summary = if result.summary.trim().is_empty() {
            String::new()
        } else {
            flowy_studio::sanitize_user_facing_summary(&result.summary, &|k| {
                self.t(k)
            })
        };
        let summary = if result.deliverable_count > 0 {
            let count = result.deliverable_count.to_string();
            let prefix = self.tf(
                "notifications.delivered_files",
                &[("count", count.as_str())],
            );
            if sanitized_summary.is_empty() {
                prefix
            } else {
                format!("{prefix} · {sanitized_summary}")
            }
        } else if sanitized_summary.is_empty() {
            self.t("notifications.session_completed_fallback")
        } else {
            sanitized_summary
        };

        NotificationItem {
            event_key: NotificationItem::session_result_key(
                &result.root_session_id,
                &result.settlement_key,
            ),
            kind: NotificationKind::SessionCompleted,
            title,
            summary,
            created_at_ms: result.completed_at_ms,
            read: false,
            root_session_id: Some(result.root_session_id.clone()),
            action: NotificationAction::Session {
                root_session_id: result.root_session_id.clone(),
            },
        }
    }

    fn sync_automation_runs(&mut self, cx: &Context<'_, Self>) -> bool {
        if self.notifications.account_key().is_none() {
            return false;
        }
        let Some(service) = self.automations.service.clone() else {
            return false;
        };
        let rev = service.runs_revision();
        if self.last_automation_runs_rev == rev {
            return false;
        }
        let Ok(automations) = service.list() else {
            return false;
        };
        self.last_automation_runs_rev = rev;
        let baseline_ms = self.notifications.baseline_ms();
        let viewing_automation_page = cx.active_window().is_some()
            && self.screen == Screen::Main
            && self.section == Section::Automation;
        let mut changed = false;
        for automation in automations {
            let Ok(runs) = service.history(automation.id, 5) else {
                continue;
            };
            let title = if automation.title.trim().is_empty() {
                self.t("dock.automation")
            } else {
                redact_trace_text(automation.title.trim())
            };
            for run in runs {
                if !matches!(
                    run.status,
                    RunStatus::Succeeded
                        | RunStatus::Failed
                        | RunStatus::Interrupted
                        | RunStatus::Missed
                ) {
                    continue;
                }
                let raw_ts = run.finished_at_ms.unwrap_or(run.created_at_ms);
                let Ok(created_at_ms) = u64::try_from(raw_ts) else {
                    continue;
                };
                if created_at_ms <= baseline_ms {
                    continue;
                }
                let status_text = match run.status {
                    RunStatus::Succeeded => {
                        self.t("notifications.automation_succeeded")
                    }
                    RunStatus::Failed => {
                        self.t("notifications.automation_failed")
                    }
                    RunStatus::Interrupted => {
                        self.t("notifications.automation_interrupted")
                    }
                    RunStatus::Missed => {
                        self.t("notifications.automation_missed")
                    }
                    _ => continue,
                };
                let detail = run
                    .output
                    .as_deref()
                    .or(run.error.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_default(|s| {
                        flowy_studio::sanitize_user_facing_summary(s, &|k| {
                            self.t(k)
                        })
                    });
                let summary = if detail.is_empty() {
                    status_text
                } else {
                    format!("{status_text} · {detail}")
                };
                let run_id = run.id.to_string();
                let viewing = viewing_automation_page
                    || self.is_currently_viewing_session(
                        &automation.conversation_id,
                        cx,
                    );
                let item = NotificationItem {
                    event_key: NotificationItem::automation_run_key(&run_id),
                    kind: NotificationKind::AutomationFinished,
                    title: title.clone(),
                    summary,
                    created_at_ms,
                    read: false,
                    root_session_id: Some(automation.conversation_id.clone()),
                    action: NotificationAction::AutomationRun {
                        run_id,
                        conversation_id: Some(
                            automation.conversation_id.clone(),
                        ),
                    },
                };
                changed |= self.notifications.ingest(item, viewing);
            }
        }
        changed
    }

    fn sync_ota_status(&mut self) -> bool {
        if self.notifications.account_key().is_none() {
            return false;
        }
        let now_ms = now_epoch_ms();
        let (version, title, summary) = match &self.ota.status {
            UpdateStatus::Available { version, notes } => {
                let title = self.tf(
                    "notifications.update_available_title",
                    &[("version", version.as_str())],
                );
                let cleaned_notes = notes
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|raw| {
                        let sanitized =
                            flowy_studio::sanitize_user_facing_summary(
                                raw,
                                &|k| self.t(k),
                            );
                        sanitized
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .filter(|s| !s.is_empty());
                let summary = cleaned_notes.unwrap_or_else(|| {
                    self.t("notifications.update_available_body")
                });
                (version.clone(), title, summary)
            }
            UpdateStatus::Ready { version } => {
                let title = self.tf(
                    "notifications.update_ready_title",
                    &[("version", version.as_str())],
                );
                let summary = self.t("notifications.update_ready_body");
                (version.clone(), title, summary)
            }
            _ => return false,
        };
        let item = NotificationItem {
            event_key: NotificationItem::app_update_key(&version),
            kind: NotificationKind::AppUpdate,
            title,
            summary,
            created_at_ms: now_ms,
            read: false,
            root_session_id: None,
            action: NotificationAction::SettingsAbout,
        };
        self.notifications.ingest(item, false)
    }

    fn persist_notifications(&mut self) {
        if !self.notifications.is_dirty() {
            return;
        }
        let store = NotificationStore::new(self.store.root().to_path_buf());
        if let Err(error) = store.save_if_dirty(&mut self.notifications) {
            tracing::warn!(
                target: "flowy.notifications",
                %error,
                "could not persist notification inbox"
            );
        }
    }
}
