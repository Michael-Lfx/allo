//! Multi-source Notification Center state, cold-start reconciliation,
//! cross-page unread clearing, and per-account lifecycle management.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use flowy_agent::{AgentHandle, SettledSessionResult};
use flowy_automation::{
    AutomationId, AutomationService, Run, RunId, RunStatus,
};
use flowy_studio::StudioSurface;
use flowy_studio::ports::{now_epoch_ms, redact_trace_text};

use super::toast_ledger::{
    AutomationToastCandidate, ToastLedger, classify_automation_toast,
};
use crate::app::runtime::ota::UpdateStatus;
use crate::app::verified_account_key;
use crate::app::{Screen, Section};
use crate::i18n::I18n;
use crate::notifications::{
    NotificationAction, NotificationInbox, NotificationItem, NotificationKind,
    NotificationStore, NotificationTab,
};
use crate::session::Session;

/// Navigation or dialog side effect returned when activating a notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum NotificationNavEffect {
    Session,
    OutsideChat,
    AutomationRun(RunId, String),
    SettingsAbout,
}

/// Narrow read-only snapshot passed into [`NotificationCenter`] sync methods.
pub(in crate::app) struct NotificationSyncContext<'a> {
    pub(in crate::app) store_root: &'a Path,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) window_active: bool,
    pub(in crate::app) active_screen: Screen,
    pub(in crate::app) active_section: Section,
    pub(in crate::app) studio_surface: StudioSurface,
    pub(in crate::app) agent: &'a AgentHandle,
    pub(in crate::app) automation_account: Option<&'a str>,
    pub(in crate::app) automation_service: Option<&'a AutomationService>,
    pub(in crate::app) ota_status: &'a UpdateStatus,
}

/// Pure owned state and multi-source synchronization coordinator for the
/// Notification Center.
#[derive(Debug, Default)]
pub(in crate::app) struct NotificationCenter {
    popover_open: bool,
    tab: NotificationTab,
    inbox: NotificationInbox,
    last_automation_runs_rev: u64,
    // Derived from this account's run store only. Never trust cached inbox
    // strings to identify or display an automation from an older database.
    run_tasks: HashMap<String, AutomationId>,
    // Actionable automation runs discovered during sync that still need
    // cross-process dedup claiming and OS toast dispatch.
    pending_automation_toasts: Vec<AutomationToastCandidate>,
    // Deferred toast tag captured when an OS toast reopens a closed window
    // before the background agent finishes initializing.
    pending_toast_tag: Option<String>,
}

impl NotificationCenter {
    pub(in crate::app) const fn popover_open(&self) -> bool {
        self.popover_open
    }
    pub(in crate::app) const fn set_popover_open(&mut self, open: bool) {
        self.popover_open = open;
    }
    pub(in crate::app) const fn tab(&self) -> NotificationTab {
        self.tab
    }
    #[cfg(test)]
    pub(in crate::app) const fn inbox_mut(&mut self) -> &mut NotificationInbox {
        &mut self.inbox
    }
    #[cfg(test)]
    pub(in crate::app) const fn set_last_automation_runs_rev(
        &mut self,
        rev: u64,
    ) {
        self.last_automation_runs_rev = rev;
    }
    pub(in crate::app) fn belongs_to(&self, account: Option<&str>) -> bool {
        account.is_some() && account == self.inbox.account_key()
    }
    pub(in crate::app) fn unread_count(&self) -> usize {
        self.inbox.unread_count()
    }
    pub(in crate::app) fn unread_count_for(
        &self,
        tab: NotificationTab,
    ) -> usize {
        self.inbox.unread_count_for(tab)
    }
    #[cfg(test)]
    pub(in crate::app) fn session_unread_summary(
        &self,
        session_id: &str,
    ) -> crate::notifications::SessionUnreadSummary {
        self.inbox.session_unread_summary(session_id)
    }
    pub(in crate::app) fn items(
        &self,
        tab: NotificationTab,
    ) -> Vec<&NotificationItem> {
        self.inbox.items(tab)
    }

