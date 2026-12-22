//! Single-pass read-only batched snapshot inputs for the Work Board and
//! single-session context projection.
//!
//! Boundary invariant: acquires each underlying `AgentHandle` / `Engine` /
//! `ArtifactStore` mutex at most once per call, preloads disk/store inputs
//! outside `Engine`, and never nests mutex acquisitions that were not
//! previously nested.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, BranchHeartbeat, PendingCard,
    ReceiptState, SessionRecord, SessionRole, SessionTurnUsageIndex,
    TurnUsageRuntimeContext, count_flowy_llm_calls_by_turn,
};

use super::attention::{
    AttentionBatchContext, AttentionItem, LiveAttnView,
    collect_all_attentions_from_records,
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
    AgentHandle, ArtifactLookup, ChatLine, ReportedContextUsage,
    SessionSummary, TurnStatus, WorkStatus,
    append_pending_router_followups_for_record,
    append_projected_question_results_for_record, index_receipts_by_owner,
    lock, reported_context_from_record, turn_usage_index_for_record,
};

/// Threshold in milliseconds above which snapshot collection emits a `warn!`
/// event for observability.
const SLOW_SNAPSHOT_WARN_MS: u128 = 50;

#[derive(Clone, Copy, Debug, Default)]
struct BoardSnapshotPhaseTiming {
    live_scan: u128,
    live_telemetry: u128,
    delivery: u128,
    engine_project: u128,
}

fn log_board_snapshot_collect(
    scope: &str,
    online: bool,
    snapshot_reason: &str,
    snapshot: &BoardSnapshotInputs,
    duration_ms: u128,
    phases: BoardSnapshotPhaseTiming,
) {
    let thread = std::thread::current();
    let execution_thread = thread.name().unwrap_or("unnamed").to_owned();
    let sessions = snapshot.sessions.len();
    let workers = snapshot.worker_root_ids.len();
    let busy = snapshot.busy_session_ids.len();
    let attentions = snapshot.session_attentions.len();
    if duration_ms >= SLOW_SNAPSHOT_WARN_MS {
        tracing::warn!(
            target: "flowy_agent::snapshot",
            scope,
            online,
            snapshot_reason,
            sessions,
            workers,
            busy,
            attentions,
            duration_ms,
            phase_live_scan_ms = phases.live_scan,
            phase_live_telemetry_ms = phases.live_telemetry,
            phase_delivery_ms = phases.delivery,
            phase_engine_project_ms = phases.engine_project,
            execution_thread,
            "slow board snapshot collection"
        );
    } else {
        tracing::debug!(
            target: "flowy_agent::snapshot",
            scope,
            online,
            snapshot_reason,
            sessions,
            workers,
            busy,
            attentions,
            duration_ms,
            phase_live_scan_ms = phases.live_scan,
            phase_live_telemetry_ms = phases.live_telemetry,
            phase_delivery_ms = phases.delivery,
            phase_engine_project_ms = phases.engine_project,
            execution_thread,
            "collected board snapshot inputs"
        );
    }
}

/// Batched per-session inputs for one top-level (non-Worker) conversation row
/// on the Work Board.
#[derive(Clone, Debug)]
pub struct BoardSessionInput {
    pub summary: SessionSummary,
    pub role: SessionRole,
    pub lines: Vec<ChatLine>,
    pub status: TurnStatus,
    pub heartbeat: Option<BranchHeartbeat>,
    pub preview: Option<String>,
    pub latest_reported_context: Option<ReportedContextUsage>,
    pub turn_usage_index: SessionTurnUsageIndex,
    pub child_works: Vec<ChildWorkSummary>,
    /// Actionable pending cards owned directly by this top-level session
    /// (excluding child Workers, whose cards are carried on `child_works`).
    pub own_pending_cards: Vec<PendingCard>,
}

/// Complete read-only batched snapshot inputs collected from [`AgentHandle`] in
/// at most one lock acquisition per underlying mutex.
#[derive(Clone, Debug, Default)]
pub struct BoardSnapshotInputs {
    pub active_session_id: Option<String>,
    /// Whether this snapshot was collected from an initialized online `Engine`
    /// (with authoritative `child_works`, `own_pending_cards`, and attentions).
    pub engine_ready: bool,
    pub sessions: Vec<BoardSessionInput>,
    pub session_attentions: HashMap<String, Vec<AttentionItem>>,
    pub busy_session_ids: HashSet<String>,
    /// `worker_session_id -> root_session_id` mapping for all known child Workers.
    pub worker_root_ids: HashMap<String, String>,
    pub overridden_artifact_hashes: BTreeSet<String>,
    pub session_contracts: HashMap<String, WorkStatus>,
    pub work_contracts: HashMap<String, WorkStatus>,
    pub dismissed_receipt_ids: HashSet<String>,
    pub worker_lines: HashMap<String, Vec<ChatLine>>,
    pub worker_reported_contexts: HashMap<String, ReportedContextUsage>,
}

/// Single-pass read-only snapshot for the right-hand Work Inspector, replacing
/// 9 independent getter lock acquisitions with one consistent view.
#[derive(Clone, Debug)]
pub struct SessionInspectorSnapshot {
    pub session_id: String,
    pub root_session_id: String,
    pub role: SessionRole,
    pub is_running: bool,
    pub has_pending_cards: bool,
    pub sibling_works: Vec<ChildWorkSummary>,
    /// `(item, dismissed)` pairs scoped to this session (or its Router subtree).
    pub session_all_attentions: Vec<(AttentionItem, bool)>,
    pub lines: Vec<ChatLine>,
    pub turn_status: TurnStatus,
    pub work_status: Option<WorkStatus>,
}

/// Work canvas only. The row index refers to the unfiltered visible lines.
#[derive(Clone, Debug)]
pub struct WorkStageSnapshot {
    pub lines: Vec<ChatLine>,
    pub streaming_row: Option<usize>,
    pub turn_status: TurnStatus,
    pub session_all_attentions: Vec<(AttentionItem, bool)>,
}

#[derive(Default)]
struct WorkStageTail {
    lines: Vec<ChatLine>,
    streaming_row: Option<usize>,
}

struct LiveBoardEntry {
    summary: Option<SessionSummary>,
    raw_lines: Vec<ChatLine>,
    role: SessionRole,
    status: TurnStatus,
    heartbeat: Option<BranchHeartbeat>,
    title: String,
    updated_at: u64,
    verified_passed: Option<bool>,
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

    fn as_child_view(&self) -> ChildLiveView<'_> {
        ChildLiveView {
            status: &self.status,
            heartbeat: self.heartbeat.as_ref(),
            title: &self.title,
            updated_at: self.updated_at,
            verified_passed: self.verified_passed,
        }
    }
}

fn resolve_reported_context(
    session_id: &str,
    live_reported: &HashMap<String, ReportedContextUsage>,
    record_by_id: &HashMap<&str, &SessionRecord>,
) -> Option<ReportedContextUsage> {
    live_reported.get(session_id).copied().or_else(|| {
        record_by_id.get(session_id).and_then(|rec| {
            rec.telemetry
                .iter()
                .rev()
                .find_map(reported_context_from_record)
        })
    })
}

struct AssembledBoardSessions {
    sessions: Vec<BoardSessionInput>,
    worker_lines: HashMap<String, Vec<ChatLine>>,
    worker_reported_contexts: HashMap<String, ReportedContextUsage>,
}

