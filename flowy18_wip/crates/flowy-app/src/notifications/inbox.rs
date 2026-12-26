//! Core domain types and pure state machine for Flowy 1.8 Notification Center.
//!
//! Names intentionally avoid colliding with `FlowyApp::notice` (transient top
//! status banner) and `flowy_agent_core::Message` (conversation transcript item).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::store::MAX_NOTIFICATION_ITEMS;

pub(super) const SCHEMA_VERSION: u32 = 1;
const MAX_TRACKED_KEYS: usize = 512;

const fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

const fn default_min_reader_version() -> u32 {
    SCHEMA_VERSION
}

/// Filter tabs displayed in the Notification Center popover.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum NotificationTab {
    #[default]
    All,
    /// UI label 「通知」: real OTA app updates (with reserved empty state for
    /// future announcements and customer support replies).
    SystemNotices,
    /// UI label 「消息」: settled background session completions and finished
    /// scheduled automation runs.
    TaskMessages,
}

impl NotificationTab {
    pub const ALL: [Self; 3] =
        [Self::All, Self::SystemNotices, Self::TaskMessages];

    #[must_use]
    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::All => "notifications.tab_all",
            Self::SystemNotices => "notifications.tab_notices",
            Self::TaskMessages => "notifications.tab_messages",
        }
    }
}

/// Source classification of one notification item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    SessionCompleted,
    AutomationFinished,
    AppUpdate,
}

impl NotificationKind {
    #[must_use]
    pub const fn tab(self) -> NotificationTab {
        match self {
            Self::SessionCompleted | Self::AutomationFinished => {
                NotificationTab::TaskMessages
            }
            Self::AppUpdate => NotificationTab::SystemNotices,
        }
    }

    #[must_use]
    pub const fn badge_i18n_key(self) -> &'static str {
        match self {
            Self::SessionCompleted => "notifications.kind_session",
            Self::AutomationFinished => "notifications.kind_automation",
            Self::AppUpdate => "notifications.kind_update",
        }
    }
}

/// Action dispatched when the user activates a notification row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum NotificationAction {
    #[serde(rename = "open_session")]
    Session { root_session_id: String },
    #[serde(rename = "open_automation_run")]
    AutomationRun {
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_id: Option<String>,
    },
    #[serde(rename = "open_settings_about")]
    SettingsAbout,
}

/// One persisted notification entry inside [`NotificationInbox`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationItem {
    pub event_key: String,
    pub kind: NotificationKind,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub read: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_session_id: Option<String>,
    pub action: NotificationAction,
}

impl NotificationItem {
    /// Deterministic deduplication key for a settled conversation result.
    ///
    /// Router and Worker turns belonging to the same user prompt share the same
    /// `settlement_key` (preferring `origin_message_id`), coalescing into one row.
    #[must_use]
    pub fn session_result_key(
        root_session_id: &str,
        settlement_key: &str,
    ) -> String {
        format!("result:{root_session_id}:{settlement_key}")
    }

    /// Deterministic deduplication key for one finished scheduled automation run.
    #[must_use]
    pub fn automation_run_key(run_id: &str) -> String {
        format!("auto:{run_id}")
    }

    /// Deterministic deduplication key for one available/ready OTA app update.
    #[must_use]
    pub fn app_update_key(version: &str) -> String {
        format!("ota:{version}")
    }

    #[must_use]
    pub const fn matches_tab(&self, tab: NotificationTab) -> bool {
        match tab {
            NotificationTab::All => true,
            NotificationTab::SystemNotices => {
                matches!(self.kind.tab(), NotificationTab::SystemNotices)
            }
            NotificationTab::TaskMessages => {
                matches!(self.kind.tab(), NotificationTab::TaskMessages)
            }
        }
    }
}

/// Serializable state persisted per account by [`super::NotificationStore`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationState {
    #[serde(default = "default_schema_version")]
    pub version: u32,
    #[serde(default = "default_min_reader_version")]
    pub min_reader_version: u32,
    /// First-boot / clean-rebuild watermark in epoch milliseconds. Historical
    /// session or automation completions with `created_at_ms <= baseline_ms`
    /// are ignored so pre-existing history never floods unread counters.
    pub baseline_ms: u64,
    pub items: Vec<NotificationItem>,
    /// Ordered FIFO keys already acknowledged as read, kept durable across
    /// restarts so reconciliation never resurrects a cleared unread badge.
    pub read_keys: Vec<String>,
    /// Ordered FIFO keys permanently pruned (deleted conversations).
    pub dismissed_keys: Vec<String>,
}

