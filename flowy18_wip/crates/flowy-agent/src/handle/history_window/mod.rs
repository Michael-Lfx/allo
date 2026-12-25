//! Complete-turn windowed chat history projection for `flowy-agent`.
//!
//! Resolves turn boundaries and anchors **before** copying rows, preserving exact
//! parity with [`AgentHandle::chat_history`] for roles, `QuestionTurnStatus`
//! (with global `turn_index`), streaming index, queued Router follow-ups, child
//! Worker verification/artifact cards, and `QuestionResultRecord`s.
//!
//! Lock ordering: never holds `HostState::live`, `Engine`, and
//! `HostState::window_cache` simultaneously (each is acquired, updated or moved
//! out in O(1), and dropped before entering the next).

mod activity;
pub use activity::ChildActivitySnapshot;
mod index;
mod project;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

use flowy_agent_core::{
    AcceptanceQueue, DispatchRecord, Engine, PendingCard,
    PendingRouterFollowup, QuestionResultRecord, SessionRecord, SessionRole,
};
use serde::{Deserialize, Serialize};

use self::index::{
    CachedOriginIndex, HistoryBoundaryIndex, OriginCursor, OriginDelta,
    pending_legacy_work_event_key,
};
use self::project::{
    CardProjectInput, WindowClassifyInput, build_sparse_summary_lines,
    classify_window_rows, compute_pending_router_followups,
    is_valid_committed_artifact, project_child_and_qr_cards,
    resolve_card_origin_turn, resolve_turn_range,
};
use crate::handle::chat_projection::{
    QuestionSupplement, append_projected_question_results_for_range,
    artifact_receipt_key, child_status_origin, projected_question_results,
    question_supplements,
};
use crate::handle::{
    AgentHandle, ArtifactLookup, AttentionItem, ChatHistory, ChatLine,
    ChildWorkSummary, TurnStatus, attention, lock, now_ms, observer,
};
use crate::projection::estimate_line_bytes;

/// Default page size (complete user turns) for `Latest`/`Before`/`After`/`Around`.
pub const DEFAULT_HISTORY_WINDOW_TURNS: usize = 20;
/// Soft byte budget per window read; at least 1 complete turn is always returned.
pub const DEFAULT_HISTORY_WINDOW_MAX_BYTES: usize = 256 * 1024;
/// Default maximum retained turns in the active UI sliding window before eviction.
pub const DEFAULT_HISTORY_RETAINED_MAX_TURNS: usize = 60;
/// Maximum number of sessions kept in the in-memory boundary index cache.
const MAX_CACHED_SESSIONS: usize = 256;
/// Distinct non-consecutive user prompts retained for empty-composer `Up`/`Down`.
const MAX_RECENT_SENT_PROMPTS: usize = 64;

/// Row category discriminator preventing cross-kind ID collisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatHistoryRowKind {
    User,
    Assistant,
    ToolCall,
    Artifact,
    Verification,
    AutomationResult,
}

/// Stable anchor targeting a turn or row without relying on identical text or
/// window-local indices.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ChatHistoryAnchor {
    TurnIndex(usize),
    /// `kind: None` matches strictly `User` or `Assistant` (for quote jumps).
    Message {
        kind: Option<ChatHistoryRowKind>,
        id: String,
    },
    Artifact(String),
    Verification {
        report_id: String,
        artifact_path: String,
    },
}

/// Direction of a windowed history request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatHistoryDirection {
    Latest,
    /// Strictly older than the anchor turn (exclusive).
    Before(ChatHistoryAnchor),
    /// Strictly newer than the anchor turn (exclusive).
    After(ChatHistoryAnchor),
    /// Centered around the anchor turn (inclusive).
    Around(ChatHistoryAnchor),
    /// Explicit global turn range `[first_turn, end_turn)` clamped to valid turns.
    Range {
        first_turn: usize,
        end_turn: usize,
    },
}

/// Request descriptor for [`AgentHandle::chat_history_window`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatHistoryWindowRequest {
    pub session_id: String,
    pub view_instance: u64,
    pub request_seq: u64,
    pub direction: ChatHistoryDirection,
    pub max_turns: usize,
    pub max_bytes: usize,
    pub known_revision: Option<u64>,
    pub known_summary_revision: Option<u64>,
}

/// Result outcome distinguishing unchanged, missing session, and missing target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatHistoryWindowOutcome {
    Loaded,
    Unchanged,
    SessionMissing,
    AnchorMissing,
    TargetMissing,
}

/// Sparse full-session summary so deliverables, verification badges, trace
/// attention, and `Up`/`Down` sent-prompt recall stay accurate while scrolled up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionDeliverablesSummary {
    pub revision: u64,
    /// Chronological sparse rows preserving turn boundaries (`User` markers only
    /// for turns contributing deliverable/verification/artifact/error rows).
    pub lines: Vec<ChatLine>,
    /// Up to 64 newest distinct non-consecutive `User` lines (plus queued
    /// Router follow-ups) oldest -> newest.
    pub recent_sent_prompts: Vec<ChatLine>,
}

/// Per-call workload counters for regression and `VERIFY.md` assertions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowReadStats {
    pub scanned_lines: usize,
    pub copied_lines: usize,
    pub copied_bytes: usize,
    pub full_session_clones: usize,
    pub index_rebuilt: bool,
    pub total_source_lines: usize,
    pub engine_lock_ns: u64,
}

/// Windowed history response anchored to a specific session, revision, and
/// global turn range `[first_turn_index, end_turn_index)`.
#[derive(Clone, Debug)]
pub struct ChatHistoryWindow {
    pub outcome: ChatHistoryWindowOutcome,
    pub session_id: String,
    pub view_instance: u64,
    pub request_seq: u64,
    pub revision: u64,
    pub first_turn_index: usize,
    pub end_turn_index: usize,
    pub total_turns: usize,
    pub total_source_lines: usize,
    pub global_reply_count: usize,
    pub global_running_tools: usize,
    pub global_verifications: usize,
    pub has_older: bool,
    pub has_newer: bool,
    pub oldest_anchor: Option<ChatHistoryAnchor>,
    pub newest_anchor: Option<ChatHistoryAnchor>,
    pub history: ChatHistory,
    /// Worker activity keyed by the visible dispatch, separate from Router rows.
    pub child_activity: HashMap<String, ChildActivitySnapshot>,
    pub summary: Option<SessionDeliverablesSummary>,
    pub stats: WindowReadStats,
}

