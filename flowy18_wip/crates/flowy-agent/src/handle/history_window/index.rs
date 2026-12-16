//! Incremental per-session turn boundary, typed-ID, and origin-turn indices
//! backing O(window + delta) windowed chat history reads.
//!
//! Never holds `Engine` or `HostState::live` locks; callers pass short-borrowed
//! slices or deltas after releasing outer locks.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

use flowy_agent_core::SessionRecord;
use flowy_agent_core::types::Role;

use super::ChatHistoryRowKind;
use crate::handle::chat_projection::{
    WorkDispatchTurns, verification_dedup_key,
};
use crate::handle::work_events;
use crate::projection::{ChatLine, ChatProjection, estimate_line_bytes};

/// Outcome of syncing [`HistoryBoundaryIndex`] against a borrowed `ChatProjection`.
pub(super) struct BoundarySyncStats {
    pub(super) scanned_lines: usize,
    pub(super) rebuilt: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct HistoryBoundaryIndex {
    instance_id: u64,
    structural_epoch: u64,
    proj_version: u64,
    pub(super) indexed_len: usize,
    head_fp: u64,
    tail_fp: u64,
    /// Line index of each `ChatLine::User` in `projection.lines`.
    pub(super) turn_starts: Vec<usize>,
    /// Approximate heap bytes per base user turn (`turn_starts.len()`).
    pub(super) turn_bytes: Vec<usize>,
    /// Approximate heap bytes of prefix rows (`0..turn_starts[0]`).
    pub(super) prefix_bytes: usize,
    /// Typed `(kind, id) -> latest source line index` for O(1) `Around` lookups.
    typed_id_to_line: HashMap<(ChatHistoryRowKind, String), usize>,
    /// Latest verification line index by canonical `verification_dedup_key`.
    pub(super) report_last_line: HashMap<String, usize>,
    /// Artifact IDs directly present in `projection.lines` (for child dedup).
    pub(super) artifact_ids: BTreeSet<String>,
    /// Indices of rows affecting deliverables/verifications/trace attention,
    /// strictly ascending.
    pub(super) deliverable_rows: Vec<usize>,
    /// Tracked `(line_ix, fingerprint)` of every `ChatLine::Verification` so
    /// in-place `override_used` flips or `upsert_verification_line` `retain`s
    /// invalidate/rebuild without editing every caller.
    verification_checks: Vec<(usize, u64)>,
    /// Tracked line indices of currently `running: true` `ToolCall` rows.
    running_tool_rows: Vec<usize>,
    /// Tracked line indices of `Status { text: "chat.status_delivery_failed" }`
    /// so `retain` in delivery recovery cannot silently shift indices.
    delivery_failed_rows: Vec<usize>,
    /// Incremental dispatch mapping matching `collect_work_dispatch_turns`.
    pub(super) work_turns: WorkDispatchTurns,
    /// Per-current-turn pending tool call names (matching `collect_work_dispatch_turns`).
    pending_tool_names: VecDeque<String>,
    /// Count of `Assistant` (excluding intermediate process rows after the last
    /// tool/reasoning is tracked per turn below) + `AutomationResult` rows in
    /// `projection.lines`.
    pub(super) durable_reply_count: usize,
    /// Per-user-turn counts of `Assistant` rows (to compute `durable_reply_count`
    /// accurately when a single turn appends a second public reply or flushes).
    turn_reply_counts: Vec<usize>,
    /// Count of `Assistant` + `AutomationResult` in prefix (`0..turn_starts[0]`).
    prefix_reply_count: usize,
    /// Cumulative `User` counts are `turn_starts.len()`.
    pub(super) summary_revision: u64,
    /// Running tool calls count (after refreshing `running_tool_rows`).
    pub(super) running_tool_count: usize,
    /// Count of `Verification` rows in `projection.lines`.
    pub(super) verification_count: usize,
    /// User-visible `User` line counts by trimmed text (for `pending_router_followups`
    /// dedup without scanning all `N` lines).
    pub(super) projected_user_text_counts: HashMap<String, usize>,
    /// Whether the session had a previous pending tail count.
    initialized: bool,
}

impl HistoryBoundaryIndex {
    pub(super) fn sync(&mut self, proj: &ChatProjection) -> BoundarySyncStats {
        let lines = &proj.lines;
        let len = lines.len();
        let can_incremental = self.initialized
            && self.instance_id == proj.instance_id()
            && self.structural_epoch == proj.structural_epoch()
            && len >= self.indexed_len
            && slice_head_fp(lines, self.indexed_len) == self.head_fp
            && self.delivery_failed_rows_intact(lines);

        if can_incremental {
            let mut summary_changed = false;
            let mut scanned = 0_usize;

            // Check verification rows (O(#verifications), typically 0..50).
            let mut verifications_shifted = false;
            for (ix, expected_fp) in &mut self.verification_checks {
                scanned += 1;
                if let Some(line @ ChatLine::Verification { .. }) =
                    lines.get(*ix)
                {
                    let fp = verification_fp(line);
                    if fp != *expected_fp {
                        *expected_fp = fp;
                        summary_changed = true;
                    }
                } else {
                    verifications_shifted = true;
                    break;
                }
            }
            if !verifications_shifted {
                let tail_matches =
                    slice_tail_fp(lines, self.indexed_len) == self.tail_fp;
                let tail_only_mutated = !tail_matches
                    && len == self.indexed_len
                    && self.last_turn_header_intact(lines);

                if tail_matches || tail_only_mutated {
                    // Refresh running tool call rows (typically 0..2).
                    let mut running_shifted = false;
                    self.running_tool_rows.retain(|&ix| {
                        scanned += 1;
                        if let Some(ChatLine::ToolCall { running, .. }) =
                            lines.get(ix)
                        {
                            *running
                        } else {
                            running_shifted = true;
                            false
                        }
                    });
                    if !running_shifted {
                        self.running_tool_count = self.running_tool_rows.len();

                        if tail_only_mutated
                            || (len == self.indexed_len
                                && proj.version() != self.proj_version)
                        {
                            // Only the active (last) turn may have been mutated in
                            // place (e.g. `bind_committed_assistant_message_ids`,
                            // `finish_tool_call`, or `push_file_change` fold).
                            let last_start =
                                self.turn_starts.last().copied().unwrap_or(0);
                            scanned += len - last_start;
                            if self.refresh_last_turn_in_place(lines) {
                                summary_changed = true;
                            }
                        }

                        if len > self.indexed_len {
                            let start = self.indexed_len;
                            scanned += len - start;
                            for (offset, line) in
                                lines[start..len].iter().enumerate()
                            {
                                let ix = start + offset;
                                let (is_sum, is_user) =
                                    self.index_line(ix, line);
                                summary_changed |= is_sum;
                                if is_user
                                    && let Some(prev_t) =
                                        self.turn_starts.len().checked_sub(2)
                                {
                                    self.recompute_turn_reply_count(
                                        lines, prev_t,
                                    );
                                }
                            }
                            if let Some(last_turn) =
                                self.turn_starts.len().checked_sub(1)
                            {
                                self.recompute_turn_reply_count(
                                    lines, last_turn,
                                );
                            } else {
                                self.recompute_prefix_reply_count(lines);
                            }
                        }

                        self.indexed_len = len;
                        self.proj_version = proj.version();
                        self.head_fp = slice_head_fp(lines, len);
                        self.tail_fp = slice_tail_fp(lines, len);
                        if summary_changed {
                            self.summary_revision =
                                self.summary_revision.wrapping_add(1);
                        }
                        return BoundarySyncStats {
                            scanned_lines: scanned,
                            rebuilt: false,
                        };
                    }
                }
            }
        }

        self.rebuild(proj);
        BoundarySyncStats {
            scanned_lines: len,
            rebuilt: true,
        }
    }

