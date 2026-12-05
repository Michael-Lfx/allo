//! Single-pass read-only batched snapshot inputs for the Work Board and
//! single-session context projection.
//!
//! Boundary invariant: acquires each underlying `AgentHandle` / `Engine` mutex
//! at most once per call and never nests mutex acquisitions that were not
//! previously nested.

use std::collections::{BTreeSet, HashMap, HashSet};

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, BranchHeartbeat, ReceiptState,
    SessionRecord, SessionRole, SessionTurnUsageIndex,
};

use super::attention::{
    AttentionItem, LiveAttnView, collect_all_attentions_from_records,
    split_active_attentions_and_dismissed_receipts,
};
use super::observer::extract_session_preview;
use super::router::{
    ChildLiveView, ChildWorkSummary, build_child_works_from_records,
    live_lines_verification_passed,
};
use super::work::{
    build_offline_work_contracts, compute_board_work_contracts_from_records,
};
use super::{
    AgentHandle, ChatLine, ReportedContextUsage, SessionSummary, TurnStatus,
    WorkStatus, append_pending_router_followups_for_record,
    append_projected_question_results_for_record, lock,
    reported_context_from_record, turn_usage_index_for_record,
};

/// Batched per-session inputs for one top-level (non-Worker) conversation row
/// on the Work Board.
#[derive(Clone, Debug)]
pub struct BoardSessionInput {
    pub summary: SessionSummary,
    pub lines: Vec<ChatLine>,
    pub role: SessionRole,
    pub status: TurnStatus,
    pub heartbeat: Option<BranchHeartbeat>,
    pub preview: Option<String>,
    pub latest_reported_context: Option<ReportedContextUsage>,
    pub turn_usage_index: SessionTurnUsageIndex,
    pub child_works: Vec<ChildWorkSummary>,
}

/// Complete read-only batched snapshot inputs collected from [`AgentHandle`] in
/// at most one lock acquisition per underlying mutex.
#[derive(Clone, Debug, Default)]
pub struct BoardSnapshotInputs {
    pub sessions: Vec<BoardSessionInput>,
    pub session_attentions: HashMap<String, Vec<AttentionItem>>,
    pub busy_session_ids: HashSet<String>,
    pub overridden_artifact_hashes: BTreeSet<String>,
    pub session_contracts: HashMap<String, WorkStatus>,
    pub work_contracts: HashMap<String, WorkStatus>,
    pub dismissed_receipt_ids: HashSet<String>,
    pub worker_lines: HashMap<String, Vec<ChatLine>>,
    pub worker_reported_contexts: HashMap<String, ReportedContextUsage>,
}

struct LiveBoardEntry {
    summary: Option<SessionSummary>,
    raw_lines: Vec<ChatLine>,
    role: SessionRole,
    status: TurnStatus,
    heartbeat: Option<BranchHeartbeat>,
    title: String,
    updated_at: u64,
}

impl LiveBoardEntry {
    fn as_attn_view(&self) -> LiveAttnView<'_> {
        LiveAttnView {
            status: &self.status,
            lines: &self.raw_lines,
            title: &self.title,
            updated_at: self.updated_at,
        }
    }

    fn as_child_view(
        &self,
        verified_passed: Option<bool>,
    ) -> ChildLiveView<'_> {
        ChildLiveView {
            status: &self.status,
            heartbeat: self.heartbeat.as_ref(),
            title: &self.title,
            updated_at: self.updated_at,
            verified_passed,
        }
    }
}

impl AgentHandle {
    /// Collects all Work Board snapshot inputs across all conversations and
    /// owned child Workers in at most one acquisition per underlying mutex.
    #[must_use]
    pub fn board_snapshot_inputs(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
    ) -> BoardSnapshotInputs {
        self.collect_board_snapshot_inputs(None, visible_receipts)
    }

    /// Collects single-session board inputs for `root_session_id` and its
    /// owned child Workers without cloning unrelated conversations.
    #[must_use]
    pub fn session_board_snapshot_inputs(
        &self,
        root_session_id: &str,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
    ) -> BoardSnapshotInputs {
        self.collect_board_snapshot_inputs(
            Some(root_session_id),
            visible_receipts,
        )
    }