impl ChatHistoryWindow {
    fn empty(
        req: &ChatHistoryWindowRequest,
        outcome: ChatHistoryWindowOutcome,
        revision: u64,
        stats: WindowReadStats,
    ) -> Self {
        Self {
            outcome,
            session_id: req.session_id.clone(),
            view_instance: req.view_instance,
            request_seq: req.request_seq,
            revision,
            first_turn_index: 0,
            end_turn_index: 0,
            total_turns: 0,
            total_source_lines: stats.total_source_lines,
            global_reply_count: 0,
            global_running_tools: 0,
            global_verifications: 0,
            has_older: false,
            has_newer: false,
            oldest_anchor: None,
            newest_anchor: None,
            history: ChatHistory::default(),
            child_activity: HashMap::new(),
            summary: None,
            stats,
        }
    }
}

#[derive(Debug, Default)]
struct CachedSessionWindowIndex {
    last_used_tick: u64,
    boundary: HistoryBoundaryIndex,
    origin: CachedOriginIndex,
    router_meta: Option<RouterMetaSnapshot>,
    child_engine_fp: Option<u64>,
    child_artifact_ids: Vec<String>,
    child_works_fp: Option<u64>,
    child_works: Vec<ChildWorkSummary>,
    child_works_next_expiry_ms: Option<u64>,
    child_lines_fp: Option<u64>,
    child_lines: Vec<ChildLineSnapshot>,
}

/// Bounded per-session cache stored directly on `HostState` as a strict leaf lock.
/// Entries are moved out in O(1) while reading and inserted back afterward so
/// steady-state reads never clone the index or hold nested locks.
#[derive(Debug, Default)]
pub(in crate::handle) struct HistoryWindowCache {
    tick: u64,
    entries: HashMap<String, CachedSessionWindowIndex>,
}

impl HistoryWindowCache {
    pub(in crate::handle) fn new() -> Self {
        Self::default()
    }

    pub(in crate::handle) fn remove(&mut self, session_id: &str) {
        self.entries.remove(session_id);
    }

    fn take_or_default(
        &mut self,
        session_id: &str,
    ) -> CachedSessionWindowIndex {
        self.entries.remove(session_id).unwrap_or_default()
    }

    fn put(&mut self, session_id: &str, mut entry: CachedSessionWindowIndex) {
        self.tick = self.tick.wrapping_add(1);
        entry.last_used_tick = self.tick;
        self.entries.insert(session_id.to_owned(), entry);
        if self.entries.len() > MAX_CACHED_SESSIONS
            && let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used_tick)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest_key);
        }
    }
}

#[derive(Debug)]
struct ChildMetaSnapshot {
    default_origin: Option<String>,
    is_legacy_unversioned: bool,
}

#[derive(Debug)]
struct RouterMetaSnapshot {
    child_ids: Vec<String>,
    question_results: Vec<QuestionResultRecord>,
    supplements: Vec<QuestionSupplement>,
    pending_cards: Vec<PendingCard>,
    card_origins: BTreeMap<String, String>,
    dispatch_requests: BTreeMap<String, DispatchRecord>,
    pending_router_followups: Vec<PendingRouterFollowup>,
    child_meta: HashMap<String, ChildMetaSnapshot>,
    meta_fingerprint: Option<u64>,
}

struct RouterMetaRead {
    origin_delta: OriginDelta,
    has_legacy_unversioned: bool,
    pending_legacy_key: Option<(usize, usize, Vec<String>)>,
    child_engine_fp: Option<u64>,
    updated_child_artifact_ids: Option<Vec<String>>,
    updated_meta: Option<RouterMetaSnapshot>,
}

#[derive(Clone, Debug)]
struct ChildLineSnapshot {
    activity_revision: (u64, u64, usize),
    activity: Arc<[ChatLine]>,
    child_id: String,
    card_receipts: BTreeMap<String, String>,
    card_lines: Vec<ChatLine>,
    content_fp: Option<u64>,
}

struct LiveReadResult {
    role: SessionRole,
    status: TurnStatus,
    streaming_source_row: Option<usize>,
    has_pending_text: bool,
    first_turn: usize,
    end_turn: usize,
    total_turns: usize,
    has_older: bool,
    has_newer: bool,
    oldest_anchor: Option<ChatHistoryAnchor>,
    newest_anchor: Option<ChatHistoryAnchor>,
    rows: Vec<ChatLine>,
    slice_start_line: usize,
    slice_end_line: usize,
    sparse_base_deliverables: Option<Vec<(Option<usize>, ChatLine)>>,
    recent_sent_prompts: Option<Vec<ChatLine>>,
    stats: WindowReadStats,
    revision: u64,
    summary_revision: u64,
    early_outcome: Option<ChatHistoryWindowOutcome>,
}

struct RevisionStampInput<'a> {
    instance_id: u64,
    structural_epoch: u64,
    proj_version: u64,
    total_source_lines: usize,
    first_turn: usize,
    end_turn: usize,
    has_newer: bool,
    streaming_source_row: Option<usize>,
    pending_fp: u64,
    running_tool_count: usize,
    status: &'a TurnStatus,
    summary_rev: u64,
    meta_fp: u64,
    supplement_fp: Option<u64>,
    child_works: &'a [ChildWorkSummary],
    child_lines: &'a [ChildLineSnapshot],
}