    fn delivery_failed_rows_intact(&self, lines: &[ChatLine]) -> bool {
        self.delivery_failed_rows.iter().all(|&ix| {
            matches!(
                lines.get(ix),
                Some(ChatLine::Status { text })
                    if text == "chat.status_delivery_failed"
            )
        })
    }

    fn last_turn_header_intact(&self, lines: &[ChatLine]) -> bool {
        match self.turn_starts.last().copied() {
            Some(start) => {
                matches!(lines.get(start), Some(ChatLine::User { .. }))
            }
            None => true,
        }
    }

    fn rebuild(&mut self, proj: &ChatProjection) {
        let lines = &proj.lines;
        let next_sum_rev = self.summary_revision.wrapping_add(1);
        *self = Self {
            instance_id: proj.instance_id(),
            structural_epoch: proj.structural_epoch(),
            proj_version: proj.version(),
            indexed_len: lines.len(),
            head_fp: slice_head_fp(lines, lines.len()),
            tail_fp: slice_tail_fp(lines, lines.len()),
            summary_revision: next_sum_rev,
            initialized: true,
            ..Self::default()
        };
        for (ix, line) in lines.iter().enumerate() {
            let _ = self.index_line(ix, line);
        }
        self.recompute_prefix_reply_count(lines);
        for t in 0..self.turn_starts.len() {
            self.recompute_turn_reply_count(lines, t);
        }
        self.running_tool_count = self.running_tool_rows.len();
    }

