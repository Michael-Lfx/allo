//! Core session state types, pending cards, stop-handoff manifests, and [`SessionRecord`].
//!
//! Owns serialization models for sessions and interactive cards; Router/Worker
//! coordination records live in [`super::coordination_types`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::coordination_types::{
    CorrectionRecord, DispatchRecord, OpenGoal, PendingRouterFollowup,
    QuestionResultRecord, SessionRole, SubmissionAttribution, TurnScope,
    WorkAccessMode, WorkDependencySpec, is_false,
};
use super::work_contract::WorkContract;
use crate::invocation_telemetry::InvocationTelemetryRecord;
use crate::types::{Message, PromptSubmission, TodoItem};

/// Durable origin label. Older sessions default to `Unknown`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionOrigin {
    Home,
    Project {
        project_id: Option<String>,
    },
    #[default]
    Unknown,
}

/// Host-assigned workspace for one session, separate from ambient process cwd.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorkspace {
    pub root: PathBuf,
}

/// Durable result of a completed turn that delivered one or more files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryCommit {
    pub session_id: String,
    pub submission_id: String,
    pub artifact_ids: Vec<String>,
    pub completed_successfully: bool,
    pub committed_at_ms: u64,
    #[serde(default)]
    pub origin: SessionOrigin,
    #[serde(default)]
    pub origin_title_snapshot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<DeliveryDependency>,
}

/// Predecessor version selected for the attempt that prepared this group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryDependency {
    pub spec: WorkDependencySpec,
    pub version: u32,
}

/// Host callback making a prepared delivery group visible in the artifact store.
#[async_trait::async_trait]
pub trait DeliveryCommitter: Send + Sync {
    fn dependency(&self) -> Option<DeliveryDependency> {
        None
    }

    /// Check staged effects before the durable session commit. No engine lock
    /// is held. A rejection must never create a recoverable success marker.
    async fn validate_staged(
        &self,
        _session_id: &str,
        _submission_id: &str,
        _messages: &[Message],
    ) -> Result<(), String> {
        Ok(())
    }

    async fn commit(&self, commit: &DeliveryCommit) -> Result<(), String>;
}

/// Lifecycle state of the last turn in a session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnState {
    #[default]
    Idle,
    Running,
    WaitingForUser,
    Stopping,
    Completed,
    Stopped,
    Error {
        message: String,
    },
}

impl TurnState {
    #[must_use]
    pub const fn is_busy(&self) -> bool {
        matches!(self, Self::Running | Self::Stopping)
    }
}

/// One candidate choice presented on a [`PendingCard::Disambiguation`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisambiguationOption {
    pub object_id: String,
    pub label: String,
    #[serde(default)]
    pub anchor_summary: String,
    #[serde(default)]
    pub extension: String,
}

/// One workspace file target captured with zero locks held before presenting a
/// [`PendingCard::ScopeConfirm`] approval card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeConfirmTargetRecord {
    pub relative_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
    pub exists_on_disk: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
}

/// Durable interactive card persisted on a session while [`TurnState::WaitingForUser`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PendingCard {
    Disambiguation {
        card_id: String,
        created_at_ms: u64,
        prompt: String,
        impact_boundary: String,
        options: Vec<DisambiguationOption>,
        #[serde(default)]
        allow_multi: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dispatch_receipt_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        submission: Option<Box<PromptSubmission>>,
    },
    ToolApproval {
        card_id: String,
        created_at_ms: u64,
        tool_name: String,
        target_summary: String,
        args_hash: String,
        risk_reason: String,
        command_preview: String,
    },
    ScopeConfirm {
        card_id: String,
        created_at_ms: u64,
        ticket_id: String,
        task_id: String,
        tool_name: String,
        root_dir: String,
        summary: String,
        reversibility: flowy_agent_store::ActionReversibility,
        targets: Vec<ScopeConfirmTargetRecord>,
        #[serde(default)]
        is_frozen_inventory: bool,
        args_hash: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_write_targets: Vec<String>,
    },
}