impl AgentHandle {
    /// Reads one complete-turn window of `req.session_id` without cloning the
    /// full `SessionRecord` or full `projection.lines`.
    #[must_use]
    pub fn chat_history_window(
        &self,
        req: &ChatHistoryWindowRequest,
    ) -> ChatHistoryWindow {
        let mut cached = lock(&self.inner.state.window_cache)
            .take_or_default(&req.session_id);
        let max_turns = req.max_turns.max(1);
        let max_bytes = req.max_bytes.max(1);
        let mut full_session_clones = 0_usize;

        // Step 1: Compact engine metadata via `with_sessions` (0 full record clones;
        // steady-state reuses cached `RouterMetaSnapshot` without cloning Vecs/maps).
        let engine = lock(&self.inner.engine).clone();
        let (meta_read, engine_lock_ns) = if let Some(ref eng) = engine {
            let t0 = Instant::now();
            let cursor = cached.origin.cursor();
            let prev_fps = (
                cached.router_meta.as_ref().and_then(|m| m.meta_fingerprint),
                cached.child_engine_fp,
            );
            let read =
                read_router_meta(eng, &req.session_id, &cursor, prev_fps);
            (
                read,
                u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX),
            )
        } else {
            (None, 0)
        };
        let pending_legacy_key = apply_router_meta_read(&mut cached, meta_read);
        if let Some(key) = pending_legacy_key
            && let Some(ref eng) = engine
        {
            // Run outside `with_sessions` because `persisted_legacy_work_event_projection`
            // calls `engine.child_sessions`. Only triggers for pre-S2 unversioned workers.
            if let Some(rec) = eng.session(&req.session_id) {
                full_session_clones += 1;
                cached.origin.legacy_work_event_turns =
                    observer::persisted_legacy_work_event_projection(
                        Some(eng),
                        &rec,
                    )
                    .turns;
                cached.origin.legacy_key = Some(key);
            }
        }
        refresh_cached_child_works(
            self,
            &req.session_id,
            engine.as_deref(),
            &mut cached,
        );

        // Step 2: Brief `live` lock — sync boundary index, resolve range, check
        // `Unchanged` before cloning `visible_slice`.
        let Some(mut live_read) =
            read_live_window(self, req, (max_turns, max_bytes), &mut cached)
        else {
            return ChatHistoryWindow::empty(
                req,
                ChatHistoryWindowOutcome::SessionMissing,
                0,
                WindowReadStats {
                    full_session_clones,
                    engine_lock_ns,
                    ..WindowReadStats::default()
                },
            );
        };
        live_read.stats.engine_lock_ns = engine_lock_ns;
        live_read.stats.full_session_clones = full_session_clones;

        let global_reply_count = cached.boundary.durable_reply_count
            + usize::from(live_read.has_pending_text)
            + count_projected_qr_replies(
                cached.router_meta.as_ref(),
                &cached.origin,
                live_read.total_turns,
            );
        let global_running_tools = cached.boundary.running_tool_count;
        let global_verifications = cached.boundary.verification_count;

        if let Some(early) = live_read.early_outcome {
            let mut resp = ChatHistoryWindow::empty(
                req,
                early,
                live_read.revision,
                live_read.stats,
            );
            resp.first_turn_index = live_read.first_turn;
            resp.end_turn_index = live_read.end_turn;
            resp.total_turns = live_read.total_turns;
            resp.has_older = live_read.has_older;
            resp.has_newer = live_read.has_newer;
            resp.global_reply_count = global_reply_count;
            resp.global_running_tools = global_running_tools;
            resp.global_verifications = global_verifications;
            lock(&self.inner.state.window_cache).put(&req.session_id, cached);
            return resp;
        }

        // Step 3: Project Router results, child cards, and queued follow-ups.
        let mut rows = live_read.rows;
        let local_streaming = live_read
            .streaming_source_row
            .and_then(|src| src.checked_sub(live_read.slice_start_line))
            .filter(|&rel| rel < rows.len());
        let mut projected_result_rows = BTreeSet::new();
        let mut shifted_streaming = local_streaming;
        let mut pending_user_rows = 0_usize;
        let mut extra_summary_cards = Vec::new();
        let mut appended_followups_for_summary = Vec::new();
        let need_summary = live_read.sparse_base_deliverables.is_some();

        if live_read.role == SessionRole::Router
            && let Some(ref meta) = cached.router_meta
        {
            let stream_snapshot =
                local_streaming.and_then(|idx| rows.get(idx).cloned());
            if !meta.question_results.is_empty() {
                projected_result_rows =
                    append_projected_question_results_for_range(
                        &projected_question_results(
                            &meta.question_results,
                            &meta.supplements,
                            self.inner
                                .state
                                .artifact_store
                                .get()
                                .map(ArtifactLookup::Live),
                        ),
                        &cached.origin.origin_to_turn,
                        live_read.first_turn,
                        live_read.end_turn,
                        !live_read.has_newer,
                        live_read.total_turns,
                        &mut rows,
                    );
            }
            extra_summary_cards = project_child_and_qr_cards(
                &CardProjectInput {
                    boundary: &cached.boundary,
                    origin: &cached.origin,
                    meta,
                    child_lines: &cached.child_lines,
                    artifact_store: self.inner.state.artifact_store.get(),
                    first_turn: live_read.first_turn,
                    end_turn: live_read.end_turn,
                    include_tail: !live_read.has_newer,
                    total_turns: live_read.total_turns,
                    slice_start_line: live_read.slice_start_line,
                    slice_end_line: live_read.slice_end_line,
                    need_summary,
                },
                &mut rows,
                &mut projected_result_rows,
            );
            shifted_streaming =
                match (local_streaming, stream_snapshot.as_ref()) {
                    (Some(idx), Some(target)) => {
                        let floor = idx.min(rows.len());
                        rows[floor..]
                            .iter()
                            .rposition(|line| line == target)
                            .map(|rel| floor + rel)
                            .or(Some(idx))
                    }
                    _ => local_streaming,
                };
            let pending_lines = compute_pending_router_followups(
                meta,
                &cached.origin,
                &cached.boundary.projected_user_text_counts,
            );
            if need_summary {
                appended_followups_for_summary.clone_from(&pending_lines);
            }
            if !live_read.has_newer && !pending_lines.is_empty() {
                pending_user_rows = pending_lines.len();
                rows.extend(pending_lines);
            }
        }

        // Step 4: Classify roles and global-indexed `QuestionTurnStatus`.
        let (roles, question_statuses) =
            classify_window_rows(&WindowClassifyInput {
                role: live_read.role,
                rows: &rows,
                streaming: shifted_streaming,
                status: &live_read.status,
                pending_user_rows,
                projected_result_rows: &projected_result_rows,
                first_turn_index: live_read.first_turn,
                total_base_turns: live_read.total_turns,
                router_meta: cached.router_meta.as_ref(),
                origin: &cached.origin,
                boundary: &cached.boundary,
                child_works: &cached.child_works,
            });

