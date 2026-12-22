//! Router/Worker coordination records, open-goal continuation, task revisions,
//! and committed question results persisted inside [`super::state_types::SessionRecord`].

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::state_types::{SessionOrigin, SessionWorkspace};
use crate::types::PromptSubmission;

/// Role of a durable session inside the Router / Worker concurrency architecture.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SessionRole {
    #[default]
    Standard,
    Router,
    Worker,
}

impl SessionRole {
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Standard)
    }
}

/// Workspace access capability assigned to a Worker session upon creation.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkAccessMode {
    ReadOnly,
    #[default]
    ReadWrite,
}

/// Trusted host-stamped provenance of a Worker session. Persisted with the
/// Worker so tool admission and result settlement do not depend on bounded
/// Router dispatch indexes or model-supplied identifiers.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkerProvenance {
    /// Dispatched by a user/ordinary Router turn, including explicit retries.
    Interactive,
    /// Created by the trusted host automation executor.
    Automation,
    /// Legacy or not yet durably attributed; callers must fail closed.
    #[default]
    Unknown,
}

impl WorkAccessMode {
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::ReadWrite)
    }
}

/// Minimal durable per-turn workspace and origin scope bound at Router intake.
///
/// Never persists reusable temporary permissions; hosts must re-validate the
/// workspace directory on disk before execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnScope {
    pub origin: SessionOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<SessionWorkspace>,
}

impl TurnScope {
    #[must_use]
    pub const fn home() -> Self {
        Self {
            origin: SessionOrigin::Home,
            workspace: None,
        }
    }

    #[must_use]
    pub const fn project(project_id: Option<String>, root: PathBuf) -> Self {
        Self {
            origin: SessionOrigin::Project { project_id },
            workspace: Some(SessionWorkspace { root }),
        }
    }
}

/// One durable FIFO user follow-up accepted while a Router session is busy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRouterFollowup {
    pub submission_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_object_id: Option<String>,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission: Option<PromptSubmission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_scope: Option<TurnScope>,
}

/// Durable lineage linking one executed `submission_id` (or accepted receipt)
/// to its originating Router conversation, original user prompt, dispatch/resume
/// identity, acceptance receipt, and claim attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionAttribution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
}

impl SubmissionAttribution {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.router_session_id.is_none()
            && self.origin_message_id.is_none()
            && self.dispatch_identity.is_none()
            && self.receipt_id.is_none()
            && self.attempt_id.is_none()
    }
}

/// Durable idempotency record for one Router `dispatch_work` / `revise_work` request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchRecord {
    pub request_id: String,
    pub fingerprint: String,
    pub worker_id: String,
    pub receipt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_identity: Option<String>,
    #[serde(default)]
    pub created_at_ms: u64,
}

/// How far an open user request has progressed.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhase {
    #[default]
    Active,
    Blocked,
    Done,
}

/// One dispatched step of an [`OpenGoal`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalStep {
    pub work_id: String,
    /// Original accepted dispatch. A correction supersedes its execution,
    /// but must not turn replay of the original receipt into a new step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_version: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub completes_request: bool,
    pub brief_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_sig: Option<String>,
    /// Evidence displaced from the router's (origin, worker) chat slot by
    /// a later step. It is still subject to lease and submission validation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displaced_result: Option<Box<QuestionResultRecord>>,
}

impl GoalStep {
    #[must_use]
    pub fn current_receipt(&self) -> Option<&str> {
        self.revision_receipt_id
            .as_deref()
            .or(self.receipt_id.as_deref())
    }
}

const fn default_goal_budget() -> u32 {
    GOAL_CONTINUATION_BUDGET
}

/// Automatic continuation dispatches allowed after the opening step.
pub const GOAL_CONTINUATION_BUDGET: u32 = 4;