    /// Loads the signed-in account's persisted notification inbox (or clears
    /// in-memory state when signed out) and reconciles post-baseline results.
    pub(in crate::app) fn load_account(
        &mut self,
        session: Option<&Session>,
        sync: &NotificationSyncContext<'_>,
    ) -> bool {
        let Some(key) = session.and_then(verified_account_key) else {
            self.clear_for_sign_out();
            return true;
        };
        if self.inbox.account_key() != Some(key.as_str()) {
            self.pending_toast_tag = None;
        }
        self.pending_automation_toasts.clear();
        let store = NotificationStore::new(sync.store_root.to_path_buf());
        let now = now_epoch_ms();
        self.inbox = store.load_or_init(&key, now);
        self.redact_previews(sync);
        self.run_tasks.clear();
        self.last_automation_runs_rev = 0;
        let _ = self.reconcile(sync);
        true
    }

    /// Reconciles post-baseline settled sessions, finished automation runs, and
    /// active OTA update status into the current account's inbox.
    pub(in crate::app) fn reconcile(
        &mut self,
        sync: &NotificationSyncContext<'_>,
    ) -> bool {
        if self.inbox.account_key().is_none() {
            return false;
        }
        let baseline_ms = self.inbox.baseline_ms();
        let mut changed = false;
        for result in sync.agent.settled_session_results_since(baseline_ms) {
            let viewing = is_viewing_session(sync, &result.root_session_id);
            let item = session_result_to_notification(sync.i18n, &result);
            changed |= self.inbox.ingest(item, viewing);
        }
        changed |= self.sync_automation_runs(sync);
        changed |= self.sync_ota_status(sync.i18n, sync.ota_status);
        self.persist(sync.store_root);
        changed
    }

    pub(in crate::app) const fn toggle_popover(&mut self) -> bool {
        self.popover_open = !self.popover_open;
        self.popover_open
    }
    pub(in crate::app) const fn close_popover(&mut self) -> bool {
        let was_open = self.popover_open;
        self.popover_open = false;
        was_open
    }
    pub(in crate::app) fn select_tab(&mut self, tab: NotificationTab) -> bool {
        if self.tab == tab {
            return false;
        }
        self.tab = tab;
        true
    }
    pub(in crate::app) fn mark_all_read(&mut self, root: &Path) -> bool {
        let c = self.inbox.mark_all_read(self.tab);
        self.persist_if(root, c)
    }

    pub(in crate::app) fn activate_key(
        &mut self,
        root: &Path,
        event_key: &str,
        active_session: Option<&str>,
        session: Option<&Session>,
    ) -> Option<NotificationNavEffect> {
        self.popover_open = false;
        let item = self
            .inbox
            .items(NotificationTab::All)
            .into_iter()
            .find(|item| item.event_key == event_key)?;
        let effect = match (&item.kind, &item.action) {
            (
                NotificationKind::SessionCompleted,
                NotificationAction::Session { root_session_id },
            ) => {
                if active_session != Some(root_session_id.as_str()) {
                    return Some(NotificationNavEffect::OutsideChat);
                }
                NotificationNavEffect::Session
            }
            (
                NotificationKind::AutomationFinished,
                NotificationAction::AutomationRun {
                    run_id,
                    conversation_id: Some(owner),
                },
            ) => {
                let key = verified_account_key(session?)?;
                let run = RunId::parse(run_id).ok()?;
                if self.inbox.account_key() != Some(key.as_str())
                    || owner.trim().is_empty()
                    || item.root_session_id.as_deref() != Some(owner.as_str())
                    || run.to_string() != *run_id
                    || NotificationItem::automation_run_key(run_id) != event_key
                {
                    return None;
                }
                // Do not consume until the host has opened this exact run.
                return Some(NotificationNavEffect::AutomationRun(
                    run,
                    owner.clone(),
                ));
            }
            (
                NotificationKind::AppUpdate,
                NotificationAction::SettingsAbout,
            ) => NotificationNavEffect::SettingsAbout,
            _ => return None,
        };
        let _ = self.inbox.mark_read(event_key);
        self.persist(root);
        Some(effect)
    }