        let summary = if need_summary {
            let base = live_read.sparse_base_deliverables.unwrap_or_default();
            let sparse = build_sparse_summary_lines(base, extra_summary_cards);
            let mut recent = live_read.recent_sent_prompts.unwrap_or_default();
            recent.extend(appended_followups_for_summary);
            if recent.len() > MAX_RECENT_SENT_PROMPTS {
                let drain = recent.len() - MAX_RECENT_SENT_PROMPTS;
                recent.drain(..drain);
            }
            Some(SessionDeliverablesSummary {
                revision: live_read.summary_revision,
                lines: sparse,
                recent_sent_prompts: recent,
            })
        } else {
            None
        };

        let child_activity =
            activity::visible_runs(&cached, &question_statuses);
        live_read.stats.copied_lines = rows.len();
        live_read.stats.copied_bytes =
            rows.iter().map(estimate_line_bytes).sum();

        lock(&self.inner.state.window_cache).put(&req.session_id, cached);

        ChatHistoryWindow {
            outcome: ChatHistoryWindowOutcome::Loaded,
            session_id: req.session_id.clone(),
            view_instance: req.view_instance,
            request_seq: req.request_seq,
            revision: live_read.revision,
            first_turn_index: live_read.first_turn,
            end_turn_index: live_read.end_turn,
            total_turns: live_read.total_turns,
            total_source_lines: live_read.stats.total_source_lines,
            global_reply_count,
            global_running_tools,
            global_verifications,
            has_older: live_read.has_older,
            has_newer: live_read.has_newer,
            oldest_anchor: live_read.oldest_anchor,
            newest_anchor: live_read.newest_anchor,
            child_activity,
            history: ChatHistory {
                rows,
                roles,
                question_statuses,
                streaming: shifted_streaming,
                status: live_read.status,
                pending_user_rows,
            },
            summary,
            stats: live_read.stats,
        }
    }

    /// Checks whether `artifact_id` exists in `session_id` (including projected
    /// child Worker and committed `QuestionResultRecord` artifacts) without
    /// cloning the entire chat history.
    #[must_use]
    pub fn session_contains_artifact(
        &self,
        session_id: &str,
        artifact_id: &str,
    ) -> bool {
        let mut cached =
            lock(&self.inner.state.window_cache).take_or_default(session_id);
        let Some((in_live, role, total_turns)) =
            lock(&self.inner.state.live).get(session_id).map(|session| {
                let _ = cached.boundary.sync(&session.projection);
                (
                    cached.boundary.artifact_ids.contains(artifact_id),
                    session.role,
                    cached.boundary.total_turns(),
                )
            })
        else {
            return false;
        };
        if in_live {
            lock(&self.inner.state.window_cache).put(session_id, cached);
            return true;
        }
        if role != SessionRole::Router {
            lock(&self.inner.state.window_cache).put(session_id, cached);
            return false;
        }
        let Some(engine) = lock(&self.inner.engine).clone() else {
            lock(&self.inner.state.window_cache).put(session_id, cached);
            return false;
        };
        let cursor = cached.origin.cursor();
        let prev_fps = (
            cached.router_meta.as_ref().and_then(|m| m.meta_fingerprint),
            cached.child_engine_fp,
        );
        let read = read_router_meta(&engine, session_id, &cursor, prev_fps);
        let _ = apply_router_meta_read(&mut cached, read);
        let Some(meta) = cached.router_meta.as_ref() else {
            lock(&self.inner.state.window_cache).put(session_id, cached);
            return false;
        };
        let has_in_qr =
            self.inner.state.artifact_store.get().is_some_and(|store| {
                meta.question_results.iter().any(|qr| {
                    if qr.is_error
                        || qr.legacy_fallback
                        || !qr.delivered_to_chat
                        || !qr.artifact_ids.iter().any(|a| a == artifact_id)
                    {
                        return false;
                    }
                    let anchored = (qr.result_key.starts_with("paste:")
                        && qr.origin_message_id.is_none())
                        || qr
                            .origin_message_id
                            .as_deref()
                            .and_then(|o| cached.origin.origin_to_turn.get(o))
                            .is_some_and(|&t| t < total_turns);
                    anchored && is_valid_committed_artifact(store, artifact_id)
                })
            });
        if has_in_qr {
            lock(&self.inner.state.window_cache).put(session_id, cached);
            return true;
        }
        let found_in_child = if meta.child_ids.is_empty() {
            false
        } else {
            let receipt_key = artifact_receipt_key(artifact_id);
            let live = lock(&self.inner.state.live);
            meta.child_ids.iter().any(|cid| {
                live.get(cid).is_some_and(|child| {
                    let has_line = child.projection.lines.iter().any(|line| {
                        matches!(line, ChatLine::Artifact { artifact_id: aid } if aid == artifact_id)
                    });
                    if !has_line {
                        return false;
                    }
                    let receipt = child
                        .card_receipts
                        .get(&receipt_key)
                        .map(String::as_str);
                    resolve_card_origin_turn(
                        cid,
                        receipt,
                        &cached.boundary,
                        &cached.origin,
                        Some(meta),
                    )
                    .is_some_and(|t| t < total_turns)
                })
            })
        };
        lock(&self.inner.state.window_cache).put(session_id, cached);
        found_in_child
    }

    /// Resolves `AttentionItem` origin turns using the cached incremental
    /// `OriginTurnIndex` without cloning `SessionRecord`.
    pub(in crate::handle) fn resolve_origin_turns_cached(
        &self,
        session_id: &str,
        engine: &Engine,
        items: &[AttentionItem],
    ) -> Vec<(usize, AttentionItem)> {
        let mut cached =
            lock(&self.inner.state.window_cache).take_or_default(session_id);
        let cursor = cached.origin.cursor();
        let Some(delta) = engine.with_session(session_id, |rec| {
            CachedOriginIndex::compute_delta(&cursor, rec)
        }) else {
            return Vec::new();
        };
        cached.origin.apply_delta(delta);
        let out = items
            .iter()
            .filter_map(|item| {
                let origin = item.origin_message_id.as_deref()?;
                let turn = cached.origin.origin_to_turn.get(origin).copied()?;
                Some((turn, item.clone()))
            })
            .collect();
        lock(&self.inner.state.window_cache).put(session_id, cached);
        out
    }
}

struct HashWriter<'a, H>(&'a mut H);

