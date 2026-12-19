//! Session engine: owns durable history, one active run per session, and the
//! bridge from loop events to a UI observer.
//!
//! The embedding host keeps its own projection; this engine only reports
//! deltas, tool lifecycle, and terminal outcomes. Nothing here knows about GPUI.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::invocation_telemetry::InvocationTelemetryRecord;
use crate::loop_runner::{LoopOutcome, ModelRoute, PreToolHook};
use crate::multimodal::VisionDowngradeReason;
use crate::run_fence::RunFence;
use crate::session::{
    DeliveryCommit, DeliveryCommitter, PendingCard, SessionIndex,
    SessionRecord, StopHandoffManifest, WorkContract,
};
use crate::tools::ToolRegistry;
use crate::types::{Message, Role, TodoSink};

mod coordination;
mod emitter;
mod session_ledger;
mod turn_runner;

#[cfg(test)]
use emitter::{CancelTrace, EngineEmitter};

/// UI-facing turn events. All methods have no-op defaults so a caller may
/// implement only what it renders. Callbacks are synchronous and must not
/// call back into the engine.
pub trait TurnObserver: Send + Sync {
    fn text(&self, _session: &str, _delta: &str) {}
    fn reasoning(&self, _session: &str, _delta: &str) {}
    fn assistant_text(&self, _session: &str, _text: &str) {}
    fn tool_start(
        &self,
        _session: &str,
        _call_id: &str,
        _name: &str,
        _args: &serde_json::Value,
    ) {
    }
    fn tool_end(
        &self,
        _session: &str,
        _call_id: &str,
        _name: &str,
        _text: &str,
        _is_error: bool,
    ) {
    }
    fn finished(&self, _session: &str, _outcome: LoopOutcome) {}
    /// The engine could not persist this session's history.
    fn storage_error(&self, _session: &str) {}
    /// A file group crossed both durable history and store marker barriers.
    /// This callback is emitted before `finished(Completed)`.
    fn delivery_committed(&self, _commit: &DeliveryCommit) {}
    /// The delivery crossed its history commit point and is completing its
    /// independent artifact-store marker. It can no longer be cancelled.
    fn saving_files(&self, _session: &str) {}
    /// The history commit is durable, but the independent artifact-store marker
    /// failed. The host may retry this same commit without rerunning the turn.
    fn delivery_failed(&self, _commit: &DeliveryCommit, _error: &str) {}
    /// A cancelled run finished unwinding and reaping child tools, persisted
    /// its 5-element [`StopHandoffManifest`], and transitioned to `Stopped`.
    fn stop_settled(&self, _session: &str, _manifest: &StopHandoffManifest) {}
    /// A cancelled Router run finished reaping while retaining parked
    /// `pending_cards` and preserving durable `TurnState::WaitingForUser`.
    fn stop_settled_waiting_for_user(
        &self,
        session: &str,
        manifest: &StopHandoffManifest,
    ) {
        self.stop_settled(session, manifest);
    }
    /// A turn persisted new messages to `history.json` (user/assistant/tool).
    /// Emitted after the engine lock is released and before completion/wait
    /// notifications so live UI projections can bind committed message ids.
    fn turn_messages_committed(&self, _session: &str, _messages: &[Message]) {}
    /// A turn suspended cleanly before executing a medium-risk tool call,
    /// persisted its [`PendingCard::ToolApproval`], released `RunFence`, and
    /// transitioned to `WaitingForUser`.
    fn waiting_for_user(&self, _session: &str, _card: &PendingCard) {}
    /// A turn carrying images fell back to Phase 1 text path references rather
    /// than native multimodal image blocks.
    fn vision_downgraded(
        &self,
        _session: &str,
        _reason: VisionDowngradeReason,
    ) {
    }
    /// Live invocation telemetry pushed as each LLM call or tool call settles.
    fn telemetry(&self, _session: &str, _record: &InvocationTelemetryRecord) {}
}

/// Confirmed submission-time context isolation scope applied by
/// [`Engine::prepare`] to outbound model history without mutating durable
/// `SessionRecord::messages`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutboundContextScope {
    /// Keep only turns durably attributed to this exact canonical scope key.
    /// Turns from other scopes or without recorded attribution (legacy /
    /// unknown) are omitted fail-closed without guessing ownership.
    Scoped(String),
    /// Current turn's scope could not be verified (e.g. `SessionOrigin::Unknown`);
    /// emit empty outbound history and do not attribute this turn to any scope.
    UnknownFailClosed,
}