    fn refresh_last_turn_in_place(&mut self, lines: &[ChatLine]) -> bool {
        let start = self.turn_starts.last().copied().unwrap_or(0);
        let mut bytes = 0_usize;
        let mut summary_changed = false;
        self.pending_tool_names.clear();
        let current_turn = self.turn_starts.len().checked_sub(1);
        for (offset, line) in lines[start..].iter().enumerate() {
            let ix = start + offset;
            bytes = bytes.saturating_add(estimate_line_bytes(line));
            if let Some((kind, id)) = typed_line_id(line) {
                self.typed_id_to_line.insert((kind, id), ix);
            }
            if matches!(
                line,
                ChatLine::FileChanges { .. } | ChatLine::FileChange { .. }
            ) {
                summary_changed = true;
            }
            match line {
                ChatLine::ToolCall { name, .. } => {
                    self.pending_tool_names.push_back(name.clone());
                }
                ChatLine::ToolResult {
                    text,
                    is_error: false,
                } => {
                    let prev_tool = self.pending_tool_names.pop_front();
                    if let Some(turn) = current_turn {
                        record_work_dispatch(
                            &mut self.work_turns,
                            turn,
                            prev_tool.as_deref(),
                            text,
                        );
                    }
                }
                ChatLine::ToolResult { is_error: true, .. } => {
                    let _ = self.pending_tool_names.pop_front();
                }
                _ => {}
            }
        }
        if let Some(slot) = self.turn_bytes.last_mut() {
            *slot = bytes;
        } else {
            self.prefix_bytes = bytes;
        }
        if let Some(last_turn) = current_turn {
            self.recompute_turn_reply_count(lines, last_turn);
        } else {
            self.recompute_prefix_reply_count(lines);
        }
        summary_changed
    }