impl<H: Hasher> io::Write for HashWriter<'_, H> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Zero-allocation deterministic fingerprint over `Serialize` metadata fields
/// (all `SessionRecord` maps are `BTreeMap`/`BTreeSet`). Returns `false` if
/// serialization ever fails so callers fail closed and bypass the cache.
fn hash_json<T: Serialize + ?Sized>(h: &mut impl Hasher, val: &T) -> bool {
    h.write_u8(0xff);
    serde_json::to_writer(HashWriter(h), val).is_ok()
}

fn hash_child_engine_record(
    h: &mut impl Hasher,
    child: &SessionRecord,
) -> bool {
    child.id.hash(h);
    child.title.hash(h);
    child.updated_at.hash(h);
    child.messages.len().hash(h);
    child.messages.last().map(|m| m.id.as_str()).hash(h);
    child.active_task_version.hash(h);
    child.question_results.len().hash(h);
    child.pinned.hash(h);
    child.archived.hash(h);
    hash_json(h, &child.status)
        && hash_json(h, &child.origin)
        && hash_json(h, &child.workspace)
        && hash_json(h, &child.access_mode)
        && hash_json(h, &child.revision_ledger)
        && hash_json(h, &child.work_contract)
        && hash_json(h, &child.submission_outcomes)
        && hash_json(h, &child.submission_revisions)
        && hash_json(h, &child.pending_cards)
        && hash_json(h, &child.delivery_commits)
        && hash_json(h, &child.last_stop_handoff)
}

fn is_safe_artifact_segment(aid: &str) -> bool {
    crate::artifact_store::validate_identifier(aid).is_ok()
        && !crate::handle::has_reserved_device_component(Path::new(aid))
}

fn hash_file_stat(h: &mut impl Hasher, path: &Path) {
    match flowy_core::fs::symlink_metadata(path) {
        Ok(meta) => {
            true.hash(h);
            meta.len().hash(h);
            meta.is_file().hash(h);
            meta.file_type().is_symlink().hash(h);
            flowy_agent_core::tools::is_windows_reparse_point(&meta).hash(h);
            if let Ok(modified) = meta.modified()
                && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
            {
                true.hash(h);
                dur.as_secs().hash(h);
                dur.subsec_nanos().hash(h);
            } else {
                false.hash(h);
            }
        }
        Err(_) => false.hash(h),
    }
}

fn apply_router_meta_read(
    cached: &mut CachedSessionWindowIndex,
    meta_read: Option<RouterMetaRead>,
) -> Option<(usize, usize, Vec<String>)> {
    let Some(read) = meta_read else {
        cached.router_meta = None;
        cached.child_engine_fp = None;
        cached.child_artifact_ids.clear();
        cached.origin.legacy_key = None;
        cached.origin.legacy_work_event_turns.clear();
        return None;
    };
    cached.origin.apply_delta(read.origin_delta);
    cached.child_engine_fp = read.child_engine_fp;
    if let Some(updated_artifacts) = read.updated_child_artifact_ids {
        cached.child_artifact_ids = updated_artifacts;
    }
    if let Some(updated) = read.updated_meta {
        cached.router_meta = Some(updated);
    }
    if !read.has_legacy_unversioned {
        cached.origin.legacy_key = None;
        cached.origin.legacy_work_event_turns.clear();
        return None;
    }
    read.pending_legacy_key
}

fn earliest_child_lease_expiry_ms(
    root: &Path,
    child_ids: &[String],
    now_before: u64,
) -> io::Result<Option<u64>> {
    let active_receipts = AcceptanceQueue::new(root.to_path_buf()).active()?;
    let by_owner = crate::handle::index_receipts_by_owner(&active_receipts);
    Ok(child_ids
        .iter()
        .filter_map(|cid| by_owner.get(cid.as_str()))
        .flat_map(|list| list.iter())
        .filter(|r| {
            !r.dead
                && !r.cancelled
                && !r.quarantined
                && r.completed_at_ms.is_none()
        })
        .filter_map(|r| r.lease.as_ref().map(|lease| lease.expires_at_ms))
        .filter(|&exp| exp > now_before)
        .min())
}

fn refresh_cached_child_works(
    handle: &AgentHandle,
    session_id: &str,
    engine: Option<&Engine>,
    cached: &mut CachedSessionWindowIndex,
) {
    let Some(meta) = cached.router_meta.as_ref() else {
        cached.child_works.clear();
        cached.child_works_fp = None;
        cached.child_works_next_expiry_ms = None;
        cached.child_lines.clear();
        cached.child_lines_fp = None;
        return;
    };
    if meta.child_ids.is_empty() {
        cached.child_works.clear();
        cached.child_works_fp = None;
        cached.child_works_next_expiry_ms = None;
        cached.child_lines.clear();
        cached.child_lines_fp = None;
        return;
    }
    let root = &handle.inner.state.root;
    let fp = if let Some(child_engine_fp) = cached.child_engine_fp
        && cached
            .child_artifact_ids
            .iter()
            .all(|aid| is_safe_artifact_segment(aid))
    {
        let active_ids: HashSet<String> = engine.map_or_default(|eng| {
            eng.active_session_ids().into_iter().collect()
        });
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut ok = true;
        child_engine_fp.hash(&mut h);
        {
            let live = lock(&handle.inner.state.live);
            for cid in &meta.child_ids {
                cid.hash(&mut h);
                active_ids.contains(cid).hash(&mut h);
                if let Some(child) = live.get(cid) {
                    true.hash(&mut h);
                    child.status.key().hash(&mut h);
                    if let TurnStatus::Error { message } = &child.status {
                        message.hash(&mut h);
                    }
                    child.title.hash(&mut h);
                    child.updated_at.hash(&mut h);
                    child.projection.instance_id().hash(&mut h);
                    child.projection.version().hash(&mut h);
                    child.projection.structural_epoch().hash(&mut h);
                    child.projection.lines.len().hash(&mut h);
                    ok &= hash_json(&mut h, &child.heartbeat);
                } else {
                    false.hash(&mut h);
                }
            }
        }
        match handle.inner.state.work_pool.existing_runtime_store() {
            Ok(Some(store)) => match store.visible_revision() {
                Ok(revision) => revision.hash(&mut h),
                Err(_) => ok = false,
            },
            Ok(None) => 0_u64.hash(&mut h),
            Err(_) => ok = false,
        }
        hash_file_stat(&mut h, &root.join("delivery").join("events.jsonl"));
        hash_file_stat(&mut h, &root.join("delivery").join("reports.jsonl"));
        let store = handle.inner.state.artifact_store.get();
        store.is_some().hash(&mut h);
        let fallback_artifacts = root.join("artifacts");
        let artifacts_root = store.map_or(
            fallback_artifacts.as_path(),
            crate::artifact_store::ArtifactStore::root,
        );
        hash_file_stat(&mut h, &artifacts_root.join("preferences.json"));
        let items_root = artifacts_root.join("items");
        for aid in &cached.child_artifact_ids {
            let dir = items_root.join(aid);
            hash_file_stat(&mut h, &dir);
            hash_file_stat(&mut h, &dir.join("manifest.json"));
            hash_file_stat(&mut h, &dir.join("payload"));
        }
        ok.then(|| h.finish())
    } else {
        None
    };
    let now_before = now_ms();
    let expired = cached
        .child_works_next_expiry_ms
        .is_some_and(|exp| now_before >= exp);
    if fp.is_none() || expired || cached.child_works_fp != fp {
        let works = handle.child_works(session_id);
        let child_ids = &cached
            .router_meta
            .as_ref()
            .map_or(&[][..], |m| m.child_ids.as_slice());
        let (next_expiry, next_fp) =
            match earliest_child_lease_expiry_ms(root, child_ids, now_before) {
                Ok(exp) => (exp, fp),
                Err(_) => (None, None),
            };
        cached.child_works_next_expiry_ms = next_expiry;
        cached.child_works = works;
        cached.child_works_fp = next_fp;
    }
}