/// Everything needed to run a turn in this engine.
#[derive(Clone)]
pub struct EngineConfig {
    pub route: ModelRoute,
    pub api_key: Option<String>,
    pub system: String,
    pub registry: ToolRegistry,
    pub cwd: Option<String>,
    pub todos: Option<Arc<dyn TodoSink>>,
    /// Store-side second commit barrier for prepared artifact groups.
    pub delivery_committer: Option<Arc<dyn DeliveryCommitter>>,
    /// Optional work contract to persist atomically once the session run fence
    /// is acquired in [`Engine::prepare`].
    pub work_contract: Option<WorkContract>,
    /// Optional host pre-tool gate wired into `rpi_agent`'s `before_tool_call`.
    pub pre_tool_hook: Option<PreToolHook>,
    /// Deferred tool names pre-activated at Step 1 of this turn (used e.g. when
    /// resuming after `PendingCard::ToolApproval`).
    pub pre_activated_tools: Vec<String>,
    /// Optional live committed WAL sequence reader driving `CycleGuard`'s
    /// 12-step zero-commit stall watchdog.
    pub committed_wal_seq: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Optional second progress clock. A write that does not touch the file
    /// WAL, such as the production book, still resets the zero-commit stall.
    pub ledger_seq: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    /// Session that owns shared work for this run. Workers carry the root
    /// session; a router carries its own id. `None` means tools use `agent_id`.
    pub project_session_id: Option<String>,
    /// Volatile per-turn context appended strictly after Breakpoint #2 so the
    /// L0 `system` prompt stays byte-stable for KV cache hits.
    pub dynamic_context_tail: Option<String>,
    /// Optional stable user-message ID marking the inclusive end of the latest
    /// durable folded section; `Engine::prepare` omits that entire turn
    /// (including assistant replies and `ToolCall`/`ToolResult` pairs) from
    /// the outbound `history` slice without mutating `SessionRecord::messages`.
    pub folded_through_user_message_id: Option<String>,
    /// Optional submission-time outbound context scope filter applied after
    /// fold slicing and strictly before compaction/model serialization.
    pub outbound_context_scope: Option<OutboundContextScope>,
}

impl std::fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineConfig")
            .field("route", &self.route)
            .field("has_key", &self.api_key.is_some())
            .field("system_len", &self.system.len())
            .field("tools", &self.registry.list().len())
            .field("pre_activated_tools", &self.pre_activated_tools.len())
            .field("has_delivery_committer", &self.delivery_committer.is_some())
            .finish_non_exhaustive()
    }
}

/// Outcome of durably enqueuing a user follow-up onto a busy Router session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Enqueued,
    Duplicate,
    QueueFull,
}

/// Lightweight summary of a durable Worker child session for cascade deletion
/// without cloning full `messages` or event histories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildDeleteSummary {
    pub id: String,
    pub is_busy: bool,
    pub artifact_ids: Vec<String>,
    pub submission_ids: Vec<String>,
}

#[derive(Debug)]
pub enum RunError {
    Busy,
    NotFound(String),
    NoCredential,
    Storage(std::io::Error),
    Loop(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "session already has an active run"),
            Self::NotFound(id) => write!(f, "session {id} not found"),
            Self::NoCredential => {
                write!(f, "no account credential for this run")
            }
            Self::Storage(error) => {
                write!(f, "could not save the submission: {error}")
            }
            Self::Loop(message) => write!(f, "{message}"),
        }
    }
}

/// Compact a session's `.jsonl` log into one durable snapshot after this many
/// incremental delta appends so replay latency and disk usage stay bounded.
const SESSION_DELTA_COMPACT_THRESHOLD: usize = 48;

#[derive(Clone, Debug, Default)]
struct SessionLogCursor {
    persisted_messages: usize,
    last_message_id: Option<String>,
    persisted_telemetry_len: usize,
    last_telemetry: Option<crate::InvocationTelemetryRecord>,
    delta_count: usize,
    archived_on_disk: bool,
}

impl SessionLogCursor {
    fn from_record(record: &SessionRecord, delta_count: usize) -> Self {
        Self {
            persisted_messages: record.messages.len(),
            last_message_id: record.messages.last().map(|m| m.id.clone()),
            persisted_telemetry_len: record.telemetry.len(),
            last_telemetry: record.telemetry.last().cloned(),
            delta_count,
            archived_on_disk: record.archived,
        }
    }

    fn can_append_delta(&self, record: &SessionRecord) -> bool {
        if self.archived_on_disk != record.archived
            || self.delta_count >= SESSION_DELTA_COMPACT_THRESHOLD
        {
            return false;
        }
        let messages_append_only = record.messages.len()
            >= self.persisted_messages
            && (self.persisted_messages == 0
                || record
                    .messages
                    .get(self.persisted_messages - 1)
                    .map(|m| m.id.as_str())
                    == self.last_message_id.as_deref());
        let telemetry_append_only = record.telemetry.len()
            >= self.persisted_telemetry_len
            && (self.persisted_telemetry_len == 0
                || record.telemetry.get(self.persisted_telemetry_len - 1)
                    == self.last_telemetry.as_ref());
        messages_append_only && telemetry_append_only
    }
}

