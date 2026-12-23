//! Chat projection owned by the host.
//!
//! The durable index stores these rows. The projection itself is fed by the
//! engine observer (text deltas, tool lifecycle) and never interprets provider
//! wire types, so this crate no longer depends on any agent kernel.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

static NEXT_PROJECTION_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

fn next_projection_instance_id() -> u64 {
    NEXT_PROJECTION_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatLine {
    User {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        submission: Option<Box<crate::PromptSubmission>>,
    },
    Assistant {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    /// Original document text read and verified by the host.
    ArtifactText {
        text: String,
    },
    Reasoning {
        text: String,
        #[serde(default)]
        duration_secs: u64,
        #[serde(default)]
        live: bool,
    },
    /// Legacy flat tool row (persisted sessions).
    Tool {
        text: String,
    },
    ToolCall {
        name: String,
        #[serde(default)]
        target: String,
        #[serde(default)]
        call_id: String,
        #[serde(default)]
        running: bool,
    },
    ToolResult {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        call_id: String,
        text: String,
        #[serde(default)]
        is_error: bool,
    },
    Status {
        text: String,
    },
    TaskReceipt {
        task_id: String,
        goal: String,
    },
    /// One file the agent changed, summarised for the chat card.
    FileChange {
        path: String,
        /// Named `change` because `kind` is the enum's own serde tag.
        change: FileChangeKind,
        added: u32,
        removed: u32,
        /// Non-text content: line counts carry no meaning, so the card says so
        /// instead of printing zeros.
        #[serde(default)]
        binary: bool,
    },
    /// Every file one turn touched, folded into a single summary row so a long
    /// turn does not stack one card per tool call.
    FileChanges {
        files: Vec<FileEntry>,
    },
    Artifact {
        artifact_id: String,
    },
    /// Fixed text posted by a reminder automation. Kept as its own row kind so
    /// the turn-folding in the studio never merges repeated reminders into the
    /// process block.
    Reminder {
        title: String,
        text: String,
    },
    /// Result of an automation run written back to the conversation. Its own
    /// row kind so the turn-folding in the studio never swallows it as an
    /// intermediate `Assistant` message of the previous turn.
    AutomationResult {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        meta: Option<Box<flowy_agent_core::AutomationResultMetadata>>,
    },
    /// Verification conclusion card (§8.3): renders per-issue localized codes,
    /// short SHA-256 fingerprint, optional non-blocking L3 semantic hint, and
    /// explicit override confirmation state.
    Verification {
        report_id: String,
        artifact_path: String,
        artifact_hash: String,
        ok: bool,
        #[serde(default)]
        issues: Vec<VerificationIssue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        semantic_hint: Option<String>,
        #[serde(default)]
        override_used: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        provenance_warnings: Vec<String>,
        /// Owning session ID when projected from a child Worker onto a parent
        /// Router timeline (`None` for lines owned directly by the active session).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_session_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationIssue {
    pub code: String,
    pub field: String,
}

/// How a file changed during one settled tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Add,
    Update,
    Delete,
    Move,
}

/// One file inside a turn summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub change: FileChangeKind,
    pub added: u32,
    pub removed: u32,
    #[serde(default)]
    pub binary: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnStatus {
    #[default]
    Idle,
    Running,
    WaitingForUser,
    Stopping,
    SavingFiles,
    DeliveryFailed,
    Completed,
    Stopped,
    Error {
        message: String,
    },
}

impl TurnStatus {
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Idle => "chat.status_idle",
            Self::Running => "chat.status_running",
            Self::WaitingForUser => "chat.status_waiting_for_user",
            Self::Stopping => "chat.status_stopping",
            Self::SavingFiles => "chat.status_saving_files",
            Self::DeliveryFailed => "chat.status_delivery_failed",
            Self::Completed => "chat.status_completed",
            Self::Stopped => "chat.status_stopped",
            Self::Error { .. } => "chat.status_error",
        }
    }

    #[must_use]
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Running | Self::Stopping | Self::SavingFiles)
    }
}