fn read_router_meta(
    engine: &Engine,
    session_id: &str,
    cursor: &OriginCursor,
    prev_fps: (Option<u64>, Option<u64>),
) -> Option<RouterMetaRead> {
    let (prev_meta_fp, prev_child_engine_fp) = prev_fps;
    engine.with_sessions(|records| {
        let rec = records.iter().find(|r| r.id == session_id)?;
        let origin_delta = CachedOriginIndex::compute_delta(cursor, rec);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut ch = std::collections::hash_map::DefaultHasher::new();
        rec.messages.len().hash(&mut h);
        rec.updated_at.hash(&mut h);
        std::mem::discriminant(&rec.role).hash(&mut h);
        let meta_ok = hash_json(&mut h, &rec.question_results)
            && hash_json(&mut h, &rec.pending_cards)
            && hash_json(&mut h, &rec.card_origins)
            && hash_json(&mut h, &rec.dispatch_requests)
            && hash_json(&mut h, &rec.pending_router_followups);
        let mut child_ok = true;
        let mut child_records: Vec<&SessionRecord> = Vec::new();
        let mut has_legacy_unversioned = false;
        if rec.role == SessionRole::Router {
            for child in records {
                if child.root_session_id.as_deref() == Some(session_id) {
                    let is_legacy = child.active_task_version.is_none()
                        && child.revision_ledger.is_empty();
                    has_legacy_unversioned |= is_legacy;
                    child.id.hash(&mut h);
                    is_legacy.hash(&mut h);
                    child_status_origin(rec, &child.id, Some(child))
                        .hash(&mut h);
                    child_ok &= hash_child_engine_record(&mut ch, child);
                    child_records.push(child);
                }
            }
        }
        child_records.len().hash(&mut h);
        child_records.len().hash(&mut ch);
        let child_engine_fp = child_ok.then(|| ch.finish());
        // A supplemental delivery can change a projected footer without
        // changing the Router's saved question results.
        let has_gaps = rec
            .question_results
            .iter()
            .any(|r| !r.missing_items.is_empty());
        if has_gaps {
            child_engine_fp.hash(&mut h);
        }
        let meta_fingerprint =
            (meta_ok && (!has_gaps || child_ok)).then(|| h.finish());

        let meta_unchanged =
            prev_meta_fp.is_some() && prev_meta_fp == meta_fingerprint;
        let artifacts_unchanged = prev_child_engine_fp.is_some()
            && prev_child_engine_fp == child_engine_fp;
        let legacy_matches =
            cursor.legacy_key.as_ref().is_some_and(|(ml, ql, cids)| {
                *ml == rec.messages.len()
                    && *ql == rec.question_results.len()
                    && cids.len() == child_records.len()
                    && cids
                        .iter()
                        .zip(&child_records)
                        .all(|(id, c)| id == &c.id)
            });
        let legacy_unchanged = !has_legacy_unversioned || legacy_matches;
        if meta_unchanged && artifacts_unchanged && legacy_unchanged {
            return Some(RouterMetaRead {
                origin_delta,
                has_legacy_unversioned,
                pending_legacy_key: None,
                child_engine_fp,
                updated_child_artifact_ids: None,
                updated_meta: None,
            });
        }
        let updated_child_artifact_ids = (!artifacts_unchanged).then(|| {
            let mut artifact_set = BTreeSet::new();
            for child in &child_records {
                for commit in &child.delivery_commits {
                    for aid in &commit.artifact_ids {
                        artifact_set.insert(aid.clone());
                    }
                }
            }
            artifact_set.into_iter().collect()
        });
        let (child_ids, pending_legacy_key) =
            if !meta_unchanged || !legacy_unchanged {
                let ids: Vec<String> =
                    child_records.iter().map(|c| c.id.clone()).collect();
                let key = pending_legacy_work_event_key(
                    rec,
                    &ids,
                    has_legacy_unversioned,
                    cursor.legacy_key.as_ref(),
                );
                (Some(ids), key)
            } else {
                (None, None)
            };
        let updated_meta = (!meta_unchanged).then(|| {
            let mut child_meta = HashMap::with_capacity(child_records.len());
            for child in &child_records {
                let is_legacy = child.active_task_version.is_none()
                    && child.revision_ledger.is_empty();
                child_meta.insert(
                    child.id.clone(),
                    ChildMetaSnapshot {
                        default_origin: child_status_origin(
                            rec,
                            &child.id,
                            Some(child),
                        ),
                        is_legacy_unversioned: is_legacy,
                    },
                );
            }
            RouterMetaSnapshot {
                child_ids: child_ids.unwrap_or_default(),
                question_results: rec.question_results.clone(),
                supplements: question_supplements(rec, |id| {
                    child_records.iter().copied().find(|child| child.id == id)
                }),
                pending_cards: rec.pending_cards.clone(),
                card_origins: rec.card_origins.clone(),
                dispatch_requests: rec.dispatch_requests.clone(),
                pending_router_followups: rec.pending_router_followups.clone(),
                child_meta,
                meta_fingerprint,
            }
        });
        Some(RouterMetaRead {
            origin_delta,
            has_legacy_unversioned,
            pending_legacy_key,
            child_engine_fp,
            updated_child_artifact_ids,
            updated_meta,
        })
    })
}