    pub(in crate::app) fn on_session_result_settled(
        &mut self,
        result: &SettledSessionResult,
        sync: &NotificationSyncContext<'_>,
    ) -> bool {
        if self.inbox.account_key().is_none() {
            return false;
        }
        let viewing = is_viewing_session(sync, &result.root_session_id);
        let item = session_result_to_notification(sync.i18n, result);
        let c = self.inbox.ingest(item, viewing);
        self.persist_if(sync.store_root, c)
    }
    pub(in crate::app) fn sync_automation_notifications(
        &mut self,
        sync: &NotificationSyncContext<'_>,
    ) -> bool {
        let c = self.sync_automation_runs(sync);
        self.persist_if(sync.store_root, c)
    }
    pub(in crate::app) fn sync_ota_notification(
        &mut self,
        root: &Path,
        i18n: &I18n,
        status: &UpdateStatus,
    ) -> bool {
        let c = self.sync_ota_status(i18n, status);
        self.persist_if(root, c)
    }
    pub(in crate::app) fn mark_session_read(
        &mut self,
        root: &Path,
        session_id: &str,
    ) -> bool {
        let c = self.inbox.mark_session_read(session_id);
        self.persist_if(root, c)
    }
    pub(in crate::app) fn mark_automation_read(
        &mut self,
        root: &Path,
        event_key: &str,
    ) -> bool {
        let c = self.inbox.mark_read(event_key);
        self.persist_if(root, c)
    }
    pub(in crate::app) fn mark_ota_read(
        &mut self,
        root: &Path,
        version: &str,
    ) -> bool {
        let key = NotificationItem::app_update_key(version);
        let c = self.inbox.mark_read(&key);
        self.persist_if(root, c)
    }
    pub(in crate::app) fn mark_current_ota_read(
        &mut self,
        root: &Path,
        status: &UpdateStatus,
    ) -> bool {
        let version = match status {
            UpdateStatus::Available { version, .. }
            | UpdateStatus::Downloading { version, .. }
            | UpdateStatus::Ready { version } => Some(version.as_str()),
            _ => None,
        };
        version.is_some_and(|ver| self.mark_ota_read(root, ver))
    }
    pub(in crate::app) fn prune_session(
        &mut self,
        root: &Path,
        session_id: &str,
        permanent: bool,
    ) -> bool {
        let c = self.inbox.prune_session(session_id, permanent);
        self.persist_if(root, c)
    }
    pub(in crate::app) fn clear_for_sign_out(&mut self) {
        self.popover_open = false;
        self.tab = NotificationTab::All;
        self.last_automation_runs_rev = 0;
        self.run_tasks.clear();
        self.pending_automation_toasts.clear();
        self.pending_toast_tag = None;
        self.inbox.clear_for_sign_out(now_epoch_ms());
    }

    pub(in crate::app) fn set_pending_toast_tag(&mut self, tag: String) {
        self.pending_toast_tag = Some(tag);
    }

    pub(in crate::app) const fn take_pending_toast_tag(
        &mut self,
    ) -> Option<String> {
        self.pending_toast_tag.take()
    }

    pub(in crate::app) fn clear_pending_automation_toasts(&mut self) {
        self.pending_automation_toasts.clear();
    }

    /// Atomically claims pending automation OS toast candidates against the
    /// per-account cross-process ledger and returns only the entries that
    /// should be dispatched as OS toasts.
    ///
    /// When `notify_enabled` is `false` (app muted), candidates are still
    /// claimed on disk so re-enabling notifications later never bursts old
    /// historical toasts, while every notification remains unread in-app.
    pub(in crate::app) fn drain_automation_toasts(
        &mut self,
        store_root: &Path,
        account_key: Option<&str>,
        notify_enabled: bool,
    ) -> Vec<AutomationToastCandidate> {
        let candidates = std::mem::take(&mut self.pending_automation_toasts);
        if candidates.is_empty() || !self.belongs_to(account_key) {
            return Vec::new();
        }
        let Some(account_key) = account_key else {
            return Vec::new();
        };
        let mut eligible = Vec::new();
        let mut keys = Vec::new();
        let mut seen = HashSet::new();
        for candidate in candidates {
            if candidate.account_key != account_key
                || !seen.insert(candidate.event_key.clone())
            {
                continue;
            }
            let still_unread =
                self.inbox.items(NotificationTab::TaskMessages).iter().any(
                    |item| item.event_key == candidate.event_key && !item.read,
                );
            if still_unread {
                keys.push(candidate.event_key.clone());
                eligible.push(candidate);
            }
        }
        if keys.is_empty() {
            return Vec::new();
        }
        let claimed = ToastLedger::new(store_root.to_path_buf()).claim_batch(
            account_key,
            &keys,
            now_epoch_ms(),
        );
        if !notify_enabled || claimed.is_empty() {
            return Vec::new();
        }
        let claimed_set: HashSet<&str> =
            claimed.iter().map(String::as_str).collect();
        eligible
            .into_iter()
            .filter(|candidate| {
                claimed_set.contains(candidate.event_key.as_str())
            })
            .collect()
    }