fn assemble_session_inputs(
    summaries: Vec<SessionSummary>,
    live_entries: &mut HashMap<String, LiveBoardEntry>,
    live_reported: &HashMap<String, ReportedContextUsage>,
    (record_by_id, artifacts): (
        &HashMap<&str, &SessionRecord>,
        Option<ArtifactLookup<'_>>,
    ),
    children_by_root: &HashMap<&str, Vec<&SessionRecord>>,
    turn_usage_runtime: TurnUsageRuntimeContext<'_>,
    mut build_child_works: impl FnMut(
        &str,
        SessionRole,
        &HashMap<String, LiveBoardEntry>,
    ) -> Vec<ChildWorkSummary>,
) -> AssembledBoardSessions {
    let mut sessions = Vec::with_capacity(summaries.len());
    let mut worker_lines: HashMap<String, Vec<ChatLine>> = HashMap::new();
    let mut worker_reported_contexts: HashMap<String, ReportedContextUsage> =
        HashMap::new();

    for summary in summaries {
        let role = live_entries
            .get(&summary.id)
            .map(|entry| entry.role)
            .or_else(|| {
                record_by_id.get(summary.id.as_str()).map(|rec| rec.role)
            })
            .unwrap_or(SessionRole::Standard);
        let child_works = build_child_works(&summary.id, role, live_entries);
        let (mut lines, status, heartbeat) =
            live_entries.remove(&summary.id).map_or_else(
                || (Vec::new(), TurnStatus::Idle, None),
                |entry| (entry.raw_lines, entry.status, entry.heartbeat),
            );
        let preview = extract_session_preview(&lines);
        if role == SessionRole::Router
            && let Some(&router_rec) = record_by_id.get(summary.id.as_str())
        {
            append_projected_question_results_for_record(
                router_rec,
                &mut lines,
                artifacts,
                |id| record_by_id.get(id).copied(),
            );
            append_pending_router_followups_for_record(router_rec, &mut lines);
        }

        for worker in &child_works {
            if let Some(worker_entry) = live_entries.remove(&worker.work_id) {
                worker_lines
                    .insert(worker.work_id.clone(), worker_entry.raw_lines);
            }
            if let Some(usage) = resolve_reported_context(
                &worker.work_id,
                live_reported,
                record_by_id,
            ) {
                worker_reported_contexts.insert(worker.work_id.clone(), usage);
            }
        }

        let latest_reported_context =
            resolve_reported_context(&summary.id, live_reported, record_by_id);
        let turn_usage_index = record_by_id
            .get(summary.id.as_str())
            .map_or_else(SessionTurnUsageIndex::default, |&root| {
                let children = children_by_root
                    .get(summary.id.as_str())
                    .map_or(&[][..], Vec::as_slice);
                turn_usage_index_for_record(root, children, turn_usage_runtime)
            });

        let own_pending_cards = record_by_id
            .get(summary.id.as_str())
            .map_or_default(|rec| rec.pending_cards.clone());

        sessions.push(BoardSessionInput {
            summary,
            role,
            lines,
            status,
            heartbeat,
            preview,
            latest_reported_context,
            turn_usage_index,
            child_works,
            own_pending_cards,
        });
    }

    AssembledBoardSessions {
        sessions,
        worker_lines,
        worker_reported_contexts,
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
        self.collect_board_snapshot_inputs(
            None,
            visible_receipts,
            "unspecified",
        )
    }

    /// Same as [`Self::board_snapshot_inputs`] with an explicit studio refresh
    /// reason for slow-collect attribution.
    #[must_use]
    pub fn board_snapshot_inputs_with_reason(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        snapshot_reason: &'static str,
    ) -> BoardSnapshotInputs {
        self.collect_board_snapshot_inputs(
            None,
            visible_receipts,
            snapshot_reason,
        )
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
            "session_scope",
        )
    }

    fn collect_board_snapshot_inputs(
        &self,
        only_root_id: Option<&str>,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        snapshot_reason: &'static str,
    ) -> BoardSnapshotInputs {
        let started = Instant::now();
        let mut phases = BoardSnapshotPhaseTiming::default();
        let scope = if only_root_id.is_some() {
            "single"
        } else {
            "full"
        };

        // 1. Acquire `engine` Arc and `active` once and release immediately.
        let engine = lock(&self.inner.engine).clone();
        let (persisted_modes, effective_modes) =
            self.permission_indexes_from(engine.as_deref());
        let active_session_id = lock(&self.inner.state.active).clone();

        // 2. Acquire `live` once for all matching top-level + child sessions.
        let mut live_entries: HashMap<String, LiveBoardEntry> = HashMap::new();
        let mut busy_session_ids: HashSet<String> = HashSet::new();
        let mut title_in_flight_session_ids: HashSet<String> = HashSet::new();
        let mut worker_root_ids: HashMap<String, String> = HashMap::new();
        let live_started = Instant::now();
        {
            let live = lock(&self.inner.state.live);
            for (id, session) in live.iter() {
                if let Some(target_root) = only_root_id
                    && id != target_root
                    && session.root_session_id.as_deref() != Some(target_root)
                {
                    continue;
                }
                if let Some(root_id) = session.root_session_id.as_deref() {
                    worker_root_ids.insert(id.clone(), root_id.to_owned());
                }
                if session.status.is_busy() {
                    busy_session_ids.insert(id.clone());
                }
                if session.auto_title_in_flight {
                    title_in_flight_session_ids.insert(id.clone());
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
                            permission_mode: persisted_modes
                                .get(id)
                                .copied()
                                .unwrap_or(
                                    flowy_agent_core::PermissionMode::Auto,
                                ),
                            effective_permission_mode: effective_modes
                                .get(id)
                                .copied()
                                .unwrap_or(
                                    flowy_agent_core::PermissionMode::Auto,
                                ),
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
                        verified_passed: None,
                    },
                );
            }
        }
        phases.live_scan = live_started.elapsed().as_millis();

        // 3. Acquire `live_telemetry` once (bounded to currently in-flight turns,
        //    so keeping all entries avoids dropping scoped Workers absent from `live`).
        let mut live_reported_contexts: HashMap<String, ReportedContextUsage> =
            HashMap::new();
        let mut live_llm_calls_by_session: HashMap<
            String,
            BTreeMap<String, usize>,
        > = HashMap::new();
        let telemetry_started = Instant::now();
        {
            let telemetry = lock(&self.inner.state.live_telemetry);
            for (id, records) in telemetry.iter() {
                if let Some(usage) =
                    records.iter().rev().find_map(reported_context_from_record)
                {
                    live_reported_contexts.insert(id.clone(), usage);
                }
                let llm_counts = count_flowy_llm_calls_by_turn(records);
                if !llm_counts.is_empty() {
                    live_llm_calls_by_session.insert(id.clone(), llm_counts);
                }
            }
        }
        phases.live_telemetry = telemetry_started.elapsed().as_millis();

        // 4. Load delivery overrides outside all locks (used in both modes).
        let delivery_started = Instant::now();
        let delivery_store = crate::delivery::DeliveryStore::new(
            self.inner.state.root.join("delivery"),
        );
        let (overridden_artifact_hashes, override_index) =
            match delivery_store.overridden_hashes_and_index() {
                Ok((hashes, index)) => (hashes, Some(index)),
                Err(_) => (BTreeSet::new(), None),
            };
        phases.delivery = delivery_started.elapsed().as_millis();

        // Top-level ordering (pinned desc, updated_at desc) outside locks.
        let mut summaries: Vec<SessionSummary> = live_entries
            .values_mut()
            .filter_map(|entry| entry.summary.take())
            .collect();
        summaries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });

        // 5. Online path: never touch disk or `ArtifactStore::lock()` inside
        //    `engine.inner`, and keep single-session reads O(session deliverables).
        if let Some(engine) = engine {
            let engine_started = Instant::now();
            let verifier =
                lock(&self.inner.state.external_effect_verifier).clone();
            let all_receipts =
                AcceptanceQueue::new(self.inner.state.root.clone())
                    .all()
                    .unwrap_or_default();
            let receipts_by_owner = index_receipts_by_owner(&all_receipts);
            for entry in live_entries.values_mut() {
                if entry.role == SessionRole::Worker {
                    entry.verified_passed =
                        live_lines_verification_passed(&entry.raw_lines);
                }
            }

            let load_artifacts = |filter: Option<&BTreeSet<String>>| {
                self.inner.state.artifact_store.get().map_or_else(
                    || (BTreeSet::new(), None),
                    |store| match store.snapshot_committed_records_for(filter) {
                        Ok((ids, records)) => (ids, Some(records)),
                        Err(_) => (BTreeSet::new(), Some(HashMap::new())),
                    },
                )
            };

            let project_online =
                |records: &[SessionRecord],
                 known_ids: Option<&BTreeSet<&str>>,
                 active_ids: &HashSet<String>,
                 committed_ids: &BTreeSet<String>,
                 artifacts: Option<ArtifactLookup<'_>>| {
                    let record_by_id: HashMap<&str, &SessionRecord> =
                        records.iter().map(|r| (r.id.as_str(), r)).collect();
                    let mut children_by_root: HashMap<
                        &str,
                        Vec<&SessionRecord>,
                    > = HashMap::new();
                    for rec in records {
                        if rec.role == SessionRole::Worker
                            && let Some(root_id) =
                                rec.root_session_id.as_deref()
                            && only_root_id
                                .is_none_or(|target| target == root_id)
                        {
                            worker_root_ids
                                .entry(rec.id.clone())
                                .or_insert_with(|| root_id.to_owned());
                            children_by_root
                                .entry(root_id)
                                .or_default()
                                .push(rec);
                        }
                    }

                    let (session_contracts, work_contracts) =
                        compute_board_work_contracts_from_records(
                            records,
                            &record_by_id,
                            only_root_id,
                            visible_receipts,
                            artifacts,
                            committed_ids,
                        );

                    let attn_ctx = AttentionBatchContext {
                        records,
                        record_by_id: &record_by_id,
                        known_ids,
                        all_receipts: &all_receipts,
                        receipts_by_owner: &receipts_by_owner,
                        artifacts,
                        verifier: verifier.as_ref(),
                    };
                    let (session_attentions, dismissed_receipt_ids) =
                        split_active_attentions_and_dismissed_receipts(
                            collect_all_attentions_from_records(
                                &attn_ctx,
                                only_root_id,
                                |sid| {
                                    live_entries
                                        .get(sid)
                                        .map(LiveBoardEntry::as_attn_view)
                                },
                            ),
                        );

                    // Union live `RunFence` active IDs with RAM-only busy live
                    // statuses (`boot.rs` resets any crash-stale busy status to
                    // `Stopped`) so a turn never briefly drops out of
                    // `active_turn_ids` between `RunFence` release and
                    // `try_claim_auto_title` while `DeferredTerminalGuard` holds.
                    let merged_active_ids: HashSet<String> = active_ids
                        .iter()
                        .chain(busy_session_ids.iter())
                        .cloned()
                        .collect();
                    let assembled = assemble_session_inputs(
                        summaries,
                        &mut live_entries,
                        &live_reported_contexts,
                        (&record_by_id, artifacts),
                        &children_by_root,
                        TurnUsageRuntimeContext {
                            active_session_ids: Some(&merged_active_ids),
                            title_in_flight_session_ids: Some(
                                &title_in_flight_session_ids,
                            ),
                            live_llm_calls_by_session: Some(
                                &live_llm_calls_by_session,
                            ),
                        },
                        |sid, role, live| {
                            if role != SessionRole::Router {
                                return Vec::new();
                            }
                            children_by_root.get(sid).map_or_else(
                                Vec::new,
                                |children| {
                                    build_child_works_from_records(
                                        (
                                            sid,
                                            record_by_id.get(sid).map_or(
                                                &[][..],
                                                |r| {
                                                    r.question_results
                                                        .as_slice()
                                                },
                                            ),
                                        ),
                                        children,
                                        &receipts_by_owner,
                                        artifacts,
                                        override_index.as_ref(),
                                        active_ids,
                                        |wid| {
                                            live.get(wid).map(
                                                LiveBoardEntry::as_child_view,
                                            )
                                        },
                                    )
                                },
                            )
                        },
                    );

                    BoardSnapshotInputs {
                        active_session_id: active_session_id.clone(),
                        engine_ready: true,
                        sessions: assembled.sessions,
                        session_attentions,
                        busy_session_ids,
                        worker_root_ids,
                        overridden_artifact_hashes,
                        session_contracts,
                        work_contracts,
                        dismissed_receipt_ids,
                        worker_lines: assembled.worker_lines,
                        worker_reported_contexts: assembled
                            .worker_reported_contexts,
                    }
                };

            let snapshot = if let Some(target_root) = only_root_id {
                let (in_scope_records, known_session_ids, active_ids) = engine
                    .with_sessions_snapshot(|records, active_ids| {
                        let known: BTreeSet<String> =
                            records.iter().map(|r| r.id.clone()).collect();
                        let in_scope: Vec<SessionRecord> = records
                            .iter()
                            .filter(|rec| {
                                rec.id == target_root
                                    || rec.root_session_id.as_deref()
                                        == Some(target_root)
                                    || visible_receipts.iter().any(|(r, _)| {
                                        (r.router_session_id.as_deref()
                                            == Some(target_root)
                                            || r.session_hint.as_deref()
                                                == Some(target_root))
                                            && (r.target_session_id.as_deref()
                                                == Some(rec.id.as_str())
                                                || r.submission_id
                                                    .as_deref()
                                                    .is_some_and(|sub| {
                                                        rec.submission_outcomes
                                                            .contains_key(sub)
                                                            || rec
                                                                .submission_revisions
                                                                .contains_key(
                                                                    sub,
                                                                )
                                                            || rec
                                                                .delivery_commits
                                                                .iter()
                                                                .any(|c| {
                                                                    c.submission_id
                                                                        == sub
                                                                })
                                                    }))
                                    })
                            })
                            .cloned()
                            .collect();
                        (in_scope, known, active_ids.clone())
                    });
                let needed_ids: BTreeSet<String> = in_scope_records
                    .iter()
                    .flat_map(|rec| &rec.delivery_commits)
                    .flat_map(|commit| commit.artifact_ids.iter().cloned())
                    .collect();
                let (committed_ids, artifact_snapshot) =
                    load_artifacts(Some(&needed_ids));
                let artifacts =
                    artifact_snapshot.as_ref().map(ArtifactLookup::Snapshot);
                let known_refs: BTreeSet<&str> =
                    known_session_ids.iter().map(String::as_str).collect();
                project_online(
                    &in_scope_records,
                    Some(&known_refs),
                    &active_ids,
                    &committed_ids,
                    artifacts,
                )
            } else {
                let (committed_ids, artifact_snapshot) = load_artifacts(None);
                let artifacts =
                    artifact_snapshot.as_ref().map(ArtifactLookup::Snapshot);
                engine.with_sessions_snapshot(|records, active_ids| {
                    project_online(
                        records,
                        None,
                        active_ids,
                        &committed_ids,
                        artifacts,
                    )
                })
            };
            phases.engine_project = engine_started.elapsed().as_millis();
            let duration_ms = started.elapsed().as_millis();
            log_board_snapshot_collect(
                scope,
                true,
                snapshot_reason,
                &snapshot,
                duration_ms,
                phases,
            );
            return snapshot;
        }

        // Engine not yet initialized: reuse the exact same session assembler.
        let offline_assemble_started = Instant::now();
        let assembled = assemble_session_inputs(
            summaries,
            &mut live_entries,
            &live_reported_contexts,
            (&HashMap::new(), None),
            &HashMap::new(),
            TurnUsageRuntimeContext::default(),
            |_, _, _| Vec::new(),
        );
        phases.engine_project = offline_assemble_started.elapsed().as_millis();

        let snapshot = BoardSnapshotInputs {
            active_session_id,
            engine_ready: false,
            sessions: assembled.sessions,
            session_attentions: HashMap::new(),
            busy_session_ids,
            worker_root_ids,
            overridden_artifact_hashes,
            session_contracts: HashMap::new(),
            work_contracts: build_offline_work_contracts(
                visible_receipts,
                only_root_id,
            ),
            dismissed_receipt_ids: HashSet::new(),
            worker_lines: assembled.worker_lines,
            worker_reported_contexts: assembled.worker_reported_contexts,
        };
        let duration_ms = started.elapsed().as_millis();
        log_board_snapshot_collect(
            scope,
            false,
            snapshot_reason,
            &snapshot,
            duration_ms,
            phases,
        );
        snapshot
    }

    /// Collects a single-pass read-only snapshot for the Work Inspector,
    /// replacing 9 fine-grained getter calls with at most one acquisition per
    /// underlying mutex.
    #[must_use]
    pub fn session_inspector_snapshot(
        &self,
        session_id: &str,
        include_siblings: bool,
    ) -> SessionInspectorSnapshot {
        self.collect_inspector_snapshot(session_id, include_siblings, None)
    }

    /// Capture the pending rows under the same live lock as the settled prefix.
    /// Keep them out of verification, attention and sibling projections.
    #[must_use]
    pub fn session_inspector_snapshot_with_tail(
        &self,
        session_id: &str,
        include_siblings: bool,
    ) -> (SessionInspectorSnapshot, Vec<ChatLine>, Option<usize>) {
        let mut tail = WorkStageTail::default();
        let snapshot = self.collect_inspector_snapshot(
            session_id,
            include_siblings,
            Some(&mut tail),
        );
        (snapshot, tail.lines, tail.streaming_row)
    }

    #[must_use]
    pub fn work_stage_snapshot(&self, work_id: &str) -> WorkStageSnapshot {
        let (mut snapshot, pending, streaming_row) =
            self.session_inspector_snapshot_with_tail(work_id, false);
        snapshot.lines.extend(pending);
        WorkStageSnapshot {
            lines: snapshot.lines,
            streaming_row,
            turn_status: snapshot.turn_status,
            session_all_attentions: snapshot.session_all_attentions,
        }
    }

    fn collect_inspector_snapshot(
        &self,
        session_id: &str,
        include_siblings: bool,
        work_tail: Option<&mut WorkStageTail>,
    ) -> SessionInspectorSnapshot {
        let started = Instant::now();
        let engine = lock(&self.inner.engine).clone();

        // 1. Acquire `live` once to resolve target + root + sibling live views.
        let mut live_entries: HashMap<String, LiveBoardEntry> = HashMap::new();
        let (live_root_id, live_role, is_running, turn_status) = {
            let live = lock(&self.inner.state.live);
            let target = live.get(session_id);
            if let (Some(session), Some(tail)) = (target, work_tail)
                && session.role == SessionRole::Worker
            {
                session.projection.append_pending_lines(&mut tail.lines);
                tail.streaming_row = session.projection.streaming_row();
            }
            let role = target.map_or(SessionRole::Standard, |s| s.role);
            let root_id = target
                .and_then(|s| s.root_session_id.clone())
                .unwrap_or_else(|| session_id.to_owned());
            let running = target.is_some_and(|s| s.status.is_busy());
            let status = target.map_or(TurnStatus::Idle, |s| s.status.clone());
            for (id, session) in live.iter() {
                if id == session_id
                    || id == &root_id
                    || session.root_session_id.as_deref()
                        == Some(root_id.as_str())
                {
                    live_entries.insert(
                        id.clone(),
                        LiveBoardEntry {
                            summary: None,
                            raw_lines: session.projection.lines.clone(),
                            role: session.role,
                            status: session.status.clone(),
                            heartbeat: session.heartbeat.clone(),
                            title: session.title.clone(),
                            updated_at: session.updated_at,
                            verified_passed: None,
                        },
                    );
                }
            }
            drop(live);
            (root_id, role, running, status)
        };

        let Some(engine) = engine else {
            let lines = live_entries
                .remove(session_id)
                .map_or_else(Vec::new, |entry| entry.raw_lines);
            let duration_ms = started.elapsed().as_millis();
            tracing::debug!(
                target: "flowy_agent::snapshot",
                scope = "inspector",
                online = false,
                session_id,
                root_session_id = %live_root_id,
                lines = lines.len(),
                duration_ms,
                "collected offline session inspector snapshot"
            );
            return SessionInspectorSnapshot {
                session_id: session_id.to_owned(),
                root_session_id: live_root_id,
                role: live_role,
                is_running,
                has_pending_cards: false,
                sibling_works: Vec::new(),
                session_all_attentions: Vec::new(),
                lines,
                turn_status,
                work_status: None,
            };
        };

        // 2. Preload external inputs outside `Engine`.
        let verifier = lock(&self.inner.state.external_effect_verifier).clone();
        let all_receipts = AcceptanceQueue::new(self.inner.state.root.clone())
            .all()
            .unwrap_or_default();
        let receipts_by_owner = index_receipts_by_owner(&all_receipts);
        let delivery_store = crate::delivery::DeliveryStore::new(
            self.inner.state.root.join("delivery"),
        );
        let override_index = delivery_store
            .overridden_hashes_and_index()
            .ok()
            .map(|(_, index)| index);
        for entry in live_entries.values_mut() {
            if entry.role == SessionRole::Worker {
                entry.verified_passed =
                    live_lines_verification_passed(&entry.raw_lines);
            }
        }

        // 3. Acquire `Engine` once to clone only the scoped root + children.
        let (in_scope_records, known_session_ids, active_ids, root_session_id) =
            engine.with_sessions_snapshot(|records, active_ids| {
                let target_rec = records.iter().find(|r| r.id == session_id);
                let resolved_root = target_rec
                    .and_then(|r| r.root_session_id.clone())
                    .unwrap_or_else(|| live_root_id.clone());
                let known: BTreeSet<String> =
                    records.iter().map(|r| r.id.clone()).collect();
                let in_scope: Vec<SessionRecord> = records
                    .iter()
                    .filter(|r| {
                        r.id == session_id
                            || r.id == resolved_root
                            || r.root_session_id.as_deref()
                                == Some(resolved_root.as_str())
                    })
                    .cloned()
                    .collect();
                (in_scope, known, active_ids.clone(), resolved_root)
            });

        let needed_ids: BTreeSet<String> = in_scope_records
            .iter()
            .flat_map(|rec| &rec.delivery_commits)
            .flat_map(|commit| commit.artifact_ids.iter().cloned())
            .collect();
        let (committed_ids, artifact_snapshot) =
            self.inner.state.artifact_store.get().map_or_else(
                || (BTreeSet::new(), None),
                |store| match store
                    .snapshot_committed_records_for(Some(&needed_ids))
                {
                    Ok((ids, records)) => (ids, Some(records)),
                    Err(_) => (BTreeSet::new(), Some(HashMap::new())),
                },
            );
        let artifacts =
            artifact_snapshot.as_ref().map(ArtifactLookup::Snapshot);

        let record_by_id: HashMap<&str, &SessionRecord> = in_scope_records
            .iter()
            .map(|r| (r.id.as_str(), r))
            .collect();
        let target_rec = record_by_id.get(session_id).copied();
        let role = target_rec.map_or(live_role, |r| r.role);
        let root_role = record_by_id
            .get(root_session_id.as_str())
            .map(|r| r.role)
            .or_else(|| live_entries.get(&root_session_id).map(|e| e.role))
            .unwrap_or(SessionRole::Standard);
        let children: Vec<&SessionRecord> = in_scope_records
            .iter()
            .filter(|r| {
                r.role == SessionRole::Worker
                    && r.root_session_id.as_deref()
                        == Some(root_session_id.as_str())
            })
            .collect();

        let has_pending_cards = target_rec.is_some_and(|rec| {
            !rec.pending_cards.is_empty()
                || (role == SessionRole::Router
                    && children.iter().any(|c| !c.pending_cards.is_empty()))
        });

        let sibling_works = if include_siblings
            && root_role == SessionRole::Router
        {
            build_child_works_from_records(
                (
                    &root_session_id,
                    record_by_id
                        .get(root_session_id.as_str())
                        .map_or(&[][..], |r| r.question_results.as_slice()),
                ),
                &children,
                &receipts_by_owner,
                artifacts,
                override_index.as_ref(),
                &active_ids,
                |wid| live_entries.get(wid).map(LiveBoardEntry::as_child_view),
            )
        } else {
            Vec::new()
        };

        let known_refs: BTreeSet<&str> =
            known_session_ids.iter().map(String::as_str).collect();
        let attn_ctx = AttentionBatchContext {
            records: &in_scope_records,
            record_by_id: &record_by_id,
            known_ids: Some(&known_refs),
            all_receipts: &all_receipts,
            receipts_by_owner: &receipts_by_owner,
            artifacts,
            verifier: verifier.as_ref(),
        };
        let mut session_all_attentions = collect_all_attentions_from_records(
            &attn_ctx,
            Some(&root_session_id),
            |sid| live_entries.get(sid).map(LiveBoardEntry::as_attn_view),
        )
        .remove(&root_session_id)
        .unwrap_or_default();
        if role == SessionRole::Worker {
            session_all_attentions
                .retain(|(item, _)| item.owner_session_id == session_id);
        }

        let (mut session_contracts, _) =
            compute_board_work_contracts_from_records(
                &in_scope_records,
                &record_by_id,
                Some(&root_session_id),
                &[],
                artifacts,
                &committed_ids,
            );
        let work_status = session_contracts.remove(session_id);

        let mut lines = live_entries
            .remove(session_id)
            .map_or_else(Vec::new, |entry| entry.raw_lines);
        if role == SessionRole::Router
            && let Some(rec) = target_rec
        {
            append_projected_question_results_for_record(
                rec,
                &mut lines,
                artifacts,
                |id| record_by_id.get(id).copied(),
            );
            append_pending_router_followups_for_record(rec, &mut lines);
        }

        let duration_ms = started.elapsed().as_millis();
        if duration_ms >= SLOW_SNAPSHOT_WARN_MS {
            tracing::warn!(
                target: "flowy_agent::snapshot",
                scope = "inspector",
                online = true,
                session_id,
                root_session_id = %root_session_id,
                siblings = sibling_works.len(),
                attentions = session_all_attentions.len(),
                lines = lines.len(),
                duration_ms,
                "slow session inspector snapshot collection"
            );
        } else {
            tracing::debug!(
                target: "flowy_agent::snapshot",
                scope = "inspector",
                online = true,
                session_id,
                root_session_id = %root_session_id,
                siblings = sibling_works.len(),
                attentions = session_all_attentions.len(),
                lines = lines.len(),
                duration_ms,
                "collected session inspector snapshot"
            );
        }

        SessionInspectorSnapshot {
            session_id: session_id.to_owned(),
            root_session_id,
            role,
            is_running,
            has_pending_cards,
            sibling_works,
            session_all_attentions,
            lines,
            turn_status,
            work_status,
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
                is_sidecar: false,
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
                    last_route_key: None,
                    matter_id: None,
                    created_in_service_epoch: None,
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
                    is_sidecar: false,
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
                        last_route_key: None,
                        matter_id: None,
                        created_in_service_epoch: None,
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
            batched_locks <= 6,
            "batched board_snapshot_inputs must acquire <= 6 HostState locks (1 per mutex: engine, active, live, live_telemetry, external_effect_verifier, session_permissions), got {batched_locks}"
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

        assert_eq!(batched.active_session_id, handle.active_session_id());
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
            assert_eq!(entry.role, handle.session_role(&legacy_summary.id));
            assert_eq!(
                entry.own_pending_cards,
                handle.session_pending_cards(&legacy_summary.id)
            );
            assert_eq!(entry.summary.title, legacy_summary.title);
            assert_eq!(entry.summary.pinned, legacy_summary.pinned);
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
            if handle.session_role(&legacy_summary.id) == SessionRole::Router {
                let legacy_children = handle.child_works(&legacy_summary.id);
                assert_eq!(entry.child_works, legacy_children);
                for worker in &entry.child_works {
                    assert_eq!(
                        batched
                            .worker_root_ids
                            .get(&worker.work_id)
                            .map(String::as_str),
                        Some(legacy_summary.id.as_str())
                    );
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
            } else {
                assert_eq!(entry.child_works, Vec::new());
            }
        }
        let legacy_locks = thread_lock_count();
        assert!(
            legacy_locks > 300,
            "legacy N+1 board reads should exceed 300 locks on 50 sessions + 10 workers, got {legacy_locks}"
        );

        // Single-session scoped snapshot matches full snapshot for one Router
        // and still captures `live_telemetry` even if a child Worker is absent
        // from `live`.
        let target_router = &router_ids[0];
        let target_worker = "worker-000";
        lock(&handle.inner.state.live).remove(target_worker);
        lock(&handle.inner.state.live_telemetry).insert(
            target_worker.to_owned(),
            vec![InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status: InvocationTelemetryStatus::Ok,
                turn_index: 1,
                turn_id: Some("wturn-live".to_owned()),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 1_765_000_999_000,
                duration_ms: Some(50),
                ttft_ms: Some(20),
                model_id: Some("deepseek-v4".to_owned()),
                provider: Some("flowy".to_owned()),
                request_id: None,
                http_status: Some(200),
                error_code: None,
                stop_reason: Some("stop".to_owned()),
                input_tokens: Some(9_999),
                output_tokens: Some(123),
                cache_read_tokens: None,
                cache_write_tokens: None,
                is_sidecar: false,
            }],
        );
        reset_thread_lock_count();
        let single = handle.session_board_snapshot_inputs(target_router, &[]);
        let single_locks = thread_lock_count();
        assert!(
            single_locks <= 6,
            "single-session board inputs must acquire <= 6 locks including session permissions, got {single_locks}"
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
        assert_eq!(
            single_router.latest_reported_context,
            full_router.latest_reported_context
        );
        assert_eq!(
            single
                .worker_reported_contexts
                .get(target_worker)
                .map(|usage| usage.total_input_tokens),
            Some(9_999),
            "scoped snapshot must retain in-flight live_telemetry for Workers absent from live"
        );

        // Hostile / unknown root ID returns empty sessions cleanly.
        let missing =
            handle.session_board_snapshot_inputs("nonexistent-session", &[]);
        assert!(missing.sessions.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn single_session_board_snapshot_avoids_unrelated_artifact_reads_and_parses_markers_once()
     {
        use flowy_agent_core::{DeliveryCommit, DeliveryCommitter};

        use crate::artifact_store::{
            PrepareArtifact, reset_thread_io_counts, thread_io_counts,
        };

        let root = temp_dir("scoped-artifacts");
        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");
        let store = handle
            .inner
            .state
            .artifact_store
            .get()
            .expect("artifact store initialized");

        let workspace = root.join("workspace");
        let outputs = workspace.join("outputs");
        std::fs::create_dir_all(&outputs).expect("create outputs dir");

        let publish =
            |session_id: &str, submission_id: &str, files: &[(&str, &str)]| {
                let mut artifact_ids = Vec::with_capacity(files.len());
                for (ix, (name, body)) in files.iter().enumerate() {
                    std::fs::write(outputs.join(name), body.as_bytes())
                        .expect("write fixture file");
                    let rel = format!("outputs/{name}");
                    let receipt = store
                        .prepare(PrepareArtifact {
                            source_root: workspace.clone(),
                            relative_path: rel.clone(),
                            source_relative_path: rel,
                            conversation_import: false,
                            session_id: session_id.to_owned(),
                            submission_id: submission_id.to_owned(),
                            tool_call_id: format!("call-{submission_id}-{ix}"),
                            delivery_key: format!("key-{submission_id}-{ix}"),
                            display_name: Some((*name).to_owned()),
                            origin: SessionOrigin::Home,
                        })
                        .expect("prepare artifact");
                    artifact_ids.push(receipt.artifact_id);
                }
                let commit = DeliveryCommit {
                    session_id: session_id.to_owned(),
                    submission_id: submission_id.to_owned(),
                    artifact_ids,
                    completed_successfully: true,
                    origin: SessionOrigin::Home,
                    origin_title_snapshot: "Fixture".to_owned(),
                    dependency: None,
                    committed_at_ms: 1_765_000_000_100,
                };
                handle
                    .inner
                    .runtime
                    .block_on(store.commit(&commit))
                    .expect("commit delivery");
                commit
            };

        // Unrelated session with 5 committed artifacts under 1 delivery marker.
        let unrelated_commit = publish(
            "sess-unrelated",
            "sub-unrelated",
            &[
                ("u0.md", "# u0\n"),
                ("u1.md", "# u1\n"),
                ("u2.md", "# u2\n"),
                ("u3.md", "# u3\n"),
                ("u4.md", "# u4\n"),
            ],
        );
        // Target Router + child Worker with 1 committed artifact under 1 marker.
        let target_commit = publish(
            "worker-with-art",
            "sub-target",
            &[("deliverable.md", "# target deliverable\n")],
        );
        let target_artifact_id = target_commit.artifact_ids[0].clone();

        let insert_live =
            |id: &str, role: SessionRole, root_session_id: Option<&str>| {
                lock(&handle.inner.state.live).insert(
                    id.to_owned(),
                    LiveSessionState {
                        projection: ChatProjection::default(),
                        title: id.to_owned(),
                        titled: true,
                        pinned: false,
                        archived: false,
                        auto_title_pending: false,
                        auto_title_in_flight: false,
                        auto_title_attempts: 0,
                        title_signal: flowy_agent_core::types::CancelToken::new(
                        ),
                        status: TurnStatus::Idle,
                        updated_at: 1_765_000_000_200,
                        turn_started_at: None,
                        workspace: None,
                        origin: SessionOrigin::Home,
                        session_workspace: None,
                        heartbeat: None,
                        role,
                        root_session_id: root_session_id.map(str::to_owned),
                        access_mode: WorkAccessMode::ReadWrite,
                        active_turn_is_internal: false,
                        active_turn_prev_status: None,
                        card_receipts: std::collections::BTreeMap::new(),
                        active_dispatch_receipt_id: None,
                        last_route_key: None,
                        matter_id: None,
                        created_in_service_epoch: None,
                    },
                );
            };

        let mut unrelated_rec = SessionRecord {
            id: "sess-unrelated".to_owned(),
            title: "Unrelated".to_owned(),
            updated_at: 1_765_000_000_100,
            role: SessionRole::Standard,
            origin: SessionOrigin::Home,
            ..SessionRecord::default()
        };
        unrelated_rec.delivery_commits.push(unrelated_commit);
        engine
            .insert_session(unrelated_rec)
            .expect("insert unrelated");
        insert_live("sess-unrelated", SessionRole::Standard, None);

        let router_clean = SessionRecord {
            id: "router-clean".to_owned(),
            title: "Clean Router".to_owned(),
            updated_at: 1_765_000_000_200,
            role: SessionRole::Router,
            origin: SessionOrigin::Home,
            ..SessionRecord::default()
        };
        engine.insert_session(router_clean).expect("insert clean");
        insert_live("router-clean", SessionRole::Router, None);

        let router_with_art = SessionRecord {
            id: "router-with-art".to_owned(),
            title: "Target Router".to_owned(),
            updated_at: 1_765_000_000_300,
            role: SessionRole::Router,
            origin: SessionOrigin::Home,
            ..SessionRecord::default()
        };
        engine
            .insert_session(router_with_art)
            .expect("insert target router");
        insert_live("router-with-art", SessionRole::Router, None);

        let mut worker_with_art = SessionRecord {
            id: "worker-with-art".to_owned(),
            title: "Target Worker".to_owned(),
            updated_at: 1_765_000_000_350,
            role: SessionRole::Worker,
            origin: SessionOrigin::Home,
            root_session_id: Some("router-with-art".to_owned()),
            access_mode: WorkAccessMode::ReadOnly,
            ..SessionRecord::default()
        };
        worker_with_art.delivery_commits.push(target_commit);
        engine
            .insert_session(worker_with_art)
            .expect("insert target worker");
        insert_live(
            "worker-with-art",
            SessionRole::Worker,
            Some("router-with-art"),
        );

        // 1. Direct empty filter must touch 0 manifests and 0 delivery markers.
        reset_thread_io_counts();
        let (empty_ids, empty_records) = store
            .snapshot_committed_records_for(Some(&BTreeSet::new()))
            .expect("empty filter succeeds");
        assert_eq!(empty_ids, BTreeSet::new());
        assert_eq!(empty_records.len(), 0);
        assert_eq!(
            thread_io_counts(),
            (0, 0),
            "empty filter must perform 0 manifest reads and 0 delivery marker reads"
        );

        // 2. Deliverable-free single-session snapshot reads 0 manifests & 0 markers.
        reset_thread_io_counts();
        let clean = handle.session_board_snapshot_inputs("router-clean", &[]);
        assert_eq!(clean.sessions.len(), 1);
        assert_eq!(
            thread_io_counts(),
            (0, 0),
            "deliverable-free single-session snapshot must read 0 unrelated manifests/markers"
        );

        // 3. Single-session snapshot with 1 deliverable reads ONLY that 1 manifest + 1 marker.
        reset_thread_io_counts();
        let scoped =
            handle.session_board_snapshot_inputs("router-with-art", &[]);
        assert_eq!(
            thread_io_counts(),
            (1, 1),
            "single-session snapshot with 1 deliverable must read only 1 manifest and 1 marker (never the 5 unrelated)"
        );

        // 4. Full-board snapshot reads all 6 manifests and parses each of the 2 markers ONCE (not 2 + 6 = 8).
        reset_thread_io_counts();
        let full = handle.board_snapshot_inputs(&[]);
        assert_eq!(
            thread_io_counts(),
            (6, 2),
            "full-board snapshot must parse each delivery marker once (2 markers for 6 artifacts)"
        );

        // 5. Parity check: scoped deliverable resolution matches full-board snapshot.
        let scoped_status = scoped
            .session_contracts
            .get("worker-with-art")
            .expect("worker contract in scoped snapshot");
        let full_status = full
            .session_contracts
            .get("worker-with-art")
            .expect("worker contract in full snapshot");
        assert_eq!(
            scoped_status.delivered_artifact_ids,
            vec![target_artifact_id.clone()]
        );
        assert_eq!(
            scoped_status.delivered_artifact_ids,
            full_status.delivered_artifact_ids
        );
        let full_router = full
            .sessions
            .iter()
            .find(|s| s.summary.id == "router-with-art")
            .expect("target router in full snapshot");
        assert_eq!(scoped.sessions[0].child_works, full_router.child_works);
        assert_eq!(
            scoped.sessions[0].child_works[0].delivered_artifact_ids,
            vec![target_artifact_id]
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn turn_usage_runtime_context_keeps_t1_active_during_title_claim_binds_route_and_emits_sessions_on_drop()
     {
        use flowy_agent_core::types::{
            CancelToken, ContentBlock, Message, MessageSource, Role,
        };
        use flowy_agent_core::{
            InvocationTelemetryKind, InvocationTelemetryRecord,
            InvocationTelemetryStatus,
        };

        use crate::AgentUpdate;
        use crate::handle::observer::{
            title_model_route, try_claim_auto_title,
        };

        let root = temp_dir("turn-usage-title");
        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let engine = lock(&handle.inner.engine).clone().expect("online engine");
        let sid = "router-title-t1".to_owned();
        let t1 = "01a24e41-0000-7000-8000-000000000001".to_owned();
        let t2 = "01a24e42-0000-7000-8000-000000000002".to_owned();

        let rec = SessionRecord {
            id: sid.clone(),
            role: SessionRole::Router,
            updated_at: 2_000,
            messages: vec![
                Message {
                    id: "u1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("first")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(t1.clone()),
                    submission: None,
                },
                Message {
                    id: "u2".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("second")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(t2.clone()),
                    submission: None,
                },
            ],
            ..SessionRecord::default()
        };
        engine.insert_session(rec).expect("insert session");
        lock(&handle.inner.state.live).insert(
            sid.clone(),
            LiveSessionState {
                projection: ChatProjection::default(),
                title: "Pending".into(),
                titled: false,
                pinned: false,
                archived: false,
                auto_title_pending: true,
                auto_title_in_flight: false,
                auto_title_attempts: 0,
                title_signal: CancelToken::new(),
                status: TurnStatus::Idle,
                updated_at: 2_000,
                turn_started_at: None,
                workspace: None,
                origin: flowy_agent_core::SessionOrigin::Home,
                session_workspace: None,
                heartbeat: None,
                role: SessionRole::Router,
                root_session_id: None,
                access_mode: flowy_agent_core::WorkAccessMode::ReadOnly,
                active_turn_is_internal: false,
                active_turn_prev_status: None,
                card_receipts: std::collections::BTreeMap::new(),
                active_dispatch_receipt_id: None,
                last_route_key: None,
                matter_id: None,
                created_in_service_epoch: None,
            },
        );
        lock(&handle.inner.state.live_telemetry).insert(
            sid.clone(),
            vec![InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status: InvocationTelemetryStatus::Ok,
                turn_index: 2,
                turn_id: Some(t2.clone()),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 2_001,
                duration_ms: Some(15),
                ttft_ms: Some(5),
                model_id: Some("qwen3.8-flash".into()),
                provider: Some("flowy".into()),
                request_id: None,
                http_status: Some(200),
                error_code: None,
                stop_reason: None,
                input_tokens: Some(10),
                output_tokens: Some(5),
                cache_read_tokens: None,
                cache_write_tokens: None,
                is_sidecar: false,
            }],
        );

        let route = title_model_route(&engine, &sid, &LlmConfig::default());
        assert_eq!(route.session_id.as_deref(), Some(sid.as_str()));
        assert_eq!(
            route.turn_id.as_deref(),
            Some(t1.as_str()),
            "sidecar generate_title route must bind to T#1"
        );

        let signal = CancelToken::new();
        let claim = try_claim_auto_title(&handle.inner.state, &sid, &signal)
            .expect("eligible session claims auto_title_in_flight");
        assert!(
            try_claim_auto_title(&handle.inner.state, &sid, &signal).is_none()
        );

        let snap = handle.session_board_snapshot_inputs(&sid, &[]);
        let idx = &snap.sessions[0].turn_usage_index;
        assert!(
            idx.is_turn_active(&t1),
            "T#1 must remain active while AutoTitleClaimGuard is held"
        );
        assert_eq!(idx.observed_calls_for_turn(&t2), 1);
        assert_eq!(handle.session_turn_usage_index(&sid), *idx);

        let _ = handle.drain_updates();
        drop(claim);

        assert!(
            !lock(&handle.inner.state.live)
                .get(&sid)
                .expect("live session")
                .auto_title_in_flight,
            "dropping AutoTitleClaimGuard must clear auto_title_in_flight"
        );
        let updates = handle.drain_updates();
        assert!(
            updates.iter().any(|u| matches!(u, AgentUpdate::Sessions)),
            "dropping AutoTitleClaimGuard on failure/cancel must emit AgentUpdate::Sessions"
        );
        let after_idx = handle.session_turn_usage_index(&sid);
        assert!(
            !after_idx.is_turn_active(&t1),
            "T#1 must exit active_turn_ids once title guard drops"
        );

        // Simulate `DeferredTerminalGuard` window: `RunFence` already released
        // (`active_ids` empty) while in-memory `live.status` is still `Running`
        // before `try_claim_auto_title` -> latest turn (`t2`) remains active.
        lock(&handle.inner.state.live)
            .get_mut(&sid)
            .expect("live session")
            .status = TurnStatus::Running;
        let deferred_snap = handle.session_board_snapshot_inputs(&sid, &[]);
        assert!(
            deferred_snap.sessions[0]
                .turn_usage_index
                .is_turn_active(&t2),
            "in-memory busy live status must keep turn active across RunFence -> title handoff"
        );
        assert!(handle.session_turn_usage_index(&sid).is_turn_active(&t2));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn session_inspector_snapshot_matches_legacy_getters_with_bounded_locks() {
        let root = temp_dir("inspector-snapshot");
        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let engine = lock(&handle.inner.engine).clone().expect("online engine");

        let router_id = "router-insp".to_owned();
        let worker_a = "worker-insp-a".to_owned();
        let worker_b = "worker-insp-b".to_owned();

        engine
            .insert_session(SessionRecord {
                id: router_id.clone(),
                title: "Router Inspector".to_owned(),
                updated_at: 1_765_000_000_100,
                role: SessionRole::Router,
                origin: SessionOrigin::Home,
                ..SessionRecord::default()
            })
            .expect("insert router");
        for (wid, title, ts) in [
            (&worker_a, "Worker A", 1_765_000_000_200_u64),
            (&worker_b, "Worker B", 1_765_000_000_300_u64),
        ] {
            engine
                .insert_session(SessionRecord {
                    id: wid.clone(),
                    title: title.to_owned(),
                    updated_at: ts,
                    role: SessionRole::Worker,
                    root_session_id: Some(router_id.clone()),
                    access_mode: WorkAccessMode::ReadOnly,
                    origin: SessionOrigin::Home,
                    ..SessionRecord::default()
                })
                .expect("insert worker");
        }

        let insert_live = |id: &str,
                           role: SessionRole,
                           root_sid: Option<&str>,
                           status: TurnStatus,
                           text: &str| {
            let mut proj = ChatProjection::default();
            proj.lines.push(ChatLine::Assistant {
                text: text.to_owned(),
                message_id: Some(format!("m-{id}")),
            });
            lock(&handle.inner.state.live).insert(
                id.to_owned(),
                LiveSessionState {
                    projection: proj,
                    title: id.to_owned(),
                    titled: true,
                    pinned: false,
                    archived: false,
                    auto_title_pending: false,
                    auto_title_in_flight: false,
                    auto_title_attempts: 0,
                    title_signal: flowy_agent_core::types::CancelToken::new(),
                    status,
                    updated_at: 1_765_000_000_300,
                    turn_started_at: None,
                    workspace: None,
                    origin: SessionOrigin::Home,
                    session_workspace: None,
                    heartbeat: None,
                    role,
                    root_session_id: root_sid.map(str::to_owned),
                    access_mode: WorkAccessMode::ReadOnly,
                    active_turn_is_internal: false,
                    active_turn_prev_status: None,
                    card_receipts: std::collections::BTreeMap::new(),
                    active_dispatch_receipt_id: None,
                    last_route_key: None,
                    matter_id: None,
                    created_in_service_epoch: None,
                },
            );
        };
        insert_live(
            &router_id,
            SessionRole::Router,
            None,
            TurnStatus::Idle,
            "Router line",
        );
        insert_live(
            &worker_a,
            SessionRole::Worker,
            Some(&router_id),
            TurnStatus::Running,
            "Worker A line",
        );
        insert_live(
            &worker_b,
            SessionRole::Worker,
            Some(&router_id),
            TurnStatus::Completed,
            "Worker B line",
        );

        reset_thread_lock_count();
        let snap = handle.session_inspector_snapshot(&worker_a, true);
        let locks = thread_lock_count();
        assert!(
            locks <= 4,
            "session_inspector_snapshot must acquire <= 4 HostState locks, got {locks}"
        );
        assert_eq!(snap.session_id, worker_a);
        assert_eq!(snap.root_session_id, handle.root_session_id(&worker_a));
        assert_eq!(snap.role, handle.session_role(&worker_a));
        assert_eq!(
            snap.is_running,
            handle.busy_session_ids().iter().any(|s| s == &worker_a)
        );
        assert_eq!(
            snap.has_pending_cards,
            handle.session_has_pending_cards(&worker_a)
        );
        assert_eq!(snap.sibling_works, handle.child_works(&router_id));
        assert_eq!(
            snap.session_all_attentions,
            handle.session_all_attention_items(&worker_a)
        );
        assert_eq!(snap.lines, handle.session_lines(&worker_a));
        assert_eq!(snap.turn_status, handle.session_status(&worker_a));
        assert_eq!(snap.work_status, handle.session_work_status(&worker_a));

        {
            let mut live = lock(&handle.inner.state.live);
            let projection =
                &mut live.get_mut(&worker_a).expect("Worker A").projection;
            projection.apply_reasoning("thinking");
            projection.apply_text("**hel");
            live.get_mut(&worker_b)
                .expect("Worker B")
                .projection
                .apply_text("other");
        }
        reset_thread_lock_count();
        let stage = handle.work_stage_snapshot(&worker_a);
        assert!(thread_lock_count() <= 4);
        reset_thread_lock_count();
        let (inspected, pending, streaming) =
            handle.session_inspector_snapshot_with_tail(&worker_a, true);
        assert_eq!(inspected.root_session_id, router_id);
        assert_eq!(streaming, stage.streaming_row);
        assert_eq!(inspected.lines.len() + pending.len(), stage.lines.len());
        assert!(
            matches!(pending.last(), Some(ChatLine::Assistant { text, .. }) if text == "**hel")
        );
        assert!(thread_lock_count() <= 4);
        assert_eq!(stage.streaming_row, Some(2));
        assert!(
            matches!(&stage.lines[2], ChatLine::Assistant { text, .. } if text == "**hel")
        );
        assert_eq!(
            handle.session_inspector_snapshot(&worker_a, false).lines,
            stage.lines[..2]
        );
        assert_eq!(
            handle.work_stage_snapshot(&worker_b).streaming_row,
            Some(1)
        );
        assert_eq!(handle.work_stage_snapshot(&router_id).streaming_row, None);
        {
            let mut live = lock(&handle.inner.state.live);
            let projection =
                &mut live.get_mut(&worker_a).expect("Worker A").projection;
            projection.apply_text("lo**");
            projection.flush();
            drop(live);
        }
        let settled = handle.work_stage_snapshot(&worker_a);
        assert_eq!(settled.streaming_row, None);
        assert_eq!(settled.lines.len(), 3);
        assert!(
            matches!(&settled.lines[2], ChatLine::Assistant { text, .. } if text == "**hello**")
        );

        // Unknown session returns safe defaults without panicking.
        let missing =
            handle.session_inspector_snapshot("nonexistent-inspector", true);
        assert_eq!(missing.root_session_id, "nonexistent-inspector");
        assert!(!missing.is_running);
        assert_eq!(missing.sibling_works.as_slice(), []);
        assert_eq!(missing.lines.as_slice(), []);

        let _ = std::fs::remove_dir_all(root);
    }
}