#[derive(Debug)]
pub struct ChatProjection {
    pub lines: Vec<ChatLine>,
    pending: String,
    pending_reasoning: String,
    reasoning_started: Option<std::time::Instant>,
    /// Unique per-instance identity (fresh on `Default`/`Clone`/`from_lines`)
    /// so external incremental window caches cannot suffer allocator ABA reuse.
    instance_id: u64,
    /// Monotonic mutation counter bumped by `ChatProjection` mutators.
    version: u64,
    /// Bumped on non-append structural mutations (e.g. `retain`).
    structural_epoch: u64,
}

impl Default for ChatProjection {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            pending: String::new(),
            pending_reasoning: String::new(),
            reasoning_started: None,
            instance_id: next_projection_instance_id(),
            version: 0,
            structural_epoch: 0,
        }
    }
}

impl Clone for ChatProjection {
    fn clone(&self) -> Self {
        Self {
            lines: self.lines.clone(),
            pending: self.pending.clone(),
            pending_reasoning: self.pending_reasoning.clone(),
            reasoning_started: self.reasoning_started,
            instance_id: next_projection_instance_id(),
            version: self.version,
            structural_epoch: self.structural_epoch,
        }
    }
}

/// Semantic role assigned by the host projection for each row in `ChatHistory::rows`.
///
/// Legacy fixtures that construct `ChatHistory` via `..Default::default()` leave
/// `roles` empty; consumers treat missing indices as [`Self::Legacy`].
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ChatLineRole {
    #[default]
    Legacy,
    User,
    Process,
    PublicReply,
    HostFact,
}

/// Deterministic host-side status phase for one user question turn.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum QuestionTurnPhase {
    #[default]
    Processing,
    Queued,
    Running,
    Retrying,
    WaitingForUser,
    Completed,
    Stopped,
    Failed,
    NeedsVerification,
}

/// Host-anchored status metadata bound to one user question turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionTurnStatus {
    /// Deterministic anchor (`msg:<id>` or `turn:<turn_idx>`).
    pub origin_key: String,
    /// Zero-based user turn index matching ordered `ChatLine::User` rows.
    pub turn_index: usize,
    pub phase: QuestionTurnPhase,
    /// Short user-facing goal or topic label after real host dispatch/acceptance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    /// Short sanitized progress hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_hint: Option<String>,
    /// Primary child work id when scheduled to a worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    /// Pending interaction card id when `phase == WaitingForUser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ChatHistory {
    pub rows: Vec<ChatLine>,
    /// Parallel semantic role per row in `rows`; empty on legacy fixtures.
    pub roles: Vec<ChatLineRole>,
    /// Stable per-question host status anchors for turns that need an explicit badge.
    pub question_statuses: Vec<QuestionTurnStatus>,
    pub streaming: Option<usize>,
    pub status: TurnStatus,
    /// Trailing user rows accepted for later execution, outside the active turn.
    pub pending_user_rows: usize,
}

impl ChatHistory {
    /// Return the semantic role for `row_ix`, falling back to `Legacy` when
    /// callers or fixtures did not populate parallel `roles`.
    #[must_use]
    pub fn role_at(&self, row_ix: usize) -> ChatLineRole {
        self.roles
            .get(row_ix)
            .copied()
            .unwrap_or(ChatLineRole::Legacy)
    }
}

impl ChatProjection {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_lines(lines: Vec<ChatLine>) -> Self {
        Self {
            lines,
            ..Self::default()
        }
    }

    #[inline]
    const fn bump(&mut self) {
        self.version = self.version.wrapping_add(1);
    }

    #[inline]
    #[must_use]
    pub(crate) const fn instance_id(&self) -> u64 {
        self.instance_id
    }

    #[inline]
    #[must_use]
    pub(crate) const fn version(&self) -> u64 {
        self.version
    }

    #[inline]
    #[must_use]
    pub(crate) const fn structural_epoch(&self) -> u64 {
        self.structural_epoch
    }