    /// Indexes one newly appended line at `ix`; returns `(affects_summary, is_user)`.
    fn index_line(&mut self, ix: usize, line: &ChatLine) -> (bool, bool) {
        let est = estimate_line_bytes(line);
        let mut is_user = false;
        let mut summary_changed = false;

        if let Some((kind, id)) = typed_line_id(line) {
            self.typed_id_to_line.insert((kind, id), ix);
        }

        match line {
            ChatLine::User { text, .. } => {
                is_user = true;
                self.turn_starts.push(ix);
                self.turn_bytes.push(est);
                self.turn_reply_counts.push(0);
                self.pending_tool_names.clear();
                *self
                    .projected_user_text_counts
                    .entry(text.trim().to_owned())
                    .or_insert(0) += 1;
                summary_changed = true;
            }
            _ => {
                if let Some(slot) = self.turn_bytes.last_mut() {
                    *slot = slot.saturating_add(est);
                } else {
                    self.prefix_bytes = self.prefix_bytes.saturating_add(est);
                }
            }
        }

        match line {
            ChatLine::ToolCall { name, running, .. } => {
                self.pending_tool_names.push_back(name.clone());
                if *running {
                    self.running_tool_rows.push(ix);
                    self.running_tool_count = self.running_tool_rows.len();
                }
            }
            ChatLine::ToolResult {
                text,
                is_error: false,
            } => {
                let prev_tool = self.pending_tool_names.pop_front();
                if let Some(turn) = self.turn_starts.len().checked_sub(1) {
                    record_work_dispatch(
                        &mut self.work_turns,
                        turn,
                        prev_tool.as_deref(),
                        text,
                    );
                }
            }
            ChatLine::ToolResult { is_error: true, .. } => {
                let _ = self.pending_tool_names.pop_front();
                self.deliverable_rows.push(ix);
                summary_changed = true;
            }
            ChatLine::FileChange { .. } | ChatLine::FileChanges { .. } => {
                self.deliverable_rows.push(ix);
                summary_changed = true;
            }
            ChatLine::Artifact { artifact_id } => {
                self.artifact_ids.insert(artifact_id.clone());
                self.deliverable_rows.push(ix);
                summary_changed = true;
            }
            ChatLine::Verification {
                report_id,
                artifact_path,
                ..
            } => {
                let key = verification_dedup_key(report_id, artifact_path);
                self.report_last_line.insert(key, ix);
                self.deliverable_rows.push(ix);
                self.verification_checks.push((ix, verification_fp(line)));
                self.verification_count += 1;
                summary_changed = true;
            }
            ChatLine::Status { text }
                if text == "chat.status_delivery_failed" =>
            {
                self.delivery_failed_rows.push(ix);
            }
            _ => {}
        }
        (summary_changed, is_user)
    }

    fn recompute_prefix_reply_count(&mut self, lines: &[ChatLine]) {
        let end = self.turn_starts.first().copied().unwrap_or(lines.len());
        let next = lines[..end]
            .iter()
            .filter(|l| {
                matches!(
                    l,
                    ChatLine::Assistant { .. }
                        | ChatLine::AutomationResult { .. }
                )
            })
            .count();
        self.durable_reply_count = self
            .durable_reply_count
            .saturating_sub(self.prefix_reply_count)
            .saturating_add(next);
        self.prefix_reply_count = next;
    }

    fn recompute_turn_reply_count(&mut self, lines: &[ChatLine], turn: usize) {
        let start = self.turn_starts[turn];
        let end = self
            .turn_starts
            .get(turn + 1)
            .copied()
            .unwrap_or(lines.len());
        // Count `AutomationResult` plus `Assistant` rows positioned after the
        // last process/tool row (matching visible post-fold replies while also
        // counting explicit consecutive writeback `Assistant` rows).
        let last_proc = (start + 1..end).rfind(|&ix| {
            matches!(
                lines[ix],
                ChatLine::Reasoning { .. }
                    | ChatLine::Tool { .. }
                    | ChatLine::ToolCall { .. }
                    | ChatLine::ToolResult { .. }
            )
        });
        let floor = last_proc.map_or(start + 1, |p| p + 1);
        let mut next = 0_usize;
        for (ix, line) in lines[start + 1..end].iter().enumerate() {
            let abs = start + 1 + ix;
            match line {
                ChatLine::AutomationResult { .. } => next += 1,
                ChatLine::Assistant { .. } if abs >= floor => next += 1,
                _ => {}
            }
        }
        let prev = self.turn_reply_counts[turn];
        self.turn_reply_counts[turn] = next;
        self.durable_reply_count = self
            .durable_reply_count
            .saturating_sub(prev)
            .saturating_add(next);
    }

    #[must_use]
    pub(super) fn line_to_turn(&self, line_ix: usize) -> Option<usize> {
        if self.turn_starts.is_empty() {
            return None;
        }
        let pos = self.turn_starts.partition_point(|&s| s <= line_ix);
        pos.checked_sub(1)
    }