fn read_live_window(
    handle: &AgentHandle,
    req: &ChatHistoryWindowRequest,
    budget: (usize, usize),
    cached: &mut CachedSessionWindowIndex,
) -> Option<LiveReadResult> {
    let (max_turns, max_bytes) = budget;
    let CachedSessionWindowIndex {
        boundary,
        origin,
        router_meta,
        child_works,
        child_lines_fp,
        child_lines,
        ..
    } = cached;
    let router_meta = router_meta.as_ref();
    let live = lock(&handle.inner.state.live);
    let session = live.get(&req.session_id)?;
    let sync = boundary.sync(&session.projection);
    let total_turns = boundary.total_turns();
    let total_source_lines = session.projection.lines.len();
    let streaming_source_row = session.projection.streaming_row();
    let has_pending_text = session.projection.has_pending_text();
    let pending_fp = session.projection.pending_fingerprint();
    let role = session.role;
    let status = session.status.clone();
    let child_ids: &[String] =
        router_meta.map_or(&[][..], |m| m.child_ids.as_slice());

    let resolved = resolve_turn_range(
        &req.direction,
        boundary,
        origin,
        &live,
        child_ids,
        router_meta,
        (max_turns, max_bytes),
    );
    let (first_turn, end_turn, mut early_outcome) = match resolved {
        Ok((f, e)) => (f, e, None),
        Err(miss) => (0, 0, Some(miss)),
    };
    let has_older = first_turn > 0;
    let has_newer = end_turn < total_turns;

    if role == SessionRole::Router && !child_ids.is_empty() {
        let mut lh = std::collections::hash_map::DefaultHasher::new();
        for cid in child_ids {
            cid.hash(&mut lh);
            if let Some(child) = live.get(cid) {
                true.hash(&mut lh);
                child.projection.instance_id().hash(&mut lh);
                child.projection.version().hash(&mut lh);
                child.projection.structural_epoch().hash(&mut lh);
                child.projection.lines.len().hash(&mut lh);
                child.card_receipts.len().hash(&mut lh);
                for (k, v) in &child.card_receipts {
                    k.hash(&mut lh);
                    v.hash(&mut lh);
                }
            } else {
                false.hash(&mut lh);
            }
        }
        let next_fp = lh.finish();
        if *child_lines_fp != Some(next_fp) {
            let previous: HashMap<_, _> = child_lines
                .drain(..)
                .map(|c| (c.child_id, (c.activity_revision, c.activity)))
                .collect();
            *child_lines = child_ids
                .iter()
                .filter_map(|cid| {
                    let child = live.get(cid)?;
                    let card_lines: Vec<ChatLine> = child
                        .projection
                        .lines
                        .iter()
                        .filter(|l| {
                            matches!(
                                l,
                                ChatLine::Verification { .. }
                                    | ChatLine::Artifact { .. }
                            )
                        })
                        .cloned()
                        .collect();
                    let mut ch =
                        std::collections::hash_map::DefaultHasher::new();
                    let content_ok = hash_json(&mut ch, &child.card_receipts)
                        && hash_json(&mut ch, &card_lines);
                    let projection = &child.projection;
                    let activity_revision = (
                        projection.instance_id(),
                        projection.structural_epoch(),
                        projection.lines.len(),
                    );
                    let activity = previous
                        .get(cid)
                        .filter(|(rev, _)| *rev == activity_revision)
                        .map_or_else(
                            || activity::tool_rows(&projection.lines),
                            |(_, rows)| Arc::clone(rows),
                        );
                    Some(ChildLineSnapshot {
                        activity_revision,
                        activity,
                        child_id: cid.clone(),
                        card_receipts: child.card_receipts.clone(),
                        card_lines,
                        content_fp: content_ok.then(|| ch.finish()),
                    })
                })
                .collect();
            *child_lines_fp = Some(next_fp);
        }
    } else if !child_lines.is_empty() || child_lines_fp.is_some() {
        child_lines.clear();
        *child_lines_fp = None;
    }

    let line_range_preview = boundary.turn_line_range(first_turn, end_turn);
    let streaming_for_stamp = if has_newer && !sync.rebuilt {
        streaming_source_row.filter(|&row| {
            row >= line_range_preview.start && row < line_range_preview.end
        })
    } else {
        streaming_source_row
    };
    let revision = compute_window_revision(&RevisionStampInput {
        instance_id: session.projection.instance_id(),
        structural_epoch: session.projection.structural_epoch(),
        proj_version: if has_newer && !sync.rebuilt {
            0
        } else {
            session.projection.version()
        },
        total_source_lines: if has_newer && !sync.rebuilt {
            0
        } else {
            total_source_lines
        },
        first_turn,
        end_turn,
        has_newer,
        streaming_source_row: streaming_for_stamp,
        pending_fp: if has_newer && !sync.rebuilt {
            0
        } else {
            pending_fp
        },
        running_tool_count: boundary.running_tool_count,
        status: &status,
        summary_rev: boundary.summary_revision,
        meta_fp: router_meta.and_then(|m| m.meta_fingerprint).unwrap_or(0),
        supplement_fp: router_meta
            .filter(|m| !m.supplements.is_empty())
            .and(cached.child_works_fp),
        child_works,
        child_lines,
    });
    let summary_revision = compute_summary_revision(
        boundary.summary_revision,
        router_meta,
        child_lines,
    );
    let meta_cacheable = router_meta
        .is_none_or(|m| m.meta_fingerprint.is_some())
        && child_lines.iter().all(|c| c.content_fp.is_some());

    if early_outcome.is_none()
        && meta_cacheable
        && req.known_revision == Some(revision)
        && req.known_summary_revision == Some(summary_revision)
    {
        early_outcome = Some(ChatHistoryWindowOutcome::Unchanged);
    }

    let stats = WindowReadStats {
        scanned_lines: sync.scanned_lines,
        copied_lines: 0,
        copied_bytes: 0,
        full_session_clones: 0,
        index_rebuilt: sync.rebuilt,
        total_source_lines,
        engine_lock_ns: 0,
    };

    if early_outcome.is_some() {
        drop(live);
        return Some(LiveReadResult {
            role,
            status,
            streaming_source_row,
            has_pending_text,
            first_turn,
            end_turn,
            total_turns,
            has_older,
            has_newer,
            oldest_anchor: None,
            newest_anchor: None,
            rows: Vec::new(),
            slice_start_line: 0,
            slice_end_line: 0,
            sparse_base_deliverables: None,
            recent_sent_prompts: None,
            stats,
            revision,
            summary_revision,
            early_outcome,
        });
    }

    let line_range = boundary.turn_line_range(first_turn, end_turn);
    let slice_start_line = line_range.start;
    let slice_end_line = line_range.end;
    let rows = session.projection.visible_slice(line_range, !has_newer);

    let oldest_anchor = (first_turn < end_turn).then(|| {
        boundary
            .turn_anchor_id(&session.projection.lines, first_turn)
            .map_or(ChatHistoryAnchor::TurnIndex(first_turn), |id| {
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::User),
                    id,
                }
            })
    });
    let newest_anchor = (first_turn < end_turn).then(|| {
        let last = end_turn - 1;
        boundary
            .turn_anchor_id(&session.projection.lines, last)
            .map_or(ChatHistoryAnchor::TurnIndex(last), |id| {
                ChatHistoryAnchor::Message {
                    kind: Some(ChatHistoryRowKind::User),
                    id,
                }
            })
    });

    let (sparse_base_deliverables, recent_sent_prompts) = if meta_cacheable
        && req.known_summary_revision == Some(summary_revision)
    {
        (None, None)
    } else {
        let sparse = boundary
            .deliverable_rows
            .iter()
            .filter_map(|&ix| {
                session
                    .projection
                    .lines
                    .get(ix)
                    .map(|line| (boundary.line_to_turn(ix), line.clone()))
            })
            .collect();
        let recent = boundary.recent_user_lines(
            &session.projection.lines,
            MAX_RECENT_SENT_PROMPTS,
        );
        (Some(sparse), Some(recent))
    };
    drop(live);

    Some(LiveReadResult {
        role,
        status,
        streaming_source_row,
        has_pending_text,
        first_turn,
        end_turn,
        total_turns,
        has_older,
        has_newer,
        oldest_anchor,
        newest_anchor,
        rows,
        slice_start_line,
        slice_end_line,
        sparse_base_deliverables,
        recent_sent_prompts,
        stats,
        revision,
        summary_revision,
        early_outcome: None,
    })
}