    fn redact_previews(&mut self, sync: &NotificationSyncContext<'_>) {
        self.inbox.redact_automation_previews(
            &sync.i18n.t("dock.automation"),
            &sync.i18n.t("auto.unavailable"),
            &[
                sync.i18n.t("notifications.automation_succeeded"),
                sync.i18n.t("notifications.automation_failed"),
                sync.i18n.t("notifications.automation_interrupted"),
                sync.i18n.t("notifications.automation_missed"),
                sync.i18n.t("auto.overlap"),
            ],
        );
    }

    fn sync_automation_runs(
        &mut self,
        sync: &NotificationSyncContext<'_>,
    ) -> bool {
        let Some(service) = sync.automation_service else {
            return false;
        };
        let rev = service.runs_revision();
        let Some(account_key) = self.inbox.account_key().map(ToOwned::to_owned)
        else {
            return false;
        };
        if Some(account_key.as_str()) != sync.automation_account
            || self.last_automation_runs_rev == rev
        {
            return false;
        }
        let Ok(automations) = service.list() else {
            return false;
        };
        // Another process may have acknowledged more than history(5)
        // since our last sync. Reload the durable inbox before reconciliation.
        let latest = NotificationStore::new(sync.store_root.to_path_buf())
            .load_or_init(&account_key, now_epoch_ms());
        let mut changed = self.inbox.refresh_from(latest);
        self.redact_previews(sync);
        let mut pending = HashMap::new();
        let mut complete = true;
        let baseline_ms = self.inbox.baseline_ms();
        let title = sync.i18n.t("dock.automation");
        let mut run_tasks = HashMap::new();
        let mut toast_candidates: Vec<AutomationToastCandidate> = Vec::new();
        let mut queued_toast_keys: HashSet<String> = self
            .pending_automation_toasts
            .iter()
            .map(|candidate| candidate.event_key.clone())
            .collect();
        for auto in automations.into_iter().filter(|task| service.owns(task)) {
            let (Ok(runs), Ok(backlog)) = (
                service.history(auto.id, 5),
                service.pending_occurrences(auto.id),
            ) else {
                complete = false;
                continue;
            };
            let conv_id = &auto.conversation_id;
            for run in backlog.into_iter().chain(runs) {
                let outstanding = matches!(
                    run.status,
                    RunStatus::Skipped | RunStatus::Missed
                ) && run.delivered_at_ms.is_none();
                let explicit = outstanding && run.scheduled_at_ms.is_some();
                let item = automation_run_item(
                    sync.i18n,
                    if explicit { 0 } else { baseline_ms },
                    &title,
                    conv_id,
                    &run,
                );
                if let Some(item) = item {
                    let event_key = item.event_key.clone();
                    let created_at_ms = item.created_at_ms;
                    // Neither an open conversation nor the automation list
                    // proves that this particular run has been viewed.
                    if outstanding {
                        pending.insert(event_key.clone(), run.id);
                    }
                    run_tasks.insert(event_key.clone(), auto.id);
                    changed |= if explicit {
                        self.inbox.ingest_pending_occurrence(item)
                    } else {
                        self.inbox.ingest(item, false)
                    };
                    if let Some(kind) =
                        classify_automation_toast(&auto.action, &run)
                        && self
                            .inbox
                            .items(NotificationTab::TaskMessages)
                            .iter()
                            .any(|entry| {
                                entry.event_key == event_key && !entry.read
                            })
                        && queued_toast_keys.insert(event_key.clone())
                    {
                        toast_candidates.push(AutomationToastCandidate {
                            account_key: account_key.clone(),
                            run_id: run.id,
                            event_key,
                            kind,
                            created_at_ms,
                        });
                    }
                }
            }
        }
        toast_candidates.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.event_key.cmp(&b.event_key))
        });
        self.pending_automation_toasts.extend(toast_candidates);
        // Acknowledge only durable entries that survived inbox trimming.
        // A crash before acknowledgement replays the same stable event key.
        if !pending.is_empty() {
            self.persist(sync.store_root);
            if self.inbox.is_dirty() {
                complete = false;
            } else {
                let now = i64::try_from(now_epoch_ms()).unwrap_or(i64::MAX);
                for item in self.inbox.items(NotificationTab::All) {
                    if let Some(&id) = pending.get(&item.event_key)
                        && service.mark_delivered(id, now).is_err()
                    {
                        complete = false;
                    }
                }
            }
        }
        if complete {
            self.last_automation_runs_rev = rev;
        }
        // Revalidate existing reminders outside the recent and pending sets.
        // Never trust a title from the inbox on disk.
        for item in self.inbox.items(NotificationTab::All) {
            if item.kind == NotificationKind::AutomationFinished
                && !run_tasks.contains_key(&item.event_key)
                && let NotificationAction::AutomationRun {
                    run_id,
                    conversation_id: Some(owner),
                } = &item.action
                && let Ok(id) = RunId::parse(run_id)
                && let Ok(Some(run)) = service.run(id)
                && let Some(expected) = automation_run_item(
                    sync.i18n,
                    if run.scheduled_at_ms.is_some()
                        && matches!(
                            run.status,
                            RunStatus::Missed | RunStatus::Skipped
                        )
                    {
                        0
                    } else {
                        baseline_ms
                    },
                    &title,
                    owner,
                    &run,
                )
                && expected.event_key == item.event_key
                && expected.action == item.action
                && expected.root_session_id == item.root_session_id
            {
                run_tasks.insert(item.event_key.clone(), run.automation_id);
            }
        }
        self.run_tasks = run_tasks;
        changed
    }

    /// Display only verified task titles. Run output stays on the protected
    /// detail page. One task lookup covers the entire popover, even when
    /// several reminders point to the same task.
    pub(in crate::app) fn display_items(
        &self,
        tab: NotificationTab,
        account: Option<&str>,
        service: Option<&AutomationService>,
        agent: &AgentHandle,
    ) -> Vec<NotificationItem> {
        if !self.belongs_to(account) {
            return Vec::new();
        }
        let mut items: Vec<_> = self.items(tab).into_iter().cloned().collect();
        if self.run_tasks.is_empty() {
            return items;
        }
        let Some(service) = service else {
            return items;
        };
        if service.runs_revision() != self.last_automation_runs_rev {
            return items;
        }
        let Ok(tasks) = service.list() else {
            return items;
        };
        let tasks: HashMap<_, _> =
            tasks.into_iter().map(|task| (task.id, task)).collect();
        let mut available = HashMap::new();
        for item in &mut items {
            if item.kind == NotificationKind::AutomationFinished
                && let Some(task) = self
                    .run_tasks
                    .get(&item.event_key)
                    .and_then(|id| tasks.get(id))
                && item.root_session_id.as_deref()
                    == Some(task.conversation_id.as_str())
                && !task.title.trim().is_empty()
                && *available.entry(task.id).or_insert_with(|| {
                    agent.automation_target_is_available(task)
                })
            {
                item.title = redact_trace_text(task.title.trim());
            }
        }
        items
    }

    fn sync_ota_status(&mut self, i18n: &I18n, status: &UpdateStatus) -> bool {
        if self.inbox.account_key().is_none() {
            return false;
        }
        let (version, title, summary) = match status {
            UpdateStatus::Available { version, notes } => {
                let v = version.as_str();
                let title = i18n.tf(
                    "notifications.update_available_title",
                    &[("version", v)],
                );
                let summary = notes
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|raw| {
                        sanitize_summary(i18n, raw)
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        i18n.t("notifications.update_available_body")
                    });
                (v, title, summary)
            }
            UpdateStatus::Ready { version } => {
                let v = version.as_str();
                let title = i18n
                    .tf("notifications.update_ready_title", &[("version", v)]);
                (v, title, i18n.t("notifications.update_ready_body"))
            }
            _ => return false,
        };
        let event_key = NotificationItem::app_update_key(version);
        let item = NotificationItem {
            event_key,
            kind: NotificationKind::AppUpdate,
            title,
            summary,
            created_at_ms: now_epoch_ms(),
            read: false,
            root_session_id: None,
            action: NotificationAction::SettingsAbout,
        };
        self.inbox.ingest(item, false)
    }

    fn persist_if(&mut self, root: &Path, changed: bool) -> bool {
        // A previous write may have lost the file lock. The next poll
        // must retry even if the run revision has not changed.
        self.persist(root);
        changed
    }
    fn persist(&mut self, root: &Path) {
        if !self.inbox.is_dirty() {
            return;
        }
        let store = NotificationStore::new(root.to_path_buf());
        if let Err(error) = store.save_if_dirty(&mut self.inbox) {
            tracing::warn!(
                target: "flowy.notifications",
                %error,
                "could not persist notification inbox"
            );
        }
    }
}