    #[must_use]
    pub(super) fn find_line_by_kind_id(
        &self,
        kind: ChatHistoryRowKind,
        id: &str,
    ) -> Option<usize> {
        self.typed_id_to_line.get(&(kind, id.to_owned())).copied()
    }

    #[must_use]
    pub(super) fn find_message_line(&self, id: &str) -> Option<usize> {
        // Match only User or Assistant (never collide with Artifact/Verification/ToolCall).
        let u = self.find_line_by_kind_id(ChatHistoryRowKind::User, id);
        let a = self.find_line_by_kind_id(ChatHistoryRowKind::Assistant, id);
        match (u, a) {
            (Some(ui), Some(ai)) => Some(ui.max(ai)),
            (Some(i), None) | (None, Some(i)) => Some(i),
            (None, None) => None,
        }
    }

    #[must_use]
    pub(super) fn turn_line_range(
        &self,
        first_turn: usize,
        end_turn: usize,
    ) -> std::ops::Range<usize> {
        let total = self.turn_starts.len();
        if total == 0 {
            return 0..self.indexed_len;
        }
        let start = if first_turn == 0 {
            0
        } else {
            self.turn_starts
                .get(first_turn)
                .copied()
                .unwrap_or(self.indexed_len)
        };
        let end = if end_turn >= total {
            self.indexed_len
        } else {
            self.turn_starts[end_turn]
        };
        start..end.max(start)
    }

    #[must_use]
    pub(super) fn turn_anchor_id(
        &self,
        lines: &[ChatLine],
        turn: usize,
    ) -> Option<String> {
        let &ix = self.turn_starts.get(turn)?;
        match lines.get(ix) {
            Some(ChatLine::User {
                message_id: Some(id),
                ..
            }) if !id.trim().is_empty() => Some(id.clone()),
            _ => None,
        }
    }

    #[must_use]
    pub(super) const fn total_turns(&self) -> usize {
        self.turn_starts.len()
    }