fn compute_window_revision(input: &RevisionStampInput<'_>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    input.instance_id.hash(&mut h);
    input.structural_epoch.hash(&mut h);
    input.proj_version.hash(&mut h);
    input.total_source_lines.hash(&mut h);
    input.first_turn.hash(&mut h);
    input.end_turn.hash(&mut h);
    input.has_newer.hash(&mut h);
    input.streaming_source_row.hash(&mut h);
    input.pending_fp.hash(&mut h);
    input.running_tool_count.hash(&mut h);
    input.status.key().hash(&mut h);
    if let TurnStatus::Error { message } = input.status {
        message.hash(&mut h);
    }
    input.summary_rev.hash(&mut h);
    input.meta_fp.hash(&mut h);
    input.supplement_fp.hash(&mut h);
    input.child_works.len().hash(&mut h);
    for w in input.child_works {
        w.work_id.hash(&mut h);
        std::mem::discriminant(&w.state).hash(&mut h);
        w.title.hash(&mut h);
        w.heartbeat
            .as_ref()
            .map(|hb| hb.current_action.as_str())
            .hash(&mut h);
        w.pending_cards.len().hash(&mut h);
        for card in &w.pending_cards {
            card.card_id().hash(&mut h);
            attention::pending_card_summary_title(card).hash(&mut h);
        }
    }
    input.child_lines.len().hash(&mut h);
    for c in input.child_lines {
        c.activity_revision.hash(&mut h);
        c.child_id.hash(&mut h);
        c.content_fp.hash(&mut h);
    }
    h.finish()
}

fn compute_summary_revision(
    base_summary_rev: u64,
    router_meta: Option<&RouterMetaSnapshot>,
    child_lines: &[ChildLineSnapshot],
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    base_summary_rev.hash(&mut h);
    if let Some(meta) = router_meta {
        for qr in &meta.question_results {
            if !qr.is_error && !qr.legacy_fallback && qr.delivered_to_chat {
                qr.origin_message_id.hash(&mut h);
                qr.artifact_ids.hash(&mut h);
            }
        }
        for fu in &meta.pending_router_followups {
            fu.submission_id.hash(&mut h);
            fu.text.hash(&mut h);
        }
    }
    child_lines.len().hash(&mut h);
    for c in child_lines {
        c.child_id.hash(&mut h);
        c.content_fp.hash(&mut h);
    }
    h.finish()
}

fn count_projected_qr_replies(
    router_meta: Option<&RouterMetaSnapshot>,
    origin: &CachedOriginIndex,
    total_turns: usize,
) -> usize {
    let Some(meta) = router_meta else {
        return 0;
    };
    meta.question_results
        .iter()
        .filter(|qr| {
            let is_empty_non_paste = qr.result_key.starts_with("paste:")
                && qr.artifact_ids.is_empty()
                && !qr.worker_id.starts_with("paste:");
            !qr.delivered_via_router_message
                && qr.delivered_to_chat
                && !qr.is_error
                && !is_empty_non_paste
                && (qr.legacy_fallback
                    || qr
                        .origin_message_id
                        .as_deref()
                        .and_then(|o| origin.origin_to_turn.get(o).copied())
                        .is_some_and(|t| t < total_turns))
        })
        .count()
}

#[cfg(test)]
mod tests;