/// Single-pass unread notification counters for one root conversation row.
#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "explicitly crate-private return type matching pub(crate) session_unread_summary"
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionUnreadSummary {
    pub(crate) total: usize,
    pub(crate) automation: usize,
}

/// In-memory Notification Center state machine owned by `FlowyApp`.
#[derive(Clone, Debug)]
pub struct NotificationInbox {
    state: NotificationState,
    account_key: Option<String>,
    dirty: bool,
    /// Set when the store could not be read safely (e.g. symlink/reparse point
    /// or transient file lock) so `save_if_dirty` fails closed without
    /// overwriting intact data on disk.
    persist_blocked: bool,
}

impl Default for NotificationInbox {
    fn default() -> Self {
        Self::new_empty(0)
    }
}

impl NotificationInbox {
    #[must_use]
    pub const fn new_empty(baseline_ms: u64) -> Self {
        Self {
            state: NotificationState {
                version: SCHEMA_VERSION,
                min_reader_version: SCHEMA_VERSION,
                baseline_ms,
                items: Vec::new(),
                read_keys: Vec::new(),
                dismissed_keys: Vec::new(),
            },
            account_key: None,
            dirty: false,
            persist_blocked: false,
        }
    }

    #[must_use]
    pub(super) fn from_state(
        account_key: Option<String>,
        mut state: NotificationState,
        dirty: bool,
        persist_blocked: bool,
    ) -> Self {
        if !persist_blocked {
            state.version = SCHEMA_VERSION;
            state.min_reader_version = SCHEMA_VERSION;
        }
        dedup_preserve_order(&mut state.read_keys);
        dedup_preserve_order(&mut state.dismissed_keys);
        for item in &mut state.items {
            if contains_key(&state.read_keys, &item.event_key) {
                item.read = true;
            } else if item.read {
                push_unique_key(&mut state.read_keys, &item.event_key);
            }
        }
        sort_and_trim(&mut state.items);
        trim_key_fifo(&mut state.read_keys, &state.items);
        trim_key_fifo(&mut state.dismissed_keys, &state.items);
        Self {
            state,
            account_key,
            dirty,
            persist_blocked,
        }
    }

    #[must_use]
    pub const fn baseline_ms(&self) -> u64 {
        self.state.baseline_ms
    }

    /// Legacy inbox files could contain output or titles copied from the
    /// shared store. Preserve acknowledgements but never render that text.
    pub(crate) fn redact_automation_previews(
        &mut self,
        title: &str,
        unavailable: &str,
        statuses: &[String],
    ) {
        for item in &mut self.state.items {
            if item.kind != NotificationKind::AutomationFinished
                && !matches!(
                    item.action,
                    NotificationAction::AutomationRun { .. }
                )
            {
                continue;
            }
            if item.title != title {
                title.clone_into(&mut item.title);
                self.dirty = true;
            }
            if item.summary != unavailable && !statuses.contains(&item.summary)
            {
                unavailable.clone_into(&mut item.summary);
                self.dirty = true;
            }
        }
    }

    #[must_use]
    pub fn account_key(&self) -> Option<&str> {
        self.account_key.as_deref()
    }

