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

mod index;
mod project;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::time::Instant;

use flowy_agent_core::{
    DispatchRecord, Engine, PendingCard, PendingRouterFollowup,
    QuestionResultRecord, SessionRole,
};
use serde::{Deserialize, Serialize};

use self::index::{
    CachedOriginIndex, HistoryBoundaryIndex, OriginCursor, OriginDelta,
    pending_legacy_work_event_key,
};
use self::project::{
    CardProjectInput, WindowClassifyInput, build_sparse_summary_lines,
    classify_window_rows, compute_pending_router_followups,
    project_child_and_qr_cards, resolve_turn_range,
};
use crate::handle::chat_projection::append_projected_question_results_for_range;
use crate::handle::{
    AgentHandle, AttentionItem, ChatHistory, ChatLine, ChildWorkSummary,
    TurnStatus, attention, lock, observer,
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
    OriginKey(String),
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

struct ChildMetaSnapshot {
    default_origin: Option<String>,
    is_legacy_unversioned: bool,
}

struct RouterMetaSnapshot {
    child_ids: Vec<String>,
    question_results: Vec<QuestionResultRecord>,
    pending_cards: Vec<PendingCard>,
    card_origins: BTreeMap<String, String>,
    dispatch_requests: BTreeMap<String, DispatchRecord>,
    pending_router_followups: Vec<PendingRouterFollowup>,
    child_meta: HashMap<String, ChildMetaSnapshot>,
    origin_delta: OriginDelta,
    pending_legacy_key: Option<(usize, usize, Vec<String>)>,
    meta_fingerprint: u64,
}

#[derive(Clone)]
struct ChildLineSnapshot {
    child_id: String,
    card_receipts: BTreeMap<String, String>,
    card_lines: Vec<ChatLine>,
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
    sparse_base_deliverables: Option<Vec<(Option<usize>, ChatLine)>>,
    recent_sent_prompts: Option<Vec<ChatLine>>,
    child_lines: Vec<ChildLineSnapshot>,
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

        // Step 1: Compact engine metadata via `with_sessions` (0 full record clones).
        let engine = lock(&self.inner.engine).clone();
        let (mut router_meta, engine_lock_ns) = if let Some(ref eng) = engine {
            let t0 = Instant::now();
            let cursor = cached.origin.cursor();
            let meta = read_router_meta(eng, &req.session_id, &cursor);
            (
                meta,
                u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX),
            )
        } else {
            (None, 0)
        };
        if let Some(ref mut meta) = router_meta {
            let delta = std::mem::replace(
                &mut meta.origin_delta,
                OriginDelta::Unchanged,
            );
            cached.origin.apply_delta(delta);
            if meta.child_ids.is_empty() {
                cached.origin.legacy_key = None;
                cached.origin.legacy_work_event_turns.clear();
            } else if let Some(key) = meta.pending_legacy_key.take()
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
        }
        let child_ids: Vec<String> = router_meta
            .as_ref()
            .map_or_else(Vec::new, |m| m.child_ids.clone());
        let child_works = if child_ids.is_empty() {
            Vec::new()
        } else {
            self.child_works(&req.session_id)
        };

        // Step 2: Brief `live` lock — sync boundary index, resolve range, check
        // `Unchanged` before cloning `visible_slice`.
        let Some(mut live_read) = read_live_window(
            self,
            req,
            (max_turns, max_bytes),
            &mut cached,
            &child_works,
            router_meta.as_ref(),
        ) else {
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
                router_meta.as_ref(),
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
        let need_summary =
            req.known_summary_revision != Some(live_read.summary_revision);

        if live_read.role == SessionRole::Router
            && let Some(ref meta) = router_meta
        {
            let stream_snapshot =
                local_streaming.and_then(|idx| rows.get(idx).cloned());
            if !meta.question_results.is_empty() {
                projected_result_rows =
                    append_projected_question_results_for_range(
                        &meta.question_results,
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
                    child_lines: &live_read.child_lines,
                    artifact_store: self.inner.state.artifact_store.get(),
                    first_turn: live_read.first_turn,
                    end_turn: live_read.end_turn,
                    include_tail: !live_read.has_newer,
                    total_turns: live_read.total_turns,
                    slice_start_line: live_read.slice_start_line,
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
                router_meta: router_meta.as_ref(),
                origin: &cached.origin,
                boundary: &cached.boundary,
                child_works: &child_works,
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
        let Some(in_live) =
            lock(&self.inner.state.live).get(session_id).map(|session| {
                let _ = cached.boundary.sync(&session.projection);
                (
                    cached.boundary.artifact_ids.contains(artifact_id),
                    session.role,
                )
            })
        else {
            return false;
        };
        lock(&self.inner.state.window_cache).put(session_id, cached);
        if in_live.0 {
            return true;
        }
        if in_live.1 != SessionRole::Router {
            return false;
        }
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return false;
        };
        let (child_ids, has_in_qr) = engine.with_sessions(|records| {
            let mut has_qr = false;
            let mut children = Vec::new();
            for rec in records {
                if rec.id == session_id {
                    has_qr = rec.question_results.iter().any(|qr| {
                        !qr.is_error
                            && !qr.legacy_fallback
                            && qr.delivered_to_chat
                            && qr.artifact_ids.iter().any(|a| a == artifact_id)
                    });
                } else if rec.root_session_id.as_deref() == Some(session_id) {
                    children.push(rec.id.clone());
                }
            }
            (children, has_qr)
        });
        if has_in_qr {
            return true;
        }
        if child_ids.is_empty() {
            return false;
        }
        let live = lock(&self.inner.state.live);
        child_ids.iter().any(|cid| {
            live.get(cid).is_some_and(|child| {
                child.projection.lines.iter().any(|line| {
                    matches!(line, ChatLine::Artifact { artifact_id: aid } if aid == artifact_id)
                })
            })
        })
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

fn read_router_meta(
    engine: &Engine,
    session_id: &str,
    cursor: &OriginCursor,
) -> Option<RouterMetaSnapshot> {
    engine.with_sessions(|records| {
        let rec = records.iter().find(|r| r.id == session_id)?;
        let origin_delta = CachedOriginIndex::compute_delta(cursor, rec);
        let mut child_ids = Vec::new();
        let mut child_meta = HashMap::new();
        let mut has_legacy_unversioned = false;
        if rec.role == SessionRole::Router {
            for child in records {
                if child.root_session_id.as_deref() == Some(session_id) {
                    let is_legacy = child.active_task_version.is_none()
                        && child.revision_ledger.is_empty();
                    has_legacy_unversioned |= is_legacy;
                    child_ids.push(child.id.clone());
                    child_meta.insert(
                        child.id.clone(),
                        ChildMetaSnapshot {
                            default_origin:
                                attention::default_origin_message_id(child),
                            is_legacy_unversioned: is_legacy,
                        },
                    );
                }
            }
        }
        let pending_legacy_key = pending_legacy_work_event_key(
            rec,
            &child_ids,
            has_legacy_unversioned,
            cursor.legacy_key.as_ref(),
        );
        let mut h = std::collections::hash_map::DefaultHasher::new();
        rec.messages.len().hash(&mut h);
        rec.updated_at.hash(&mut h);
        rec.question_results.len().hash(&mut h);
        for qr in &rec.question_results {
            qr.result_key.hash(&mut h);
            qr.contract_revision.hash(&mut h);
            qr.delivered_to_chat.hash(&mut h);
            qr.is_error.hash(&mut h);
            qr.artifact_ids.len().hash(&mut h);
            qr.body.len().hash(&mut h);
        }
        rec.pending_cards.len().hash(&mut h);
        for c in &rec.pending_cards {
            c.card_id().hash(&mut h);
        }
        rec.card_origins.len().hash(&mut h);
        rec.dispatch_requests.len().hash(&mut h);
        rec.pending_router_followups.len().hash(&mut h);
        for fu in &rec.pending_router_followups {
            fu.submission_id.hash(&mut h);
        }
        child_ids.hash(&mut h);
        Some(RouterMetaSnapshot {
            child_ids,
            question_results: rec.question_results.clone(),
            pending_cards: rec.pending_cards.clone(),
            card_origins: rec.card_origins.clone(),
            dispatch_requests: rec.dispatch_requests.clone(),
            pending_router_followups: rec.pending_router_followups.clone(),
            child_meta,
            origin_delta,
            pending_legacy_key,
            meta_fingerprint: h.finish(),
        })
    })
}

fn read_live_window(
    handle: &AgentHandle,
    req: &ChatHistoryWindowRequest,
    budget: (usize, usize),
    cached: &mut CachedSessionWindowIndex,
    child_works: &[ChildWorkSummary],
    router_meta: Option<&RouterMetaSnapshot>,
) -> Option<LiveReadResult> {
    let (max_turns, max_bytes) = budget;
    let live = lock(&handle.inner.state.live);
    let session = live.get(&req.session_id)?;
    let sync = cached.boundary.sync(&session.projection);
    let boundary = &cached.boundary;
    let origin = &cached.origin;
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

    let child_lines: Vec<ChildLineSnapshot> =
        if role == SessionRole::Router && !child_ids.is_empty() {
            child_ids
                .iter()
                .filter_map(|cid| {
                    let child = live.get(cid)?;
                    let card_lines = child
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
                    Some(ChildLineSnapshot {
                        child_id: cid.clone(),
                        card_receipts: child.card_receipts.clone(),
                        card_lines,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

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
        meta_fp: router_meta.map_or(0, |m| m.meta_fingerprint),
        child_works,
        child_lines: &child_lines,
    });
    let summary_revision = compute_summary_revision(
        boundary.summary_revision,
        router_meta,
        &child_lines,
    );

    if early_outcome.is_none()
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
            sparse_base_deliverables: None,
            recent_sent_prompts: None,
            child_lines,
            stats,
            revision,
            summary_revision,
            early_outcome,
        });
    }

    let line_range = boundary.turn_line_range(first_turn, end_turn);
    let slice_start_line = line_range.start;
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

    let (sparse_base_deliverables, recent_sent_prompts) =
        if req.known_summary_revision == Some(summary_revision) {
            (None, None)
        } else {
            let sparse =
                boundary
                    .deliverable_rows
                    .iter()
                    .filter_map(|&ix| {
                        session.projection.lines.get(ix).map(|line| {
                            (boundary.line_to_turn(ix), line.clone())
                        })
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
        sparse_base_deliverables,
        recent_sent_prompts,
        child_lines,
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
    input.child_works.len().hash(&mut h);
    for w in input.child_works {
        w.work_id.hash(&mut h);
        std::mem::discriminant(&w.state).hash(&mut h);
        w.title.hash(&mut h);
        w.pending_cards.len().hash(&mut h);
    }
    input.child_lines.len().hash(&mut h);
    for c in input.child_lines {
        c.child_id.hash(&mut h);
        c.card_lines.len().hash(&mut h);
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
                qr.artifact_ids.hash(&mut h);
            }
        }
        for fu in &meta.pending_router_followups {
            fu.submission_id.hash(&mut h);
        }
    }
    for c in child_lines {
        c.child_id.hash(&mut h);
        for l in &c.card_lines {
            match l {
                ChatLine::Artifact { artifact_id } => artifact_id.hash(&mut h),
                ChatLine::Verification {
                    report_id,
                    artifact_path,
                    ok,
                    override_used,
                    ..
                } => {
                    report_id.hash(&mut h);
                    artifact_path.hash(&mut h);
                    ok.hash(&mut h);
                    override_used.hash(&mut h);
                }
                _ => {}
            }
        }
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
