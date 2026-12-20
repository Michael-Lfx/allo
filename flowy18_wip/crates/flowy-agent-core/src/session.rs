//! Structured session history facade owned by the host.
//!
//! Coordinates per-session append-only `.jsonl` logs ([`jsonl_store`]),
//! one-time legacy `history.json` migration ([`legacy_migration`]), session
//! state types ([`state_types`]), work contracts ([`work_contract`]), and
//! turn-ID usage aggregation ([`turn_usage`]).

pub mod coordination_types;
pub mod jsonl_store;
pub mod legacy_migration;
mod manifest_store;
pub mod state_types;
pub mod turn_usage;
pub mod work_contract;

pub use coordination_types::{
    CorrectionRecord, CorrectionStatus, DependencyMode, DispatchRecord,
    GOAL_CONTINUATION_BUDGET, GoalPhase, GoalStep, OpenGoal,
    PendingRouterFollowup, QuestionResultRecord, SessionRole,
    SubmissionAttribution, TurnScope, WorkAccessMode, WorkDependencySpec,
    WorkerProvenance, brief_fingerprint,
};
pub use jsonl_store::{
    CURRENT_HISTORY_SCHEMA_VERSION, DEFAULT_ARCHIVE_RETENTION_DAYS,
    SessionIndex, SessionLogEntry,
};
pub use legacy_migration::{
    LEGACY_MIGRATED_BACKUP_NAME, legacy_migrated_backup_path,
    migrate_legacy_history_if_present,
};
pub use state_types::{
    BranchHeartbeat, DeliveryCommit, DeliveryCommitter, DeliveryDependency,
    DisambiguationOption, PendingCard, PendingCardResolution, PermissionMode,
    ScopeConfirmTargetRecord, ScopedFileEditLock, SessionOrigin, SessionRecord,
    SessionWorkspace, StopHandoffManifest, SubmissionOutcome, TurnState,
    WorkspaceTargetCandidate,
};
pub use turn_usage::{
    SessionTurnTracking, SessionTurnUsageIndex, TurnUsageRuntimeContext,
    count_flowy_llm_calls_by_turn,
};
pub use work_contract::{
    FactEntry, FactStatus, ObjectVerifyState, RequiredDeliverable,
    TrackedObject, TrackedObjectKind, WorkContract,
    is_scratch_deliverable_name,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::invocation_telemetry::{
        InvocationTelemetryKind, InvocationTelemetryRecord,
        InvocationTelemetryStatus,
    };
    use crate::types::{ContentBlock, Message, MessageSource, Role};

    struct ScratchRoot(PathBuf);

    impl ScratchRoot {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "flowy-core-session-{tag}-{}-{stamp}-{seq}",
                std::process::id()
            )))
        }
    }

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            if flowy_core::fs::exists(&self.0).unwrap_or(false) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn save_writes_compact_jsonl_and_migrates_legacy_pretty_history_once() {
        let root = ScratchRoot::new("compact-roundtrip");
        let mut pinned_facts = BTreeMap::new();
        pinned_facts.insert("quarter".into(), "Q4 2026".into());
        let index = SessionIndex {
            active: Some("s-1".into()),
            sessions: vec![SessionRecord {
                id: "s-1".into(),
                title: "Compact History".into(),
                titled: true,
                updated_at: 1_765_000_000_000,
                origin: SessionOrigin::Home,
                pinned: true,
                archived: false,
                work_contract: Some(WorkContract {
                    revision: 2,
                    min_slides: Some(6),
                    pinned_facts,
                    ..WorkContract::default()
                }),
                telemetry: vec![InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: InvocationTelemetryStatus::Ok,
                    turn_index: 0,
                    turn_id: Some("t-1".into()),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: 1_765_000_000_000,
                    duration_ms: Some(920),
                    ttft_ms: Some(210),
                    model_id: Some("gpt-test".into()),
                    provider: Some("openai".into()),
                    request_id: Some("req-1".into()),
                    http_status: Some(200),
                    error_code: None,
                    stop_reason: Some("tool_use".into()),
                    input_tokens: Some(1_200),
                    output_tokens: Some(140),
                    cache_read_tokens: Some(400),
                    cache_write_tokens: None,
                    is_sidecar: false,
                }],
                messages: vec![Message {
                    id: "m-1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("line 1\nline 2")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some("t-1".into()),
                    submission: None,
                }],
                ..SessionRecord::default()
            }],
            ..SessionIndex::default()
        };

        let legacy_path = SessionIndex::legacy_history_path(&root.0);
        fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        let pretty_bytes = serde_json::to_vec_pretty(&index).unwrap();
        assert!(pretty_bytes.contains(&b'\n'));
        fs::write(&legacy_path, &pretty_bytes).unwrap();

        let loaded_pretty = SessionIndex::load(&root.0).unwrap();
        assert_eq!(loaded_pretty, index);
        assert!(
            !flowy_core::fs::exists(&legacy_path).unwrap_or(false),
            "legacy history.json must be renamed after one-time migration"
        );
        assert!(
            flowy_core::fs::exists(legacy_migrated_backup_path(&root.0))
                .unwrap_or(false),
            "legacy backup history.json.migrated.bak must exist"
        );

        let log_path = SessionIndex::session_log_path(&root.0, "s-1");
        let on_disk = fs::read_to_string(&log_path).unwrap();
        assert_eq!(
            on_disk.lines().count(),
            1,
            "migrated session jsonl should have 1 compact line"
        );
        let reloaded = SessionIndex::load(&root.0).unwrap();
        assert_eq!(reloaded, index);
    }
}