struct EngineState {
    index: SessionIndex,
    config: EngineConfig,
    fences: HashMap<String, Arc<RunFence>>,
    /// History already committed this delivery; cancellation cannot undo it.
    finalizing: HashSet<String>,
}

/// Owns the durable index and the per-session run fences.
pub struct Engine {
    root: PathBuf,
    inner: Mutex<EngineState>,
    log_cursors: Mutex<HashMap<String, SessionLogCursor>>,
    observer: Arc<dyn TurnObserver>,
    pruned_archived_ids: Vec<String>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("root", &self.root)
            .field("sessions", &self.lock_inner().index.sessions.len())
            .finish_non_exhaustive()
    }
}

/// Maximum durable dispatch idempotency records retained per Router session
/// (oldest entries by `created_at_ms` are evicted to keep `history.json` bounded).
pub const MAX_DISPATCH_REQUESTS: usize = 128;

impl Engine {
    pub fn open(
        root: PathBuf,
        config: EngineConfig,
        observer: Arc<dyn TurnObserver>,
    ) -> std::io::Result<Self> {
        let mut index = SessionIndex::load(&root)?;
        let retention = std::time::Duration::from_secs(
            crate::session::DEFAULT_ARCHIVE_RETENTION_DAYS
                .saturating_mul(86_400),
        );
        let mut pruned_archived_ids = Vec::new();
        if let Ok(pruned) = SessionIndex::prune_archived_older_than(
            &root,
            retention,
            std::time::SystemTime::now(),
        ) && pruned > 0
        {
            index.sessions.retain(|record| {
                let keep = !record.archived
                    || flowy_core::fs::symlink_metadata(
                        SessionIndex::archived_session_log_path(
                            &root, &record.id,
                        ),
                    )
                    .is_ok()
                    || flowy_core::fs::symlink_metadata(
                        SessionIndex::session_log_path(&root, &record.id),
                    )
                    .is_ok();
                if !keep {
                    pruned_archived_ids.push(record.id.clone());
                }
                keep
            });
            if let Some(active) = index.active.as_deref()
                && pruned_archived_ids.iter().any(|id| id == active)
            {
                index.active = None;
                let _ = SessionIndex::save_manifest(
                    &root,
                    index.schema_version,
                    index.min_reader_version,
                    None,
                );
            }
        }
        let mut cursors = HashMap::with_capacity(index.sessions.len());
        for record in &index.sessions {
            cursors.insert(
                record.id.clone(),
                SessionLogCursor::from_record(record, 0),
            );
        }
        Ok(Self {
            root,
            inner: Mutex::new(EngineState {
                index,
                config,
                fences: HashMap::new(),
                finalizing: HashSet::new(),
            }),
            log_cursors: Mutex::new(cursors),
            observer,
            pruned_archived_ids,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Session IDs removed during [`Self::open`] by archived-log retention GC.
    #[must_use]
    pub fn pruned_archived_ids(&self) -> &[String] {
        &self.pruned_archived_ids
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// O(1) incremental per-session JSONL persistence seam for `Engine`.
    ///
    /// Appends ONLY newly added messages, telemetry, and a stripped metadata
    /// patch when history grew append-only, and compacts atomically after
    /// `SESSION_DELTA_COMPACT_THRESHOLD` deltas (or on non-append rewrites) so
    /// per-session storage stays O(T) rather than O(T²).
    fn persist_session_locked(
        &self,
        inner: &EngineState,
        session_id: &str,
    ) -> std::io::Result<()> {
        let Some(record) = inner.index.get(session_id) else {
            return Ok(());
        };
        let mut cursors = self
            .log_cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cursor) = cursors.get(session_id)
            && cursor.can_append_delta(record)
        {
            let new_messages = &record.messages[cursor.persisted_messages..];
            let new_telemetry =
                &record.telemetry[cursor.persisted_telemetry_len..];
            let metadata = record.metadata_only_clone();
            SessionIndex::append_session_delta(
                &self.root,
                inner.index.active.as_deref(),
                cursor.archived_on_disk,
                session_id,
                new_messages,
                new_telemetry,
                &metadata,
            )?;
            let next_delta = cursor.delta_count.saturating_add(1);
            cursors.insert(
                session_id.to_owned(),
                SessionLogCursor::from_record(record, next_delta),
            );
            drop(cursors);
            return Ok(());
        }
        SessionIndex::compact_session_snapshot(
            &self.root,
            inner.index.active.as_deref(),
            record,
        )?;
        cursors.insert(
            session_id.to_owned(),
            SessionLogCursor::from_record(record, 0),
        );
        drop(cursors);
        Ok(())
    }

    fn compact_session_locked(
        &self,
        inner: &EngineState,
        session_id: &str,
    ) -> std::io::Result<()> {
        let Some(record) = inner.index.get(session_id) else {
            return Ok(());
        };
        SessionIndex::compact_session_snapshot(
            &self.root,
            inner.index.active.as_deref(),
            record,
        )?;
        self.log_cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                session_id.to_owned(),
                SessionLogCursor::from_record(record, 0),
            );
        Ok(())
    }

    fn note_direct_append_locked(&self, inner: &EngineState, session_id: &str) {
        let Some(record) = inner.index.get(session_id) else {
            return;
        };
        let mut cursors = self
            .log_cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next_delta = cursors
            .get(session_id)
            .map_or(1, |c| c.delta_count.saturating_add(1));
        cursors.insert(
            session_id.to_owned(),
            SessionLogCursor::from_record(record, next_delta),
        );
    }

    fn persist_archive_transition_locked(
        &self,
        inner: &EngineState,
        session_id: &str,
        prev_archived: bool,
        next_archived: bool,
    ) -> std::io::Result<()> {
        let Some(record) = inner.index.get(session_id) else {
            return Ok(());
        };
        let moved = if next_archived == prev_archived {
            false
        } else if next_archived {
            SessionIndex::archive_session_log(&self.root, session_id)?.is_some()
        } else {
            SessionIndex::unarchive_session_log(&self.root, session_id)?
                .is_some()
        };
        let metadata = record.metadata_only_clone();
        if let Err(error) = SessionIndex::append_session_delta(
            &self.root,
            inner.index.active.as_deref(),
            next_archived,
            session_id,
            &[],
            &[],
            &metadata,
        ) {
            if moved {
                let _ = if next_archived {
                    SessionIndex::unarchive_session_log(&self.root, session_id)
                } else {
                    SessionIndex::archive_session_log(&self.root, session_id)
                };
            }
            return Err(error);
        }
        self.note_direct_append_locked(inner, session_id);
        Ok(())
    }

    fn clear_session_cursor(&self, session_id: &str) {
        self.log_cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Persists only the tiny `sessions/manifest.json` (`active` & schema version).
    fn persist_manifest_locked(
        &self,
        inner: &EngineState,
    ) -> std::io::Result<()> {
        SessionIndex::save_manifest(
            &self.root,
            inner.index.schema_version,
            inner.index.min_reader_version,
            inner.index.active.as_deref(),
        )
    }

    pub fn set_config(&self, config: EngineConfig) {
        self.lock_inner().config = config;
    }

    #[must_use]
    pub fn sessions(&self) -> Vec<SessionRecord> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .sessions
            .clone()
    }

    #[must_use]
    pub fn session(&self, id: &str) -> Option<SessionRecord> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .get(id)
            .cloned()
    }

    /// Borrows a single session record under the engine lock without cloning
    /// its full message history.
    pub fn with_session<R>(
        &self,
        id: &str,
        f: impl FnOnce(&SessionRecord) -> R,
    ) -> Option<R> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.index.get(id).map(f)
    }