    #[must_use]
    pub(super) fn recent_user_lines(
        &self,
        lines: &[ChatLine],
        max_distinct: usize,
    ) -> Vec<ChatLine> {
        let mut rev = Vec::with_capacity(max_distinct);
        let mut last_trimmed: Option<&str> = None;
        for &ix in self.turn_starts.iter().rev() {
            if let Some(line @ ChatLine::User { text, .. }) = lines.get(ix) {
                let t = text.trim();
                if t.is_empty() || last_trimmed == Some(t) {
                    continue;
                }
                last_trimmed = Some(t);
                rev.push(line.clone());
                if rev.len() >= max_distinct {
                    break;
                }
            }
        }
        rev.reverse();
        rev
    }
}

/// Snaps a raw line-index cut `cut` (`1..total_lines`) to a complete-turn
/// boundary, returning `(snapped_turn_index, was_exact_boundary)`.
///
/// Exposed for regression tests mirroring Codex's 399 cut-point counterexample
/// (100 four-line turns -> 99 exact boundaries, 300 internal cuts snapped).
#[cfg(test)]
#[must_use]
pub(super) fn snap_line_cut_to_turn_boundary(
    turn_starts: &[usize],
    cut: usize,
) -> (usize, bool) {
    match turn_starts.binary_search(&cut) {
        Ok(turn_idx) => (turn_idx, true),
        Err(insert_pos) => (insert_pos.saturating_sub(1), false),
    }
}

fn record_work_dispatch(
    work_turns: &mut WorkDispatchTurns,
    turn: usize,
    prev_tool: Option<&str>,
    text: &str,
) {
    if !(text.contains("work_id") || text.contains("\\u")) {
        return;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let Some(work_id) = val
        .get("work_id")
        .and_then(serde_json::Value::as_str)
        .filter(|w| !w.is_empty())
    else {
        return;
    };
    let receipt_id = val
        .get("receipt_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|rid| !rid.is_empty());
    if val.get("receipt_id").is_some()
        || matches!(prev_tool, Some("dispatch_work"))
    {
        work_turns.latest_by_work.insert(work_id.to_owned(), turn);
        if let Some(rid) = receipt_id {
            work_turns
                .by_receipt
                .entry(work_id.to_owned())
                .or_default()
                .entry(rid.to_owned())
                .or_insert(turn);
        }
    }
}

pub(super) fn typed_line_id(
    line: &ChatLine,
) -> Option<(ChatHistoryRowKind, String)> {
    match line {
        ChatLine::User {
            message_id: Some(id),
            ..
        } if !id.trim().is_empty() => {
            Some((ChatHistoryRowKind::User, id.clone()))
        }
        ChatLine::Assistant {
            message_id: Some(id),
            ..
        } if !id.trim().is_empty() => {
            Some((ChatHistoryRowKind::Assistant, id.clone()))
        }
        ChatLine::ToolCall { call_id, .. } if !call_id.trim().is_empty() => {
            Some((ChatHistoryRowKind::ToolCall, call_id.clone()))
        }
        ChatLine::Artifact { artifact_id }
            if !artifact_id.trim().is_empty() =>
        {
            Some((ChatHistoryRowKind::Artifact, artifact_id.clone()))
        }
        ChatLine::Verification { report_id, .. }
            if !report_id.trim().is_empty() =>
        {
            Some((ChatHistoryRowKind::Verification, report_id.clone()))
        }
        ChatLine::AutomationResult {
            meta: Some(meta), ..
        } if !meta.run_id.trim().is_empty() => {
            Some((ChatHistoryRowKind::AutomationResult, meta.run_id.clone()))
        }
        _ => None,
    }
}

fn hash_line_header(h: &mut impl Hasher, line: &ChatLine) {
    std::mem::discriminant(line).hash(h);
    match line {
        ChatLine::User {
            text, message_id, ..
        }
        | ChatLine::Assistant { text, message_id } => {
            message_id.hash(h);
            text.len().hash(h);
            let b = text.as_bytes();
            b[..b.len().min(24)].hash(h);
            b[b.len().saturating_sub(24)..].hash(h);
        }
        ChatLine::ToolCall {
            name,
            call_id,
            running,
            ..
        } => {
            name.hash(h);
            call_id.hash(h);
            running.hash(h);
        }
        ChatLine::ToolResult { text, is_error } => {
            is_error.hash(h);
            text.len().hash(h);
        }
        ChatLine::Artifact { artifact_id } => artifact_id.hash(h),
        ChatLine::Verification { .. } => verification_fp(line).hash(h),
        ChatLine::Status { text } => text.hash(h),
        ChatLine::FileChanges { files } => {
            files.len().hash(h);
            for f in files {
                f.path.hash(h);
                f.added.hash(h);
                f.removed.hash(h);
            }
        }
        ChatLine::FileChange {
            path,
            added,
            removed,
            ..
        } => {
            path.hash(h);
            added.hash(h);
            removed.hash(h);
        }
        ChatLine::Reasoning {
            text,
            duration_secs,
            live,
        } => {
            text.len().hash(h);
            duration_secs.hash(h);
            live.hash(h);
        }
        ChatLine::ArtifactText { text } | ChatLine::Tool { text } => {
            text.len().hash(h);
        }
        ChatLine::TaskReceipt { task_id, goal } => {
            task_id.hash(h);
            goal.len().hash(h);
        }
        ChatLine::Reminder { title, text } => {
            title.hash(h);
            text.len().hash(h);
        }
        ChatLine::AutomationResult { text, meta } => {
            text.len().hash(h);
            if let Some(m) = meta {
                m.run_id.hash(h);
            }
        }
    }
}

fn slice_head_fp(lines: &[ChatLine], bound: usize) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let end = bound.min(lines.len()).min(2);
    for line in &lines[..end] {
        hash_line_header(&mut h, line);
    }
    h.finish()
}

fn slice_tail_fp(lines: &[ChatLine], bound: usize) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let end = bound.min(lines.len());
    let start = end.saturating_sub(2);
    for line in &lines[start..end] {
        hash_line_header(&mut h, line);
    }
    h.finish()
}

fn verification_fp(line: &ChatLine) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let ChatLine::Verification {
        report_id,
        artifact_path,
        artifact_hash,
        ok,
        override_used,
        issues,
        provenance_warnings,
        ..
    } = line
    {
        report_id.hash(&mut h);
        artifact_path.hash(&mut h);
        artifact_hash.hash(&mut h);
        ok.hash(&mut h);
        override_used.hash(&mut h);
        issues.len().hash(&mut h);
        provenance_warnings.len().hash(&mut h);
    }
    h.finish()
}