    fn collect_board_snapshot_inputs(
        &self,
        only_root_id: Option<&str>,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
    ) -> BoardSnapshotInputs {
        // 1. Acquire `engine` Arc once and release immediately.
        let engine = lock(&self.inner.engine).clone();

        // 2. Acquire `live` once for all matching top-level + child sessions.
        let mut live_entries: HashMap<String, LiveBoardEntry> = HashMap::new();
        let mut busy_session_ids: HashSet<String> = HashSet::new();
        {
            let live = lock(&self.inner.state.live);
            for (id, session) in live.iter() {
                if let Some(target_root) = only_root_id
                    && id != target_root
                    && session.root_session_id.as_deref() != Some(target_root)
                {
                    continue;
                }
                if session.status.is_busy() {
                    busy_session_ids.insert(id.clone());
                }
                let summary =
                    (session.role != SessionRole::Worker).then(|| {
                        SessionSummary {
                            id: id.clone(),
                            title: session.title.clone(),
                            updated_at: session.updated_at,
                            project_id: session.legacy_project_id(),
                            workspace_root: session.bound_workspace_root(),
                            pinned: session.pinned,
                            archived: session.archived,
                        }
                    });
                live_entries.insert(
                    id.clone(),
                    LiveBoardEntry {
                        summary,
                        raw_lines: session.projection.lines.clone(),
                        role: session.role,
                        status: session.status.clone(),
                        heartbeat: session.heartbeat.clone(),
                        title: session.title.clone(),
                        updated_at: session.updated_at,
                    },
                );
            }
        }

        // 3. Acquire `live_telemetry` once for latest in-flight context usage.
        let live_reported_contexts: HashMap<String, ReportedContextUsage> = {
            let telemetry = lock(&self.inner.state.live_telemetry);
            telemetry
                .iter()
                .filter(|(id, _)| {
                    only_root_id.is_none()
                        || live_entries.contains_key(id.as_str())
                })
                .filter_map(|(id, records)| {
                    records
                        .iter()
                        .rev()
                        .find_map(reported_context_from_record)
                        .map(|usage| (id.clone(), usage))
                })
                .collect()
        };

        // 4. Acquire `external_effect_verifier` once.
        let verifier = lock(&self.inner.state.external_effect_verifier).clone();

        // 5. Load read-only store/disk inputs outside all mutexes.
        let all_receipts = AcceptanceQueue::new(self.inner.state.root.clone())
            .all()
            .unwrap_or_default();
        let delivery_store = crate::delivery::DeliveryStore::new(
            self.inner.state.root.join("delivery"),
        );
        let (overridden_artifact_hashes, override_index) =
            match delivery_store.overridden_hashes_and_index() {
                Ok((hashes, index)) => (hashes, Some(index)),
                Err(_) => (BTreeSet::new(), None),
            };
        let store = self.inner.state.artifact_store.get();
        let committed_ids = store
            .and_then(|s| s.committed_ids().ok())
            .unwrap_or_default();

        // Pre-compute top-level ordering, previews (from raw lines before
        // Router projection), and Worker live verification flags outside locks.
        let mut summaries: Vec<SessionSummary> = live_entries
            .values_mut()
            .filter_map(|entry| entry.summary.take())
            .collect();
        summaries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });

        let mut previews: HashMap<String, Option<String>> =
            HashMap::with_capacity(summaries.len());
        let mut live_verified_by_id: HashMap<String, Option<bool>> =
            HashMap::new();
        for (id, entry) in &live_entries {
            if entry.role == SessionRole::Worker {
                live_verified_by_id.insert(
                    id.clone(),
                    live_lines_verification_passed(&entry.raw_lines),
                );
            } else {
                previews.insert(
                    id.clone(),
                    extract_session_preview(&entry.raw_lines),
                );
            }
        }

        // 6. Acquire `engine.inner` at most once (preserving `engine -> fence`).
        if let Some(engine) = engine {
            return engine.with_sessions_snapshot(|records, active_ids| {
                let record_by_id: HashMap<&str, &SessionRecord> =
                    records.iter().map(|r| (r.id.as_str(), r)).collect();
                let mut children_by_root: HashMap<&str, Vec<&SessionRecord>> =
                    HashMap::new();
                for rec in records {
                    if rec.role == SessionRole::Worker
                        && let Some(root_id) = rec.root_session_id.as_deref()
                    {
                        if only_root_id.is_some_and(|target| target != root_id)
                        {
                            continue;
                        }
                        children_by_root.entry(root_id).or_default().push(rec);
                    }
                }

                let (session_contracts, work_contracts) =
                    compute_board_work_contracts_from_records(
                        records,
                        only_root_id,
                        visible_receipts,
                        store,
                        &committed_ids,
                    );

                let all_attentions = collect_all_attentions_from_records(
                    records,
                    only_root_id,
                    |sid| {
                        live_entries.get(sid).map(LiveBoardEntry::as_attn_view)
                    },
                    &all_receipts,
                    store,
                    verifier.as_ref(),
                );
                let (session_attentions, dismissed_receipt_ids) =
                    split_active_attentions_and_dismissed_receipts(
                        all_attentions,
                    );

                let mut child_works_by_root: HashMap<
                    String,
                    Vec<ChildWorkSummary>,
                > = HashMap::new();
                for summary in &summaries {
                    let role = live_entries
                        .get(&summary.id)
                        .map(|entry| entry.role)
                        .or_else(|| {
                            record_by_id
                                .get(summary.id.as_str())
                                .map(|rec| rec.role)
                        })
                        .unwrap_or(SessionRole::Standard);
                    if role == SessionRole::Router
                        && let Some(children) =
                            children_by_root.get(summary.id.as_str())
                    {
                        let child_works = build_child_works_from_records(
                            &summary.id,
                            children,
                            &all_receipts,
                            store,
                            override_index.as_ref(),
                            active_ids,
                            |wid| {
                                live_entries.get(wid).map(|entry| {
                                    let verified = live_verified_by_id
                                        .get(wid)
                                        .copied()
                                        .flatten();
                                    entry.as_child_view(verified)
                                })
                            },
                        );
                        child_works_by_root
                            .insert(summary.id.clone(), child_works);
                    }
                }

                // Move owned live payloads now that borrowed scans finished.
                let mut sessions = Vec::with_capacity(summaries.len());
                let mut worker_lines: HashMap<String, Vec<ChatLine>> =
                    HashMap::new();
                let mut worker_reported_contexts: HashMap<
                    String,
                    ReportedContextUsage,
                > = HashMap::new();

                for summary in summaries {
                    let live_entry = live_entries.remove(&summary.id);
                    let role = live_entry
                        .as_ref()
                        .map(|entry| entry.role)
                        .or_else(|| {
                            record_by_id
                                .get(summary.id.as_str())
                                .map(|rec| rec.role)
                        })
                        .unwrap_or(SessionRole::Standard);
                    let (mut lines, status, heartbeat) = match live_entry {
                        Some(entry) => {
                            (entry.raw_lines, entry.status, entry.heartbeat)
                        }
                        None => (Vec::new(), TurnStatus::Idle, None),
                    };
                    if role == SessionRole::Router
                        && let Some(&router_rec) =
                            record_by_id.get(summary.id.as_str())
                    {
                        append_projected_question_results_for_record(
                            router_rec, &mut lines,
                        );
                        append_pending_router_followups_for_record(
                            router_rec, &mut lines,
                        );
                    }

                    let child_works = child_works_by_root
                        .remove(&summary.id)
                        .unwrap_or_default();
                    for worker in &child_works {
                        if let Some(worker_entry) =
                            live_entries.remove(&worker.work_id)
                        {
                            worker_lines.insert(
                                worker.work_id.clone(),
                                worker_entry.raw_lines,
                            );
                        }
                        let worker_reported = live_reported_contexts
                            .get(&worker.work_id)
                            .copied()
                            .or_else(|| {
                                record_by_id
                                    .get(worker.work_id.as_str())
                                    .and_then(|rec| {
                                        rec.telemetry.iter().rev().find_map(
                                            reported_context_from_record,
                                        )
                                    })
                            });
                        if let Some(usage) = worker_reported {
                            worker_reported_contexts
                                .insert(worker.work_id.clone(), usage);
                        }
                    }

                    let latest_reported_context = live_reported_contexts
                        .get(&summary.id)
                        .copied()
                        .or_else(|| {
                            record_by_id.get(summary.id.as_str()).and_then(
                                |rec| {
                                    rec.telemetry
                                        .iter()
                                        .rev()
                                        .find_map(reported_context_from_record)
                                },
                            )
                        });
                    let turn_usage_index = record_by_id
                        .get(summary.id.as_str())
                        .map_or_else(SessionTurnUsageIndex::default, |&root| {
                            let children = children_by_root
                                .get(summary.id.as_str())
                                .map_or(&[][..], Vec::as_slice);
                            turn_usage_index_for_record(root, children)
                        });
                    let preview = previews.remove(&summary.id).flatten();

                    sessions.push(BoardSessionInput {
                        summary,
                        lines,
                        role,
                        status,
                        heartbeat,
                        preview,
                        latest_reported_context,
                        turn_usage_index,
                        child_works,
                    });
                }

                BoardSnapshotInputs {
                    sessions,
                    session_attentions,
                    busy_session_ids,
                    overridden_artifact_hashes,
                    session_contracts,
                    work_contracts,
                    dismissed_receipt_ids,
                    worker_lines,
                    worker_reported_contexts,
                }
            });
        }

        // Engine not yet initialized: mirror offline fallback semantics.
        let sessions = summaries
            .into_iter()
            .map(|summary| {
                let live_entry = live_entries.remove(&summary.id);
                let (lines, role, status, heartbeat) = match live_entry {
                    Some(entry) => (
                        entry.raw_lines,
                        entry.role,
                        entry.status,
                        entry.heartbeat,
                    ),
                    None => (
                        Vec::new(),
                        SessionRole::Standard,
                        TurnStatus::Idle,
                        None,
                    ),
                };
                let latest_reported_context =
                    live_reported_contexts.get(&summary.id).copied();
                let preview = previews.remove(&summary.id).flatten();
                BoardSessionInput {
                    summary,
                    lines,
                    role,
                    status,
                    heartbeat,
                    preview,
                    latest_reported_context,
                    turn_usage_index: SessionTurnUsageIndex::default(),
                    child_works: Vec::new(),
                }
            })
            .collect();

        BoardSnapshotInputs {
            sessions,
            session_attentions: HashMap::new(),
            busy_session_ids,
            overridden_artifact_hashes,
            session_contracts: HashMap::new(),
            work_contracts: build_offline_work_contracts(
                visible_receipts,
                only_root_id,
            ),
            dismissed_receipt_ids: HashSet::new(),
            worker_lines: HashMap::new(),
            worker_reported_contexts: HashMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use flowy_agent_core::{
        InvocationTelemetryKind, InvocationTelemetryRecord,
        InvocationTelemetryStatus, SessionOrigin, SessionRecord, SessionRole,
        WorkAccessMode,
    };

    use super::*;
    use crate::config::LlmConfig;
    use crate::handle::{
        LiveSessionState, reset_thread_lock_count, thread_lock_count,
    };
    use crate::projection::ChatProjection;

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flowy-board-batch-{label}-{}",
            super::super::next_stamp()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn batched_board_snapshot_inputs_match_legacy_queries_and_reduce_locks_for_50_sessions()
     {
        let root = temp_dir("50-sessions");
        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");

        let mut router_ids = Vec::new();
        for ix in 0..50_u64 {
            let sid = format!("sess-{ix:03}");
            let is_router = ix % 5 == 0;
            let role = if is_router {
                SessionRole::Router
            } else {
                SessionRole::Standard
            };
            let mut rec = SessionRecord {
                id: sid.clone(),
                title: format!("Conversation {ix}"),
                updated_at: 1_765_000_000_000 + ix * 1_000,
                role,
                origin: SessionOrigin::Home,
                ..SessionRecord::default()
            };
            rec.telemetry.push(InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status: InvocationTelemetryStatus::Ok,
                turn_index: 0,
                turn_id: Some(format!("turn-{ix}")),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 1_765_000_000_000 + ix * 1_000,
                duration_ms: Some(120),
                ttft_ms: Some(40),
                model_id: Some("deepseek-v4".to_owned()),
                provider: Some("flowy".to_owned()),
                request_id: None,
                http_status: Some(200),
                error_code: None,
                stop_reason: Some("stop".to_owned()),
                input_tokens: Some(4_000 + ix * 100),
                output_tokens: Some(300 + ix),
                cache_read_tokens: Some(1_000),
                cache_write_tokens: None,
            });
            engine.insert_session(rec).expect("insert session");

            let mut projection = ChatProjection::default();
            projection.lines.push(ChatLine::User {
                text: format!("Prompt for session {ix}"),
                message_id: Some(format!("msg-{ix}")),
                submission: None,
            });
            projection.lines.push(ChatLine::Assistant {
                text: format!("Summary answer {ix}"),
                message_id: Some(format!("ans-{ix}")),
            });
            lock(&handle.inner.state.live).insert(
                sid.clone(),
                LiveSessionState {
                    projection,
                    title: format!("Conversation {ix}"),
                    titled: true,
                    pinned: ix == 0,
                    archived: false,
                    auto_title_pending: false,
                    auto_title_in_flight: false,
                    auto_title_attempts: 0,
                    title_signal: flowy_agent_core::types::CancelToken::new(),
                    status: if ix == 1 {
                        TurnStatus::Running
                    } else {
                        TurnStatus::Idle
                    },
                    updated_at: 1_765_000_000_000 + ix * 1_000,
                    turn_started_at: None,
                    workspace: None,
                    origin: SessionOrigin::Home,
                    session_workspace: None,
                    heartbeat: None,
                    role,
                    root_session_id: None,
                    access_mode: WorkAccessMode::ReadWrite,
                    active_turn_is_internal: false,
                    active_turn_prev_status: None,
                    card_receipts: std::collections::BTreeMap::new(),
                    active_dispatch_receipt_id: None,
                },
            );

            if is_router {
                router_ids.push(sid.clone());
                let wid = format!("worker-{ix:03}");
                let mut wrec = SessionRecord {
                    id: wid.clone(),
                    title: format!("Worker {ix}"),
                    updated_at: 1_765_000_500_000 + ix * 1_000,
                    role: SessionRole::Worker,
                    root_session_id: Some(sid.clone()),
                    access_mode: WorkAccessMode::ReadOnly,
                    origin: SessionOrigin::Home,
                    ..SessionRecord::default()
                };
                wrec.telemetry.push(InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: InvocationTelemetryStatus::Ok,
                    turn_index: 0,
                    turn_id: Some(format!("wturn-{ix}")),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: 1_765_000_500_000 + ix * 1_000,
                    duration_ms: Some(90),
                    ttft_ms: Some(30),
                    model_id: Some("deepseek-v4".to_owned()),
                    provider: Some("flowy".to_owned()),
                    request_id: None,
                    http_status: Some(200),
                    error_code: None,
                    stop_reason: Some("stop".to_owned()),
                    input_tokens: Some(2_500 + ix * 50),
                    output_tokens: Some(150),
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                });
                engine.insert_session(wrec).expect("insert worker");

                let mut wproj = ChatProjection::default();
                wproj.lines.push(ChatLine::User {
                    text: format!("Worker task {ix}"),
                    message_id: Some(format!("wmsg-{ix}")),
                    submission: None,
                });
                lock(&handle.inner.state.live).insert(
                    wid,
                    LiveSessionState {
                        projection: wproj,
                        title: format!("Worker {ix}"),
                        titled: true,
                        pinned: false,
                        archived: false,
                        auto_title_pending: false,
                        auto_title_in_flight: false,
                        auto_title_attempts: 0,
                        title_signal: flowy_agent_core::types::CancelToken::new(
                        ),
                        status: TurnStatus::Completed,
                        updated_at: 1_765_000_500_000 + ix * 1_000,
                        turn_started_at: None,
                        workspace: None,
                        origin: SessionOrigin::Home,
                        session_workspace: None,
                        heartbeat: None,
                        role: SessionRole::Worker,
                        root_session_id: Some(sid),
                        access_mode: WorkAccessMode::ReadOnly,
                        active_turn_is_internal: false,
                        active_turn_prev_status: None,
                        card_receipts: std::collections::BTreeMap::new(),
                        active_dispatch_receipt_id: None,
                    },
                );
            }
        }

        // Measure batched path locks + latency.
        reset_thread_lock_count();
        let started = Instant::now();
        let batched = handle.board_snapshot_inputs(&[]);
        let batched_elapsed = started.elapsed();
        let batched_locks = thread_lock_count();

        assert!(
            batched_locks <= 4,
            "batched board_snapshot_inputs must acquire <= 4 HostState locks (1 per mutex), got {batched_locks}"
        );
        assert!(
            batched_elapsed.as_secs() < 5,
            "50-session batched snapshot took unexpectedly long: {batched_elapsed:?}"
        );

        // Measure legacy N+1 sequence locks and assert full field parity.
        reset_thread_lock_count();
        let legacy_sessions = handle.list_sessions();
        let legacy_attentions = handle.session_attention_map();
        let legacy_busy: HashSet<String> =
            handle.busy_session_ids().into_iter().collect();
        let legacy_overridden = handle.overridden_artifact_hashes();
        let (legacy_session_contracts, legacy_work_contracts) =
            handle.board_work_contracts(&[]);
        let legacy_dismissed = handle.dismissed_receipt_ids();

        assert_eq!(batched.sessions.len(), legacy_sessions.len());
        assert!(batched.sessions.len() >= 50);
        assert_eq!(batched.session_attentions, legacy_attentions);
        assert_eq!(batched.busy_session_ids, legacy_busy);
        assert_eq!(batched.overridden_artifact_hashes, legacy_overridden);
        assert_eq!(batched.session_contracts, legacy_session_contracts);
        assert_eq!(batched.work_contracts, legacy_work_contracts);
        assert_eq!(batched.dismissed_receipt_ids, legacy_dismissed);

        for (entry, legacy_summary) in
            batched.sessions.iter().zip(&legacy_sessions)
        {
            assert_eq!(entry.summary.id, legacy_summary.id);
            assert_eq!(entry.summary.title, legacy_summary.title);
            assert_eq!(entry.summary.pinned, legacy_summary.pinned);
            assert_eq!(entry.role, handle.session_role(&legacy_summary.id));
            assert_eq!(entry.status, handle.session_status(&legacy_summary.id));
            assert_eq!(
                entry.heartbeat,
                handle.session_heartbeat(&legacy_summary.id)
            );
            assert_eq!(
                entry.preview,
                handle.session_preview(&legacy_summary.id)
            );
            assert_eq!(entry.lines, handle.session_lines(&legacy_summary.id));
            assert_eq!(
                entry.latest_reported_context,
                handle.latest_reported_context_usage(&legacy_summary.id)
            );
            assert_eq!(
                entry.turn_usage_index,
                handle.session_turn_usage_index(&legacy_summary.id)
            );
            if entry.role == SessionRole::Router {
                let legacy_children = handle.child_works(&legacy_summary.id);
                assert_eq!(entry.child_works, legacy_children);
                for worker in &entry.child_works {
                    assert_eq!(
                        batched
                            .worker_lines
                            .get(&worker.work_id)
                            .cloned()
                            .unwrap_or_default(),
                        handle.session_lines(&worker.work_id)
                    );
                    assert_eq!(
                        batched
                            .worker_reported_contexts
                            .get(&worker.work_id)
                            .copied(),
                        handle.latest_reported_context_usage(&worker.work_id)
                    );
                }
            }
        }
        let legacy_locks = thread_lock_count();
        assert!(
            legacy_locks > 300,
            "legacy N+1 board reads should exceed 300 locks on 50 sessions + 10 workers, got {legacy_locks}"
        );

        // Single-session scoped snapshot matches full snapshot for one Router.
        let target_router = &router_ids[0];
        reset_thread_lock_count();
        let single = handle.session_board_snapshot_inputs(target_router, &[]);
        let single_locks = thread_lock_count();
        assert!(
            single_locks <= 4,
            "single-session board inputs must acquire <= 4 locks, got {single_locks}"
        );
        assert_eq!(single.sessions.len(), 1);
        let full_router = batched
            .sessions
            .iter()
            .find(|entry| entry.summary.id == *target_router)
            .expect("router in full batch");
        let single_router = &single.sessions[0];
        assert_eq!(single_router.summary.id, full_router.summary.id);
        assert_eq!(single_router.lines, full_router.lines);
        assert_eq!(single_router.child_works, full_router.child_works);
        assert_eq!(
            single_router.latest_reported_context,
            full_router.latest_reported_context
        );
        assert_eq!(single.worker_lines.len(), full_router.child_works.len());

        // Hostile / unknown root ID returns empty sessions cleanly.
        let missing =
            handle.session_board_snapshot_inputs("nonexistent-session", &[]);
        assert!(missing.sessions.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }
}
