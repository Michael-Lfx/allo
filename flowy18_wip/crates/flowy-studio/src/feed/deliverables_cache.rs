//! Cached session deliverables, verification settlement/badges, failed
//! verifications, and artifact lookups for `ChatFeed`. Owns derived cache
//! refresh and read accessors only; does not mutate row history or projections.

use std::collections::HashSet;

use flowy_agent::ChatLine;

use super::ChatFeed;
use super::settlement::{
    DeliverableItem, FailedVerificationItem, analyze_session_verifications,
    attach_badges, collect_settled_entries,
};
use crate::library::LibraryItem;

impl ChatFeed {
    pub(in crate::feed) fn deliverables_source_lines(&self) -> &[ChatLine] {
        self.global_deliverables_lines
            .as_deref()
            .unwrap_or(&self.lines)
    }

    pub(in crate::feed) fn refresh_session_artifacts_cache(&mut self) {
        let mut seen = HashSet::new();
        let mut resolved = Vec::new();
        for line in self.deliverables_source_lines().iter().rev() {
            if let ChatLine::Artifact { artifact_id } = line
                && seen.insert(artifact_id.as_str())
                && let Some(item) = self.artifacts.get(artifact_id)
            {
                resolved.push(item.clone());
            }
        }
        self.cached_session_artifacts = resolved;
    }

    pub(in crate::feed) fn refresh_deliverables_cache(&mut self) {
        let source = self.deliverables_source_lines();
        let (settled, badges, failures) = analyze_session_verifications(source);
        self.cached_failed_verifications = failures
            .into_iter()
            .map(|verdict| {
                let formatted = self.format_verification_issues(verdict.issues);
                let summary = if formatted.is_empty() {
                    self.t("verify.card.failed")
                } else {
                    formatted.join(" · ")
                };
                FailedVerificationItem {
                    report_id: verdict.report_id.to_owned(),
                    artifact_path: verdict.artifact_path.to_owned(),
                    issue_count: verdict.issues.len(),
                    summary,
                }
            })
            .collect();
        let source = self.deliverables_source_lines();
        let latest_entries = collect_settled_entries(source, &settled, true);
        let all_entries = collect_settled_entries(source, &settled, false);
        let has_source_trace_attention = source.iter().any(|line| match line {
            ChatLine::ToolResult { is_error: true, .. } => true,
            ChatLine::Verification {
                provenance_warnings,
                ..
            } => flowy_agent::provenance_warning_count(provenance_warnings) > 0,
            _ => false,
        });
        self.cached_latest_items = latest_entries
            .clone()
            .map(|entries| attach_badges(entries, &badges));
        self.cached_all_items =
            all_entries.map(|entries| attach_badges(entries, &badges));
        self.cached_latest_deliverables = latest_entries;
        self.cached_has_trace_attention =
            !self.cached_failed_verifications.is_empty()
                || has_source_trace_attention;
        self.verification_settlement = settled;
        self.verification_badges = badges;
        self.refresh_session_artifacts_cache();
    }

    /// The most recent turn's deliverable files for the drawer toggle,
    /// combining file-change summaries with verified/overridden artifacts
    /// while excluding failed unverified verification cards (§8.3).
    pub(crate) fn latest_deliverables(
        &self,
    ) -> Option<Vec<flowy_agent::FileEntry>> {
        self.cached_latest_deliverables.clone()
    }

    pub fn latest_deliverable_items(&self) -> Option<Vec<DeliverableItem>> {
        self.cached_latest_items.clone()
    }

    pub fn all_deliverable_items(&self) -> Option<Vec<DeliverableItem>> {
        self.cached_all_items.clone()
    }

    #[must_use]
    pub fn failed_verifications(&self) -> &[FailedVerificationItem] {
        &self.cached_failed_verifications
    }

    #[must_use]
    pub fn session_artifacts(&self) -> &[LibraryItem] {
        &self.cached_session_artifacts
    }

    #[must_use]
    pub const fn has_trace_attention(&self) -> bool {
        self.cached_has_trace_attention
    }

    /// Cached count of current-session deliverables (O(1) for `top_bar`).
    #[must_use]
    pub(crate) fn latest_deliverable_count(&self) -> usize {
        self.cached_latest_deliverables.as_ref().map_or(0, Vec::len)
    }

    /// Collects all settled workspace deliverable items (with verification
    /// badges) from an arbitrary session's chat lines without borrowing the
    /// active Router feed (used to populate strictly scoped child Work drawers).
    #[must_use]
    pub(crate) fn collect_all_deliverable_items(
        lines: &[ChatLine],
    ) -> Vec<DeliverableItem> {
        let (settled, badges, _) = analyze_session_verifications(lines);
        collect_settled_entries(lines, &settled, false)
            .map_or_else(Vec::new, |entries| attach_badges(entries, &badges))
    }

    pub(crate) fn contains_workspace_file(&self, path: &str) -> bool {
        let key = crate::ports::canonical_path_key(path);
        !key.is_empty()
            && self.cached_all_items.as_ref().is_some_and(|items| {
                items.iter().any(|item| {
                    crate::ports::canonical_path_key(&item.entry.path) == key
                })
            })
    }

    pub(crate) fn preview_artifact_available(
        &self,
        id: &str,
        work: &str,
    ) -> bool {
        self.artifacts.get(id).is_some_and(|item| {
            item.source_session_id == work
                && !item.pending
                && !item.source_deleted
                && !item.source_unavailable
                && item.availability
                    == crate::library::ArtifactAvailability::Available
        })
    }

    /// Returns `true` when `path` has an unsettled failed verification as its
    /// latest chronological verdict in the active session (§8.3).
    #[must_use]
    pub(crate) fn is_path_failed(&self, path: &str) -> bool {
        let key = crate::ports::canonical_path_key(path);
        self.verification_settlement.get(&key) == Some(&false)
    }

    /// Filters a historical file list against the session's latest
    /// verification settlement and deduplicates canonical paths (§8.3).
    pub(crate) fn filter_settled_deliverables(
        &self,
        files: Vec<flowy_agent::FileEntry>,
    ) -> Vec<flowy_agent::FileEntry> {
        let mut seen = HashSet::new();
        files
            .into_iter()
            .filter(|file| {
                let key = crate::ports::canonical_path_key(&file.path);
                self.verification_settlement.get(&key) != Some(&false)
                    && seen.insert(key)
            })
            .collect()
    }

    pub fn filter_settled_deliverable_items(
        &self,
        files: Vec<flowy_agent::FileEntry>,
    ) -> Vec<DeliverableItem> {
        let filtered = self.filter_settled_deliverables(files);
        attach_badges(filtered, &self.verification_badges)
    }
}