/// Cursor snapshot read from `window_cache` before entering `Engine::with_session`
/// so `window_cache` and `Engine` are never locked simultaneously.
#[derive(Clone, Debug, Default)]
pub(super) struct OriginCursor {
    pub(super) indexed_len: usize,
    pub(super) first_id: Option<String>,
    pub(super) last_id: Option<String>,
    pub(super) attributions_len: usize,
    pub(super) legacy_key: Option<(usize, usize, Vec<String>)>,
}

#[derive(Clone, Debug)]
pub(super) struct VisibleUserEntry {
    pub(super) msg_id: String,
    pub(super) origin_id: Option<String>,
    pub(super) trimmed_label: String,
}

#[derive(Clone, Debug)]
pub(super) enum OriginDelta {
    Unchanged,
    Append {
        new_len: usize,
        first_id: Option<String>,
        last_id: Option<String>,
        attributions_len: usize,
        new_visible_users: Vec<VisibleUserEntry>,
        new_user_ids: Vec<String>,
    },
    Rebuild {
        new_len: usize,
        first_id: Option<String>,
        last_id: Option<String>,
        attributions_len: usize,
        visible_users: Vec<VisibleUserEntry>,
        user_ids: Vec<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub(super) struct CachedOriginIndex {
    pub(super) indexed_len: usize,
    pub(super) first_id: Option<String>,
    pub(super) last_id: Option<String>,
    pub(super) attributions_len: usize,
    pub(super) origin_to_turn: HashMap<String, usize>,
    pub(super) turn_message_ids: Vec<String>,
    pub(super) user_msg_ids: HashSet<String>,
    pub(super) committed_user_text_counts: HashMap<String, usize>,
    pub(super) legacy_key: Option<(usize, usize, Vec<String>)>,
    pub(super) legacy_work_event_turns: BTreeSet<usize>,
}

impl CachedOriginIndex {
    #[must_use]
    pub(super) fn cursor(&self) -> OriginCursor {
        OriginCursor {
            indexed_len: self.indexed_len,
            first_id: self.first_id.clone(),
            last_id: self.last_id.clone(),
            attributions_len: self.attributions_len,
            legacy_key: self.legacy_key.clone(),
        }
    }

    pub(super) fn compute_delta(
        cursor: &OriginCursor,
        rec: &SessionRecord,
    ) -> OriginDelta {
        let len = rec.messages.len();
        let attr_len = rec.submission_attributions.len();
        let first_id = rec.messages.first().map(|m| m.id.clone());
        let last_id = rec.messages.last().map(|m| m.id.clone());
        let prev_last_matches = cursor.indexed_len == 0
            || rec
                .messages
                .get(cursor.indexed_len - 1)
                .map(|m| m.id.as_str())
                == cursor.last_id.as_deref();
        let first_matches =
            cursor.indexed_len == 0 || first_id == cursor.first_id;

        if len == cursor.indexed_len
            && attr_len == cursor.attributions_len
            && first_matches
            && prev_last_matches
        {
            return OriginDelta::Unchanged;
        }
        let extract = |slice: &[flowy_agent_core::types::Message]| {
            let mut visible = Vec::new();
            let mut user_ids = Vec::new();
            for msg in slice {
                if msg.role == Role::User {
                    user_ids.push(msg.id.clone());
                }
                if work_events::is_visible_user_prompt(msg) {
                    let fallback = msg.text();
                    let label = msg
                        .display_text
                        .as_deref()
                        .unwrap_or(fallback.as_str())
                        .trim()
                        .to_owned();
                    let origin_id = rec
                        .submission_attributions
                        .get(&msg.id)
                        .and_then(|a| a.origin_message_id.clone());
                    visible.push(VisibleUserEntry {
                        msg_id: msg.id.clone(),
                        origin_id,
                        trimmed_label: label,
                    });
                }
            }
            (visible, user_ids)
        };
        if len > cursor.indexed_len && first_matches && prev_last_matches {
            let (new_visible_users, new_user_ids) =
                extract(&rec.messages[cursor.indexed_len..]);
            // If attributions were added for an older message beyond new visible
            // ones, play it safe and rebuild.
            let new_attr_count = new_visible_users
                .iter()
                .filter(|e| rec.submission_attributions.contains_key(&e.msg_id))
                .count();
            if cursor.attributions_len + new_attr_count == attr_len
                || attr_len == cursor.attributions_len
            {
                return OriginDelta::Append {
                    new_len: len,
                    first_id,
                    last_id,
                    attributions_len: attr_len,
                    new_visible_users,
                    new_user_ids,
                };
            }
        }
        let (visible_users, user_ids) = extract(&rec.messages);
        OriginDelta::Rebuild {
            new_len: len,
            first_id,
            last_id,
            attributions_len: attr_len,
            visible_users,
            user_ids,
        }
    }

    pub(super) fn apply_delta(&mut self, delta: OriginDelta) {
        match delta {
            OriginDelta::Unchanged => {}
            OriginDelta::Append {
                new_len,
                first_id,
                last_id,
                attributions_len,
                new_visible_users,
                new_user_ids,
            } => {
                self.indexed_len = new_len;
                self.first_id = first_id;
                self.last_id = last_id;
                self.attributions_len = attributions_len;
                self.user_msg_ids.extend(new_user_ids);
                self.push_visible_users(new_visible_users);
            }
            OriginDelta::Rebuild {
                new_len,
                first_id,
                last_id,
                attributions_len,
                visible_users,
                user_ids,
            } => {
                self.indexed_len = new_len;
                self.first_id = first_id;
                self.last_id = last_id;
                self.attributions_len = attributions_len;
                self.origin_to_turn.clear();
                self.turn_message_ids.clear();
                self.user_msg_ids = user_ids.into_iter().collect();
                self.committed_user_text_counts.clear();
                self.push_visible_users(visible_users);
            }
        }
    }

    fn push_visible_users(&mut self, entries: Vec<VisibleUserEntry>) {
        for entry in entries {
            let turn_idx = self.turn_message_ids.len();
            self.origin_to_turn
                .entry(entry.msg_id.clone())
                .or_insert(turn_idx);
            if let Some(origin) = entry.origin_id {
                self.origin_to_turn.entry(origin).or_insert(turn_idx);
            }
            if !entry.trimmed_label.is_empty() {
                *self
                    .committed_user_text_counts
                    .entry(entry.trimmed_label)
                    .or_insert(0) += 1;
            }
            self.turn_message_ids.push(entry.msg_id);
        }
    }
}

/// Checks whether the legacy pre-S2 work-event projection cache needs refresh.
/// Computed while borrowing `SessionRecord`; the caller executes
/// `persisted_legacy_work_event_projection` **outside** the `Engine` lock to
/// avoid recursive locking on `engine.child_sessions`.
#[must_use]
pub(super) fn pending_legacy_work_event_key(
    rec: &SessionRecord,
    child_ids: &[String],
    has_legacy_unversioned_child: bool,
    prev_key: Option<&(usize, usize, Vec<String>)>,
) -> Option<(usize, usize, Vec<String>)> {
    if rec.role != flowy_agent_core::SessionRole::Router
        || child_ids.is_empty()
        || !has_legacy_unversioned_child
    {
        return None;
    }
    let key = (
        rec.messages.len(),
        rec.question_results.len(),
        child_ids.to_vec(),
    );
    (prev_key != Some(&key)).then_some(key)
}