impl PendingCard {
    #[must_use]
    pub fn card_id(&self) -> &str {
        match self {
            Self::Disambiguation { card_id, .. }
            | Self::ToolApproval { card_id, .. }
            | Self::ScopeConfirm { card_id, .. } => card_id,
        }
    }

    #[must_use]
    pub const fn created_at_ms(&self) -> u64 {
        match self {
            Self::Disambiguation { created_at_ms, .. }
            | Self::ToolApproval { created_at_ms, .. }
            | Self::ScopeConfirm { created_at_ms, .. } => *created_at_ms,
        }
    }
}

/// Verified regular workspace file candidate discovered during read-only recon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceTargetCandidate {
    pub candidate_id: String,
    pub rel_path: String,
    pub sha256: String,
    #[serde(default)]
    pub byte_len: u64,
    #[serde(default)]
    pub modified_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// Host-enforced single-file edit target binding attached after confirmation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedFileEditLock {
    pub rel_path: String,
    pub expected_sha256: String,
    pub workspace_root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
}

/// Staged card resolution saved atomically before `CardResume` commits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCardResolution {
    pub card: PendingCard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_contract: Option<WorkContract>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_object_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_target_lock: Option<ScopedFileEditLock>,
    #[serde(default)]
    pub created_at_ms: u64,
}

/// Five-element handoff manifest recorded once a cancelled turn finishes reaping.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopHandoffManifest {
    #[serde(default)]
    pub input_revision: u32,
    #[serde(default)]
    pub command_summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modified_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_checks: Vec<String>,
    #[serde(default)]
    pub rollback_hint: String,
}

/// Three-part honest progress heartbeat tracked live per active session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchHeartbeat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_completed_at_ms: Option<u64>,
    #[serde(default)]
    pub current_action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_hint: Option<String>,
    #[serde(default)]
    pub awaiting_evidence: bool,
}

/// Durable terminal outcome recorded per `submission_id` inside a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubmissionOutcome {
    Completed,
    Partial { missing: Vec<String> },
    Failed { message: String },
    Aborted,
}

/// Session-scoped tool permission mode chosen explicitly by the user on a
/// root session. Unknown deserialized values fail closed to [`Self::Auto`].
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Auto,
    FullAccess,
    #[serde(other, skip_serializing)]
    Unknown,
}

impl PermissionMode {
    /// Returns the effective mode after fail-closed normalization of unknown
    /// persisted values.
    #[must_use]
    pub const fn normalized(self) -> Self {
        match self {
            Self::FullAccess => Self::FullAccess,
            Self::Auto | Self::Unknown => Self::Auto,
        }
    }

    #[must_use]
    pub const fn is_default(&self) -> bool {
        !matches!(self, Self::FullAccess)
    }

    #[must_use]
    pub const fn is_full_access(self) -> bool {
        matches!(self, Self::FullAccess)
    }
}