    /// Marks an in-place or structural mutation of `self.lines` (such as
    /// `retain`, `pop`, verification replacement, or binding committed IDs)
    /// so [`crate::handle::history_window`] forces a full re-index.
    #[inline]
    pub(crate) const fn mark_structural_mutation(&mut self) {
        self.structural_epoch = self.structural_epoch.wrapping_add(1);
        self.bump();
    }

    #[inline]
    #[must_use]
    pub(crate) const fn has_pending_text(&self) -> bool {
        !self.pending.is_empty()
    }

    #[inline]
    #[must_use]
    pub(crate) fn pending_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.pending.len().hash(&mut h);
        self.pending_reasoning.len().hash(&mut h);
        if !self.pending.is_empty() {
            let b = self.pending.as_bytes();
            let head = b.len().min(32);
            b[..head].hash(&mut h);
            let tail = b.len().saturating_sub(32);
            b[tail..].hash(&mut h);
        }
        if !self.pending_reasoning.is_empty() {
            let b = self.pending_reasoning.as_bytes();
            let head = b.len().min(32);
            b[..head].hash(&mut h);
            let tail = b.len().saturating_sub(32);
            b[tail..].hash(&mut h);
        }
        h.finish()
    }

    /// Clones strictly `self.lines[range]` plus in-flight reasoning/assistant
    /// rows when `include_pending` is true.
    #[must_use]
    pub(crate) fn visible_slice(
        &self,
        range: std::ops::Range<usize>,
        include_pending: bool,
    ) -> Vec<ChatLine> {
        let extra = if include_pending {
            usize::from(!self.pending_reasoning.is_empty())
                + usize::from(!self.pending.is_empty())
        } else {
            0
        };
        let mut out = Vec::with_capacity(range.len() + extra);
        out.extend_from_slice(&self.lines[range]);
        if include_pending {
            if !self.pending_reasoning.is_empty() {
                let duration_secs = self
                    .reasoning_started
                    .map_or(0, |started| started.elapsed().as_secs());
                out.push(ChatLine::Reasoning {
                    text: self.pending_reasoning.clone(),
                    duration_secs,
                    live: true,
                });
            }
            if !self.pending.is_empty() {
                out.push(ChatLine::Assistant {
                    text: self.pending.clone(),
                    message_id: None,
                });
            }
        }
        out
    }

    #[cfg(test)]
    pub fn push_user(&mut self, text: impl Into<String>) {
        self.push_user_with_submission(text, None, None);
    }

    pub fn push_user_with_submission(
        &mut self,
        text: impl Into<String>,
        message_id: Option<String>,
        submission: Option<crate::PromptSubmission>,
    ) {
        self.lines.push(ChatLine::User {
            text: text.into(),
            message_id,
            submission: submission.map(Box::new),
        });
        self.bump();
    }

    /// Accumulate streamed assistant text; ends the reasoning clock on the
    /// first text delta so the reported thinking duration excludes generation.
    pub fn apply_text(&mut self, delta: &str) {
        self.flush_reasoning();
        self.pending.push_str(delta);
    }

    pub(crate) fn active_turn_assistant_texts(&self) -> Vec<&str> {
        let start = self
            .lines
            .iter()
            .rposition(|line| matches!(line, ChatLine::User { .. }))
            .map_or(0, |idx| idx + 1);
        let mut texts: Vec<&str> = self.lines[start..]
            .iter()
            .filter_map(|line| match line {
                ChatLine::Assistant { text, .. } if !text.trim().is_empty() => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect();
        if !self.pending.trim().is_empty() {
            texts.push(self.pending.as_str());
        }
        texts
    }

    /// Accumulate streamed reasoning; it is finalized when the turn ends.
    pub fn apply_reasoning(&mut self, delta: &str) {
        if self.reasoning_started.is_none() {
            self.reasoning_started = Some(std::time::Instant::now());
        }
        self.pending_reasoning.push_str(delta);
    }

    /// Move accumulated reasoning into a durable row.
    pub fn flush_reasoning(&mut self) {
        if self.pending_reasoning.is_empty() {
            self.reasoning_started = None;
            return;
        }
        let duration_secs = self
            .reasoning_started
            .take()
            .map_or(0, |started| started.elapsed().as_secs());
        let text = std::mem::take(&mut self.pending_reasoning);
        self.lines.push(ChatLine::Reasoning {
            text,
            duration_secs,
            live: false,
        });
        self.bump();
    }

    /// Move accumulated reasoning and text into durable rows.
    pub fn flush(&mut self) {
        self.flush_reasoning();
        if self.pending.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.pending);
        self.lines.push(ChatLine::Assistant {
            text,
            message_id: None,
        });
        self.bump();
    }

    /// Binds persisted assistant [`flowy_agent_core::MessageId`] values onto the
    /// current turn's `ChatLine::Assistant` rows after `history.json` commits.
    pub(crate) fn bind_committed_assistant_message_ids(
        &mut self,
        messages: &[flowy_agent_core::Message],
    ) {
        self.flush();
        let start = self
            .lines
            .iter()
            .rposition(|line| matches!(line, ChatLine::User { .. }))
            .map_or(0, |idx| idx + 1);
        bind_assistant_message_ids(&mut self.lines[start..], messages, false);
        self.mark_structural_mutation();
    }

    /// Rows the UI should render now, including in-flight rows.
    #[must_use]
    pub fn visible_lines(&self) -> Vec<ChatLine> {
        let mut lines = self.lines.clone();
        self.append_pending_lines(&mut lines);
        lines
    }

    /// Append the same live suffix to a separately projected settled history.
    pub(crate) fn append_pending_lines(&self, lines: &mut Vec<ChatLine>) {
        if !self.pending_reasoning.is_empty() {
            let duration_secs = self
                .reasoning_started
                .map_or(0, |started| started.elapsed().as_secs());
            lines.push(ChatLine::Reasoning {
                text: self.pending_reasoning.clone(),
                duration_secs,
                live: true,
            });
        }
        if !self.pending.is_empty() {
            lines.push(ChatLine::Assistant {
                text: self.pending.clone(),
                message_id: None,
            });
        }
    }

    #[must_use]
    pub fn streaming_row(&self) -> Option<usize> {
        (!self.pending.is_empty()).then_some(
            self.lines.len() + usize::from(!self.pending_reasoning.is_empty()),
        )
    }

    pub fn push_tool_call(
        &mut self,
        name: impl Into<String>,
        target: impl Into<String>,
        call_id: impl Into<String>,
    ) {
        self.flush();
        self.lines.push(ChatLine::ToolCall {
            name: name.into(),
            target: target.into(),
            call_id: call_id.into(),
            running: true,
        });
        self.bump();
    }

    /// Mark the call finished and append its result row.
    pub fn finish_tool_call(
        &mut self,
        call_id: &str,
        text: impl Into<String>,
        is_error: bool,
    ) {
        for line in self.lines.iter_mut().rev() {
            if let ChatLine::ToolCall {
                call_id: id,
                running,
                ..
            } = line
                && id == call_id
            {
                *running = false;
                break;
            }
        }
        self.lines.push(ChatLine::ToolResult {
            call_id: call_id.to_owned(),
            text: text.into(),
            is_error,
        });
        self.bump();
    }

    /// Append the file-change row for a tool call that already settled.
    /// Consecutive writes to the same path fold into one row so a turn that
    /// rewrites a file several times does not produce duplicate cards.
    pub fn push_file_change(
        &mut self,
        path: impl Into<String>,
        kind: FileChangeKind,
        added: u32,
        removed: u32,
        binary: bool,
    ) {
        let before_len = self.lines.len();
        Self::push_file_change_into(
            &mut self.lines,
            path,
            kind,
            added,
            removed,
            binary,
        );
        if self.lines.len() == before_len {
            self.mark_structural_mutation();
        } else {
            self.bump();
        }
    }

    /// Shared single-source-of-truth helper folding one settled file change
    /// into the active turn's [`ChatLine::FileChanges`] summary row (used by
    /// both live [`ChatProjection::push_file_change`] and cold history
    /// reprojection).
    pub(crate) fn push_file_change_into(
        lines: &mut Vec<ChatLine>,
        path: impl Into<String>,
        kind: FileChangeKind,
        added: u32,
        removed: u32,
        binary: bool,
    ) {
        let path = path.into();
        let entry = FileEntry {
            path: path.clone(),
            change: kind,
            added,
            removed,
            binary,
        };
        // Fold into this turn's summary row. The turn starts at the last user
        // message, so walking back stops there.
        for line in lines.iter_mut().rev() {
            match line {
                ChatLine::FileChanges { files } => {
                    if let Some(existing) =
                        files.iter_mut().find(|f| f.path == path)
                    {
                        existing.added = existing.added.saturating_add(added);
                        existing.removed =
                            existing.removed.saturating_add(removed);
                        existing.binary = existing.binary || binary;
                    } else {
                        files.push(entry);
                    }
                    return;
                }
                ChatLine::User { .. } => break,
                _ => {}
            }
        }
        lines.push(ChatLine::FileChanges { files: vec![entry] });
    }
}