    #[must_use]
    pub(super) const fn state(&self) -> &NotificationState {
        &self.state
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[must_use]
    pub(super) const fn is_persist_blocked(&self) -> bool {
        self.persist_blocked
    }

    pub(super) const fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    /// Idempotently ingests or updates one notification entry by `event_key`.
    ///
    /// - Records older than or equal to `baseline_ms` (except live OTA
    ///   `AppUpdate` notices) are ignored so cold startup never floods unread badges.
    /// - When `is_currently_viewing` is `true`, the item enters history as
    ///   already read without lighting an unread badge.
    /// - Repeated arrivals with the same `event_key` (e.g. Worker delivery +
    ///   Router summary for the same user prompt) merge in place.
    pub fn ingest(
        &mut self,
        mut item: NotificationItem,
        is_currently_viewing: bool,
    ) -> bool {
        if item.event_key.trim().is_empty() {
            return false;
        }
        if item.kind != NotificationKind::AppUpdate
            && self.state.baseline_ms > 0
            && item.created_at_ms <= self.state.baseline_ms
        {
            return false;
        }
        if contains_key(&self.state.dismissed_keys, &item.event_key) {
            return false;
        }

        if let Some(existing) = self
            .state
            .items
            .iter_mut()
            .find(|entry| entry.event_key == item.event_key)
        {
            let title_changed = if !item.title.trim().is_empty()
                && existing.title != item.title
            {
                existing.title = item.title;
                true
            } else {
                false
            };
            let summary_changed = if !item.summary.trim().is_empty()
                && existing.summary != item.summary
            {
                existing.summary = item.summary;
                true
            } else {
                false
            };
            let action_changed = if existing.action == item.action {
                false
            } else {
                existing.action = item.action;
                true
            };
            let content_changed =
                title_changed || summary_changed || action_changed;
            if content_changed && item.created_at_ms > existing.created_at_ms {
                existing.created_at_ms = item.created_at_ms;
            }
            let next_read = existing.read
                || item.read
                || is_currently_viewing
                || contains_key(&self.state.read_keys, &existing.event_key);
            let read_changed = if next_read && !existing.read {
                existing.read = true;
                push_unique_key(&mut self.state.read_keys, &existing.event_key);
                true
            } else {
                false
            };
            let changed = content_changed || read_changed;
            if changed {
                sort_and_trim(&mut self.state.items);
                self.dirty = true;
            }
            return changed;
        }

        if self.state.items.len() >= MAX_NOTIFICATION_ITEMS
            && let Some(tail) = self.state.items.last()
            && compare_notification_order(&item, tail).is_ge()
        {
            return false;
        }
        let is_read = item.read
            || is_currently_viewing
            || contains_key(&self.state.read_keys, &item.event_key);
        item.read = is_read;
        if is_read {
            push_unique_key(&mut self.state.read_keys, &item.event_key);
        }
        self.state.items.push(item);
        sort_and_trim(&mut self.state.items);
        trim_key_fifo(&mut self.state.read_keys, &self.state.items);
        self.dirty = true;
        true
    }

    pub fn mark_read(&mut self, event_key: &str) -> bool {
        if event_key.trim().is_empty() {
            return false;
        }
        let item_changed = if let Some(item) = self
            .state
            .items
            .iter_mut()
            .find(|entry| entry.event_key == event_key)
            && !item.read
        {
            item.read = true;
            true
        } else {
            false
        };
        let key_inserted =
            push_unique_key(&mut self.state.read_keys, event_key);
        let changed = item_changed || key_inserted;
        if changed {
            trim_key_fifo(&mut self.state.read_keys, &self.state.items);
            self.dirty = true;
        }
        changed
    }

    /// Visiting a conversation never acknowledges individual run details.
    pub fn mark_session_read(&mut self, root_session_id: &str) -> bool {
        self.mark_matching_read(|item| {
            item.kind == NotificationKind::SessionCompleted
                && item.root_session_id.as_deref() == Some(root_session_id)
        })
    }

    pub fn mark_all_read(&mut self, tab: NotificationTab) -> bool {
        self.mark_matching_read(|item| item.matches_tab(tab))
    }

    fn mark_matching_read(
        &mut self,
        predicate: impl Fn(&NotificationItem) -> bool,
    ) -> bool {
        let mut changed = false;
        for item in &mut self.state.items {
            if predicate(item) && !item.read {
                item.read = true;
                push_unique_key(&mut self.state.read_keys, &item.event_key);
                changed = true;
            }
        }
        if changed {
            trim_key_fifo(&mut self.state.read_keys, &self.state.items);
            self.dirty = true;
        }
        changed
    }

    /// Removes notifications belonging to an archived or deleted conversation.
    ///
    /// - When `permanent` is `true` (hard deletion), removes all notifications
    ///   bound to `root_session_id` and records their keys in `dismissed_keys`
    ///   so reconciliation never resurrects them.
    /// - When `permanent` is `false` (archive), drops `SessionCompleted` rows
    ///   without permanently blacklisting `dismissed_keys` (archived sessions
    ///   are already excluded by `settled_results`, and unarchiving stays clean).
    pub fn prune_session(
        &mut self,
        root_session_id: &str,
        permanent: bool,
    ) -> bool {
        let before = self.state.items.len();
        self.state.items.retain(|item| {
            let matches_session =
                item.root_session_id.as_deref() == Some(root_session_id);
            let remove = if permanent {
                matches_session
            } else {
                matches_session
                    && item.kind == NotificationKind::SessionCompleted
            };
            if remove {
                if permanent {
                    push_unique_key(
                        &mut self.state.dismissed_keys,
                        &item.event_key,
                    );
                }
                false
            } else {
                true
            }
        });
        let removed = self.state.items.len() != before;
        if removed {
            if permanent {
                trim_key_fifo(
                    &mut self.state.dismissed_keys,
                    &self.state.items,
                );
            }
            self.dirty = true;
        }
        removed
    }

    /// Clears all in-memory account state on sign-out so a subsequent account
    /// never sees the previous user's notifications.
    pub(crate) fn clear_for_sign_out(&mut self, now_ms: u64) {
        self.state = NotificationState {
            version: SCHEMA_VERSION,
            min_reader_version: SCHEMA_VERSION,
            baseline_ms: now_ms,
            items: Vec::new(),
            read_keys: Vec::new(),
            dismissed_keys: Vec::new(),
        };
        self.account_key = None;
        self.dirty = false;
        self.persist_blocked = false;
    }

    #[must_use]
    pub(crate) fn unread_count(&self) -> usize {
        self.state.items.iter().filter(|item| !item.read).count()
    }

    #[must_use]
    pub(crate) fn unread_count_for(&self, tab: NotificationTab) -> usize {
        self.state
            .items
            .iter()
            .filter(|item| !item.read && item.matches_tab(tab))
            .count()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn session_unread_summary(
        &self,
        root_session_id: &str,
    ) -> SessionUnreadSummary {
        let mut summary = SessionUnreadSummary::default();
        for item in &self.state.items {
            if !item.read
                && item.root_session_id.as_deref() == Some(root_session_id)
            {
                summary.total += 1;
                if item.kind == NotificationKind::AutomationFinished {
                    summary.automation += 1;
                }
            }
        }
        summary
    }

    #[must_use]
    pub(crate) fn items(&self, tab: NotificationTab) -> Vec<&NotificationItem> {
        self.state
            .items
            .iter()
            .filter(|item| item.matches_tab(tab))
            .collect()
    }
}

fn contains_key(keys: &[String], target: &str) -> bool {
    keys.iter().any(|key| key == target)
}

fn push_unique_key(keys: &mut Vec<String>, target: &str) -> bool {
    if contains_key(keys, target) {
        return false;
    }
    keys.push(target.to_owned());
    true
}

fn dedup_preserve_order(keys: &mut Vec<String>) {
    let mut seen: HashSet<String> = HashSet::with_capacity(keys.len());
    keys.retain(|key| !key.trim().is_empty() && seen.insert(key.clone()));
}

fn compare_notification_order(
    a: &NotificationItem,
    b: &NotificationItem,
) -> std::cmp::Ordering {
    b.created_at_ms
        .cmp(&a.created_at_ms)
        .then_with(|| a.event_key.cmp(&b.event_key))
}

fn sort_and_trim(items: &mut Vec<NotificationItem>) {
    items.sort_by(compare_notification_order);
    if items.len() > MAX_NOTIFICATION_ITEMS {
        items.truncate(MAX_NOTIFICATION_ITEMS);
    }
}

/// Evicts the oldest non-live keys in FIFO insertion order once `keys` exceeds
/// `MAX_TRACKED_KEYS` (never evicting lexicographically).
fn trim_key_fifo(keys: &mut Vec<String>, live_items: &[NotificationItem]) {
    if keys.len() <= MAX_TRACKED_KEYS {
        return;
    }
    let live: HashSet<&str> = live_items
        .iter()
        .map(|item| item.event_key.as_str())
        .collect();
    let mut excess = keys.len().saturating_sub(MAX_TRACKED_KEYS);
    keys.retain(|key| {
        if excess > 0 && !live.contains(key.as_str()) {
            excess -= 1;
            false
        } else {
            true
        }
    });
}