/// One durable session: metadata plus the full structured message history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub titled: bool,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub status: TurnState,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub todos: Vec<TodoItem>,
    #[serde(default)]
    pub origin: SessionOrigin,
    #[serde(default)]
    pub workspace: Option<SessionWorkspace>,
    #[serde(default)]
    pub delivery_commits: Vec<DeliveryCommit>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_outcomes: BTreeMap<String, SubmissionOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_contract: Option<WorkContract>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_revisions: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_cards: Vec<PendingCard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_stop_handoff: Option<StopHandoffManifest>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "SessionRole::is_default")]
    pub role: SessionRole,
    #[serde(default, skip_serializing_if = "WorkAccessMode::is_default")]
    pub access_mode: WorkAccessMode,
    /// Host-stamped at Worker creation; never derived from model arguments or
    /// the bounded Router dispatch index.
    #[serde(default)]
    pub worker_provenance: super::coordination_types::WorkerProvenance,
    /// Explicit validation-only dispatch. Ordinary read-only workers and
    /// sessions created before this flag must retain their original toolset.
    #[serde(default, skip_serializing_if = "is_false")]
    pub xlsx_preflight: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_router_followups: Vec<PendingRouterFollowup>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dispatch_requests: BTreeMap<String, DispatchRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_attributions: BTreeMap<String, SubmissionAttribution>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_scopes: BTreeMap<String, TurnScope>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub receipt_attributions: BTreeMap<String, SubmissionAttribution>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub card_origins: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_card_resolution: Option<PendingCardResolution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_card_resolutions: Vec<PendingCardResolution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub question_results: Vec<QuestionResultRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub target_candidates: BTreeMap<String, WorkspaceTargetCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_target_lock: Option<ScopedFileEditLock>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resolved_target_locks: BTreeMap<String, ScopedFileEditLock>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub consumed_card_resolutions: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revision_ledger: Vec<CorrectionRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_task_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<WorkDependencySpec>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dismissed_attentions: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_goals: Vec<OpenGoal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telemetry: Vec<InvocationTelemetryRecord>,
    /// Versioned, non-secret canonical service route key (`v1:<sha256>`) of
    /// the last verified outbound destination used by this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_route_key: Option<String>,
    /// Verified non-archived local memory `matter` subject ID bound to this
    /// root session strictly for filtering dialogue memory candidates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    /// Durable mapping from `turn_id` (or direct-appended message `id`) to its
    /// confirmed canonical outbound context scope key (`home` or
    /// `project:v1:<sha256>`). Used strictly for outbound model-context
    /// filtering without mutating local history or guessing legacy scopes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub turn_context_scopes: BTreeMap<String, String>,
    /// Last explicitly chosen session permission mode (persisted for history
    /// indication & audit; runtime always falls back to `Auto` on cold start).
    #[serde(default, skip_serializing_if = "PermissionMode::is_default")]
    pub permission_mode: PermissionMode,
}

impl SessionRecord {
    /// Clones session metadata without cloning `messages` or `telemetry` so
    /// incremental [`super::jsonl_store::SessionLogEntry::MetadataPatch`] writes
    /// stay O(1) in CPU and disk bytes.
    #[must_use]
    pub(crate) fn metadata_only_clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            title: self.title.clone(),
            titled: self.titled,
            updated_at: self.updated_at,
            status: self.status.clone(),
            messages: Vec::new(),
            todos: self.todos.clone(),
            origin: self.origin.clone(),
            workspace: self.workspace.clone(),
            delivery_commits: self.delivery_commits.clone(),
            submission_outcomes: self.submission_outcomes.clone(),
            work_contract: self.work_contract.clone(),
            submission_revisions: self.submission_revisions.clone(),
            root_session_id: self.root_session_id.clone(),
            pending_cards: self.pending_cards.clone(),
            last_stop_handoff: self.last_stop_handoff.clone(),
            pinned: self.pinned,
            archived: self.archived,
            role: self.role,
            access_mode: self.access_mode,
            worker_provenance: self.worker_provenance,
            xlsx_preflight: self.xlsx_preflight,
            pending_router_followups: self.pending_router_followups.clone(),
            dispatch_requests: self.dispatch_requests.clone(),
            submission_attributions: self.submission_attributions.clone(),
            submission_scopes: self.submission_scopes.clone(),
            receipt_attributions: self.receipt_attributions.clone(),
            card_origins: self.card_origins.clone(),
            pending_card_resolution: self.pending_card_resolution.clone(),
            pending_card_resolutions: self.pending_card_resolutions.clone(),
            question_results: self.question_results.clone(),
            target_candidates: self.target_candidates.clone(),
            scoped_target_lock: self.scoped_target_lock.clone(),
            resolved_target_locks: self.resolved_target_locks.clone(),
            consumed_card_resolutions: self.consumed_card_resolutions.clone(),
            revision_ledger: self.revision_ledger.clone(),
            active_task_version: self.active_task_version,
            dependency: self.dependency.clone(),
            dismissed_attentions: self.dismissed_attentions.clone(),
            open_goals: self.open_goals.clone(),
            telemetry: Vec::new(),
            last_route_key: self.last_route_key.clone(),
            matter_id: self.matter_id.clone(),
            turn_context_scopes: self.turn_context_scopes.clone(),
            permission_mode: self.permission_mode.normalized(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionRecord, WorkAccessMode};