pub fn bind_assistant_message_ids(
    lines: &mut [ChatLine],
    messages: &[flowy_agent_core::Message],
    match_by_text: bool,
) {
    let entries: Vec<(&str, &str)> = messages
        .iter()
        .filter(|m| m.role == flowy_agent_core::Role::Assistant)
        .flat_map(|m| {
            m.content.iter().filter_map(move |b| match b {
                flowy_agent_core::ContentBlock::Text { text }
                    if !text.is_empty() =>
                {
                    Some((m.id.as_str(), text.as_str()))
                }
                _ => None,
            })
        })
        .collect();
    if entries.is_empty() {
        return;
    }
    let unbound: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| match l {
            ChatLine::Assistant {
                message_id: None, ..
            } => Some(i),
            _ => None,
        })
        .collect();
    if !match_by_text || unbound.len() == entries.len() {
        let skip = unbound.len().saturating_sub(entries.len());
        for (idx, (id, _)) in unbound.into_iter().skip(skip).zip(entries) {
            if let ChatLine::Assistant { message_id, .. } = &mut lines[idx] {
                *message_id = Some(id.to_owned());
            }
        }
        return;
    }
    let mut cursor = 0;
    for idx in unbound {
        let Some(ChatLine::Assistant { text, .. }) = lines.get(idx) else {
            continue;
        };
        if let Some(pos) = entries[cursor..].iter().position(|(_, t)| t == text)
        {
            let id = entries[cursor + pos].0;
            cursor += pos + 1;
            if let ChatLine::Assistant { message_id, .. } = &mut lines[idx] {
                *message_id = Some(id.to_owned());
            }
        }
    }
}