fn automation_run_item(
    i18n: &I18n,
    baseline_ms: u64,
    title: &str,
    conv_id: &str,
    run: &Run,
) -> Option<NotificationItem> {
    let status_key = match run.status {
        RunStatus::Succeeded => "notifications.automation_succeeded",
        RunStatus::Failed if run.error.as_deref() == Some("partial") => {
            "chat.status_partial"
        }
        RunStatus::Failed => "notifications.automation_failed",
        RunStatus::Interrupted => "notifications.automation_interrupted",
        RunStatus::Missed => "notifications.automation_missed",
        RunStatus::Skipped => "auto.overlap",
        _ => return None,
    };
    let ts = run.finished_at_ms.unwrap_or(run.created_at_ms);
    let created_at_ms = u64::try_from(ts).ok()?;
    if created_at_ms <= baseline_ms {
        return None;
    }
    let summary = i18n.t(status_key);
    let run_id = run.id.to_string();
    let action = NotificationAction::AutomationRun {
        run_id: run_id.clone(),
        conversation_id: Some(conv_id.to_owned()),
    };
    Some(NotificationItem {
        event_key: NotificationItem::automation_run_key(&run_id),
        kind: NotificationKind::AutomationFinished,
        title: title.to_owned(),
        summary,
        created_at_ms,
        read: false,
        root_session_id: Some(conv_id.to_owned()),
        action,
    })
}