    /// Borrows all session records under the engine lock for zero-clone batch
    /// projections (e.g. Work Board snapshots).
    pub fn with_sessions<R>(&self, f: impl FnOnce(&[SessionRecord]) -> R) -> R {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&guard.index.sessions)
    }

    /// Borrows all session records and the active run-fence session IDs under
    /// a single engine lock acquisition (preserving the existing
    /// `engine.inner -> fence.active` lock order with zero history cloning).
    pub fn with_sessions_snapshot<R>(
        &self,
        f: impl FnOnce(&[SessionRecord], &HashSet<String>) -> R,
    ) -> R {
        let guard = self.lock_inner();
        let active_ids: HashSet<String> = guard
            .fences
            .iter()
            .filter(|(_, fence)| fence.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        f(&guard.index.sessions, &active_ids)
    }

    #[must_use]
    pub fn active(&self) -> Option<String> {
        self.lock_inner().index.active.clone()
    }

    #[must_use]
    pub fn submitted_session(&self, submission: u128) -> Option<String> {
        let message_id = format!("submission-{submission:032x}");
        self.lock_inner().index.sessions.iter().find_map(|record| {
            let in_history = record.messages.iter().any(|message| {
                message.role == Role::User && message.id == message_id
            });
            let in_followups = record
                .pending_router_followups
                .iter()
                .any(|item| item.submission_id == message_id);
            (in_history || in_followups).then(|| record.id.clone())
        })
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