/// Cheap approximate heap-byte estimate for window byte budgeting and stats.
#[must_use]
pub fn estimate_line_bytes(line: &ChatLine) -> usize {
    const BASE: usize = 64;
    match line {
        ChatLine::User {
            text, message_id, ..
        }
        | ChatLine::Assistant { text, message_id } => {
            BASE + text.len() + message_id.as_ref().map_or(0, String::len)
        }
        ChatLine::ArtifactText { text }
        | ChatLine::Reasoning { text, .. }
        | ChatLine::Tool { text }
        | ChatLine::Status { text } => BASE + text.len(),
        ChatLine::ToolResult { text, call_id, .. } => {
            BASE + text.len() + call_id.len()
        }
        ChatLine::ToolCall {
            name,
            target,
            call_id,
            ..
        } => BASE + name.len() + target.len() + call_id.len(),
        ChatLine::TaskReceipt { task_id, goal } => {
            BASE + task_id.len() + goal.len()
        }
        ChatLine::FileChange { path, .. } => BASE + path.len(),
        ChatLine::FileChanges { files } => {
            BASE + files.iter().map(|f| 32 + f.path.len()).sum::<usize>()
        }
        ChatLine::Artifact { artifact_id } => BASE + artifact_id.len(),
        ChatLine::Reminder { title, text } => BASE + title.len() + text.len(),
        ChatLine::AutomationResult { text, meta } => {
            BASE + text.len()
                + meta.as_ref().map_or(0, |m| {
                    m.title.len()
                        + m.prompt.len()
                        + m.full_body.as_ref().map_or(0, String::len)
                })
        }
        ChatLine::Verification {
            report_id,
            artifact_path,
            artifact_hash,
            issues,
            semantic_hint,
            provenance_warnings,
            source_session_id,
            ..
        } => {
            BASE + report_id.len()
                + artifact_path.len()
                + artifact_hash.len()
                + issues
                    .iter()
                    .map(|i| i.code.len() + i.field.len())
                    .sum::<usize>()
                + semantic_hint.as_ref().map_or(0, String::len)
                + provenance_warnings.iter().map(String::len).sum::<usize>()
                + source_session_id.as_ref().map_or(0, String::len)
        }
    }
}