fn sanitize_summary(i18n: &I18n, raw: &str) -> String {
    flowy_studio::sanitize_user_facing_summary(raw, &|k| i18n.t(k))
}

fn is_viewing_session(
    sync: &NotificationSyncContext<'_>,
    root_session_id: &str,
) -> bool {
    let active_root = sync
        .agent
        .active_session_id()
        .map(|id| sync.agent.root_session_id(&id));
    sync.window_active
        && sync.active_screen == Screen::Main
        && sync.active_section == Section::Studio
        && sync.studio_surface == StudioSurface::Chat
        && active_root.as_deref() == Some(root_session_id)
}

fn session_result_to_notification(
    i18n: &I18n,
    result: &SettledSessionResult,
) -> NotificationItem {
    let trimmed = result.title.trim();
    let title = if trimmed.is_empty() {
        i18n.t("dock.new_task")
    } else {
        redact_trace_text(trimmed)
    };
    let clean = if result.summary.trim().is_empty() {
        String::new()
    } else {
        sanitize_summary(i18n, &result.summary)
    };
    let summary = if result.deliverable_count > 0 {
        let count = result.deliverable_count.to_string();
        let prefix =
            i18n.tf("notifications.delivered_files", &[("count", &count)]);
        if clean.is_empty() {
            prefix
        } else {
            format!("{prefix} · {clean}")
        }
    } else if clean.is_empty() {
        i18n.t("notifications.session_completed_fallback")
    } else {
        clean
    };
    let root_id = result.root_session_id.clone();
    NotificationItem {
        event_key: NotificationItem::session_result_key(
            &root_id,
            &result.settlement_key,
        ),
        kind: NotificationKind::SessionCompleted,
        title,
        summary,
        created_at_ms: result.completed_at_ms,
        read: false,
        root_session_id: Some(root_id.clone()),
        action: NotificationAction::Session {
            root_session_id: root_id,
        },
    }
}