/// Host-owned record of a user request that one worker step did not finish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenGoal {
    pub origin_message_id: String,
    pub objective: String,
    #[serde(default)]
    pub phase: GoalPhase,
    #[serde(default)]
    pub continuations_used: u32,
    #[serde(default = "default_goal_budget")]
    pub budget: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<GoalStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_through_work_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_through_receipt_id: Option<String>,
}

impl OpenGoal {
    /// Preserve attribution, never a second copy of the visible reply. A
    /// late, older dispatch cannot certify the newer step that it displaces.
    pub(crate) fn retain_displaced_result(
        &mut self,
        previous: &QuestionResultRecord,
        next: &QuestionResultRecord,
    ) {
        if self.phase != GoalPhase::Active
            || previous.origin_message_id.as_ref()
                != Some(&self.origin_message_id)
            || previous.worker_id != next.worker_id
            || previous.submission_id.is_none()
        {
            return;
        }
        let (Some(old), Some(new)) = (&previous.receipt_id, &next.receipt_id)
        else {
            return;
        };
        let Some(end) = self.steps.iter().position(|s| {
            s.work_id == next.worker_id
                && s.current_receipt() == Some(new.as_str())
        }) else {
            return;
        };
        if let Some(step) = self.steps[..end].iter_mut().find(|s| {
            s.work_id == previous.worker_id
                && s.current_receipt() == Some(old.as_str())
        }) {
            step.displaced_result = Some(Box::new(QuestionResultRecord {
                worker_id: previous.worker_id.clone(),
                origin_message_id: previous.origin_message_id.clone(),
                receipt_id: previous.receipt_id.clone(),
                submission_id: previous.submission_id.clone(),
                attempt_id: previous.attempt_id.clone(),
                contract_revision: previous.contract_revision,
                is_error: previous.is_error,
                missing_items: previous.missing_items.clone(),
                ..Default::default()
            }));
        }
    }
}

/// Stable brief identity used to reject a repeated path.
#[must_use]
pub fn brief_fingerprint(brief: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in brief.trim().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// How a dependent Worker binds to a predecessor Worker's task version.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DependencyMode {
    #[default]
    CurrentValid,
    PinnedVersion,
}

/// Durable single-predecessor dependency specification persisted on a Worker.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
pub struct WorkDependencySpec {
    pub depends_on_work_id: String,
    #[serde(default)]
    pub mode: DependencyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_version: Option<u32>,
}

/// Lifecycle state of one durable revision entry in `revision_ledger`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionStatus {
    #[default]
    Registered,
    ReceiptEnqueued,
    Superseded,
    Completed,
}

/// Durable record of a requested task revision persisted BEFORE cancelling prior
/// receipts or in-flight Worker turns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorrectionRecord {
    pub correction_id: String,
    pub brief: String,
    pub target_version: u32,
    /// Relative workspace paths. A missing list preserves legacy behavior,
    /// while an explicitly empty list disallows all writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_paths: Option<Vec<String>>,
    /// Original relative delivery paths if different from the writable set.
    /// `RequiredDeliverable` retains only the display filename and extension.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivery_paths: Vec<String>,
    /// A stopped registration must not be retried with its old request ID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled_by_user: bool,
    /// Candidate only. Activated by the durable receipt link, discarded if
    /// registration is rejected or explicitly stopped before enqueue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_contract: Option<crate::WorkContract>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    #[serde(default)]
    pub status: CorrectionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default)]
    pub created_at_ms: u64,
}

/// Durable committed conclusion for one dispatched/revised Worker turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionResultRecord {
    pub result_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
    #[serde(default)]
    pub worker_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worker_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_id: Option<String>,
    #[serde(default)]
    pub contract_revision: u32,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_items: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_error: bool,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub legacy_fallback: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub delivered_to_chat: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub delivered_via_router_message: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_router_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_contract_revision: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summary_result_keys: Vec<String>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes the field by reference"
)]
pub(super) const fn is_false(value: &bool) -> bool {
    !*value
}