#[cfg(test)]
mod streaming_tests {
    use super::{ChatLine, ChatProjection};

    #[test]
    fn tools_settle_the_preceding_assistant_fragment_in_place() {
        let mut projection = ChatProjection::new();
        projection.push_user("question");
        projection.apply_text("before");
        assert_eq!(projection.streaming_row(), Some(1));
        projection.push_tool_call("tool", "", "call");
        assert_eq!(projection.streaming_row(), None);
        projection.finish_tool_call("call", "out", false);
        projection.apply_text("after");
        assert_eq!(projection.streaming_row(), Some(4));
        let rows = projection.visible_lines();
        assert!(
            matches!(&rows[1], ChatLine::Assistant { text, .. } if text == "before")
        );
        assert!(matches!(&rows[2], ChatLine::ToolCall { .. }));
        assert!(
            matches!(&rows[4], ChatLine::Assistant { text, .. } if text == "after")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{ChatLine, ChatProjection, FileChangeKind, TurnStatus};

    #[test]
    fn one_turn_folds_every_file_into_a_single_row() {
        let mut projection = ChatProjection::new();
        projection.push_user("build it");
        projection.push_tool_call("write_file", "a.rs", "c1");
        projection.push_file_change("a.rs", FileChangeKind::Add, 3, 0, false);
        projection.push_tool_call("write_file", "b.rs", "c2");
        projection.push_file_change("b.rs", FileChangeKind::Add, 5, 0, false);

        let rows = projection.visible_lines();
        let summaries: Vec<_> = rows
            .iter()
            .filter_map(|line| match line {
                ChatLine::FileChanges { files } => Some(files),
                _ => None,
            })
            .collect();
        assert_eq!(summaries.len(), 1, "one summary per turn");
        assert_eq!(summaries[0].len(), 2);
        let added: u32 = summaries[0].iter().map(|file| file.added).sum();
        assert_eq!(added, 8);
    }

    #[test]
    fn rewriting_a_file_in_one_turn_accumulates() {
        let mut projection = ChatProjection::new();
        projection.push_user("edit");
        projection.push_file_change(
            "a.rs",
            FileChangeKind::Update,
            2,
            1,
            false,
        );
        projection.push_file_change(
            "a.rs",
            FileChangeKind::Update,
            4,
            3,
            false,
        );

        let rows = projection.visible_lines();
        let Some(ChatLine::FileChanges { files }) = rows
            .iter()
            .find(|line| matches!(line, ChatLine::FileChanges { .. }))
        else {
            panic!("expected one summary row");
        };
        assert_eq!(files.len(), 1, "same path must not duplicate");
        assert_eq!((files[0].added, files[0].removed), (6, 4));
    }

    #[test]
    fn a_new_user_turn_starts_a_new_summary() {
        let mut projection = ChatProjection::new();
        projection.push_user("one");
        projection.push_file_change("a.rs", FileChangeKind::Add, 1, 0, false);
        projection.push_user("two");
        projection.push_file_change("b.rs", FileChangeKind::Add, 2, 0, false);

        let summaries = projection
            .visible_lines()
            .iter()
            .filter(|line| matches!(line, ChatLine::FileChanges { .. }))
            .count();
        assert_eq!(summaries, 2, "each user turn owns its own summary");
    }

    #[test]
    fn text_is_visible_while_streaming_and_durable_after_flush() {
        let mut projection = ChatProjection::new();
        projection.push_user("hi");
        projection.apply_text("hel");
        projection.apply_text("lo");
        assert_eq!(
            projection.visible_lines(),
            vec![
                ChatLine::User {
                    text: "hi".into(),
                    message_id: None,
                    submission: None,
                },
                ChatLine::Assistant {
                    text: "hello".into(),
                    message_id: None,
                }
            ]
        );
        assert_eq!(projection.lines.len(), 1);
        projection.flush();
        assert_eq!(projection.lines.len(), 2);
        assert_eq!(
            projection.lines[1],
            ChatLine::Assistant {
                text: "hello".into(),
                message_id: None,
            }
        );
    }

    #[test]
    fn reasoning_is_visible_live_and_finalized_on_flush() {
        let mut projection = ChatProjection::new();
        projection.apply_reasoning("think");
        projection.apply_reasoning("ing");
        let visible = projection.visible_lines();
        assert!(matches!(
            visible.last(),
            Some(ChatLine::Reasoning { text, live: true, .. }) if text == "thinking"
        ));
        projection.flush();
        assert!(matches!(
            projection.lines.last(),
            Some(ChatLine::Reasoning { text, live: false, .. }) if text == "thinking"
        ));
    }

    #[test]
    fn first_text_delta_ends_the_reasoning_row() {
        let mut projection = ChatProjection::new();
        projection.apply_reasoning("think");
        projection.apply_text("answer");
        assert!(matches!(
            projection.lines.first(),
            Some(ChatLine::Reasoning { text, live: false, .. }) if text == "think"
        ));
        assert_eq!(
            projection.visible_lines().last(),
            Some(&ChatLine::Assistant {
                text: "answer".into(),
                message_id: None,
            })
        );
    }

    #[test]
    fn tool_result_marks_the_matching_call_finished() {
        let mut projection = ChatProjection::new();
        projection.push_tool_call("read_file", "a.txt", "call-1");
        projection.finish_tool_call("call-1", "contents", false);
        assert!(matches!(
            &projection.lines[0],
            ChatLine::ToolCall { running: false, .. }
        ));
        assert_eq!(
            projection.lines[1],
            ChatLine::ToolResult {
                call_id: "call-1".into(),
                text: "contents".into(),
                is_error: false
            }
        );
    }

    #[test]
    fn legacy_rows_keep_their_wire_shape() {
        let line: ChatLine =
            serde_json::from_str(r#"{"kind":"tool","text":"legacy"}"#).unwrap();
        assert_eq!(
            line,
            ChatLine::Tool {
                text: "legacy".into()
            }
        );
        let legacy_user: ChatLine =
            serde_json::from_str(r#"{"kind":"user","text":"hello"}"#).unwrap();
        assert_eq!(
            legacy_user,
            ChatLine::User {
                text: "hello".into(),
                message_id: None,
                submission: None,
            }
        );
        let legacy_assistant: ChatLine =
            serde_json::from_str(r#"{"kind":"assistant","text":"world"}"#)
                .unwrap();
        assert_eq!(
            legacy_assistant,
            ChatLine::Assistant {
                text: "world".into(),
                message_id: None,
            }
        );
        let status: TurnStatus =
            serde_json::from_str(r#"{"kind":"error","message":"boom"}"#)
                .unwrap();
        assert_eq!(
            status,
            TurnStatus::Error {
                message: "boom".into()
            }
        );
    }

    #[test]
    fn bind_committed_assistant_message_ids_binds_multi_step_turn_and_skips_prior_turns()
     {
        use flowy_agent_core::{
            ContentBlock, Message, MessageSource, PromptQuote, PromptQuoteRole,
            PromptSubmission, Role,
        };
        let asst_msg = |id: &str, content: Vec<ContentBlock>| Message {
            id: id.into(),
            role: Role::Assistant,
            content,
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        let tool_block = |id: &str, args: &str| ContentBlock::ToolCall {
            id: id.into(),
            name: "read_file".into(),
            arguments: args.into(),
        };
        let sub2 = PromptSubmission {
            text: "second turn".into(),
            quote: Some(PromptQuote {
                role: PromptQuoteRole::Assistant,
                excerpt: "first reply".into(),
                source_message_id: Some("a-1".into()),
                attachment_summary: None,
                preview_image: None,
            }),
            ..Default::default()
        };

        let mut p = ChatProjection::new();
        p.push_user_with_submission(
            "first turn",
            Some("u-1".into()),
            Some(PromptSubmission {
                text: "first turn".into(),
                ..Default::default()
            }),
        );
        p.apply_text("first reply");
        p.flush();
        if let Some(ChatLine::Assistant { message_id, .. }) = p.lines.last_mut()
        {
            *message_id = Some("a-1".into());
        }

        p.push_user_with_submission(
            "second turn",
            Some("u-2".into()),
            Some(sub2.clone()),
        );
        p.push_tool_call("read_file", "a.txt", "call-1");
        p.finish_tool_call("call-1", "ok", false);
        for seg in ["checking file", "second final reply"] {
            p.apply_text(seg);
            p.flush();
        }
        p.bind_committed_assistant_message_ids(&[
            asst_msg(
                "a-2-tool-only",
                vec![tool_block("call-1", r#"{"path":"a.txt"}"#)],
            ),
            asst_msg("a-2-step1", vec![ContentBlock::text("checking file")]),
            asst_msg(
                "a-2-final",
                vec![ContentBlock::text("second final reply")],
            ),
        ]);
        assert_eq!(
            p.lines[1],
            ChatLine::Assistant {
                text: "first reply".into(),
                message_id: Some("a-1".into()),
            }
        );
        assert_eq!(
            p.lines[2],
            ChatLine::User {
                text: "second turn".into(),
                message_id: Some("u-2".into()),
                submission: Some(Box::new(sub2)),
            }
        );
        assert_eq!(
            &p.lines[5..=6],
            &[
                ChatLine::Assistant {
                    text: "checking file".into(),
                    message_id: Some("a-2-step1".into()),
                },
                ChatLine::Assistant {
                    text: "second final reply".into(),
                    message_id: Some("a-2-final".into()),
                },
            ]
        );
        let decoded: Vec<ChatLine> =
            serde_json::from_str(&serde_json::to_string(&p.lines).unwrap())
                .unwrap();
        assert_eq!(decoded, p.lines);

        // Multi-block single Assistant Message binds every flushed text line cleanly.
        p.push_user_with_submission("turn 3", Some("u-3".into()), None);
        for seg in ["seg 1", "seg 2"] {
            p.apply_text(seg);
            p.flush();
        }
        p.bind_committed_assistant_message_ids(&[asst_msg(
            "a-3-multi",
            vec![
                ContentBlock::text("seg 1"),
                tool_block("call-3", "{}"),
                ContentBlock::text("seg 2"),
            ],
        )]);
        let len = p.lines.len();
        assert_eq!(
            &p.lines[len - 2..],
            &[
                ChatLine::Assistant {
                    text: "seg 1".into(),
                    message_id: Some("a-3-multi".into()),
                },
                ChatLine::Assistant {
                    text: "seg 2".into(),
                    message_id: Some("a-3-multi".into()),
                },
            ]
        );
    }
}