    #[test]
    fn xlsx_preflight_is_opt_in_and_survives_metadata_patches() {
        let mut record: SessionRecord =
            serde_json::from_str(r#"{"id":"legacy"}"#).unwrap();
        record.access_mode = WorkAccessMode::ReadOnly;
        assert!(!record.xlsx_preflight);
        assert!(
            serde_json::to_value(&record)
                .unwrap()
                .get("xlsx_preflight")
                .is_none()
        );
        record.xlsx_preflight = true;
        let patch = serde_json::to_vec(&record.metadata_only_clone()).unwrap();
        assert_eq!(
            serde_json::from_slice::<SessionRecord>(&patch).unwrap(),
            record
        );
    }

    #[test]
    fn last_route_key_roundtrips_json_and_metadata_patch() {
        let key = "v1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let raw = format!(r#"{{"id":"s-route","last_route_key":"{key}"}}"#);
        let record: SessionRecord = serde_json::from_str(&raw).unwrap();
        let serialized =
            serde_json::to_value(record.metadata_only_clone()).unwrap();
        assert_eq!(
            serialized.get("last_route_key").and_then(|v| v.as_str()),
            Some(key),
            "SessionRecord and metadata_only_clone must preserve last_route_key"
        );
    }

    #[test]
    fn matter_id_roundtrips_json_and_metadata_patch() {
        let empty: SessionRecord =
            serde_json::from_str(r#"{"id":"s-unbound"}"#).unwrap();
        assert_eq!(empty.matter_id, None);
        assert!(
            serde_json::to_value(&empty)
                .unwrap()
                .get("matter_id")
                .is_none(),
            "unbound matter_id must be omitted from JSON"
        );

        let raw = r#"{"id":"s-matter","matter_id":"sub-matter-01"}"#;
        let record: SessionRecord = serde_json::from_str(raw).unwrap();
        assert_eq!(record.matter_id.as_deref(), Some("sub-matter-01"));
        let serialized =
            serde_json::to_value(record.metadata_only_clone()).unwrap();
        assert_eq!(
            serialized.get("matter_id").and_then(|v| v.as_str()),
            Some("sub-matter-01"),
            "SessionRecord and metadata_only_clone must preserve matter_id"
        );
    }

    #[test]
    fn turn_context_scopes_roundtrips_json_and_metadata_patch() {
        let empty: SessionRecord =
            serde_json::from_str(r#"{"id":"s-legacy"}"#).unwrap();
        assert!(empty.turn_context_scopes.is_empty());
        assert!(
            serde_json::to_value(&empty)
                .unwrap()
                .get("turn_context_scopes")
                .is_none(),
            "empty turn_context_scopes must be omitted from JSON"
        );

        let mut record = empty;
        record
            .turn_context_scopes
            .insert("turn-a".to_owned(), "project:v1:abc".to_owned());
        let patch = serde_json::to_vec(&record.metadata_only_clone()).unwrap();
        let restored: SessionRecord = serde_json::from_slice(&patch).unwrap();
        assert_eq!(
            restored
                .turn_context_scopes
                .get("turn-a")
                .map(String::as_str),
            Some("project:v1:abc"),
            "SessionRecord and metadata_only_clone must preserve turn_context_scopes"
        );
    }
}
