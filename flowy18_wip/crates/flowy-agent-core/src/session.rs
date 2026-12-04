//! Structured session history owned by the host.
//!
//! The previous index stored only display lines, so tool arguments were lost on
//! restore (`{"target": ...}` was synthesized). This store keeps whole
//! [`Message`] values, including raw tool-call argument strings and tool-result
//! pairing, so a restored session can be sent to a model unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::invocation_telemetry::{
    InvocationTelemetryRecord, MAX_SESSION_TELEMETRY_RECORDS,
};
use crate::types::{Message, PromptSubmission, TodoItem};

/// Durable origin label. Older sessions default to `Unknown`; callers must
/// opt a newly created global-home session into artifact delivery explicitly.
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

/// Host-assigned workspace for one session, separate from the ambient process
/// working directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorkspace {
    pub root: PathBuf,
}

/// The durable result of a completed turn that delivered one or more files.
/// The independent artifact-store marker remains the visibility authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryCommit {
    pub session_id: String,
    pub submission_id: String,
    /// Complete, ordered set of artifacts published by this turn.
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

/// Host callback that makes a prepared delivery group visible in its
/// independent artifact store. Implementations must be idempotent.
#[async_trait::async_trait]
pub trait DeliveryCommitter: Send + Sync {
    fn dependency(&self) -> Option<DeliveryDependency> {
        None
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

/// Classification of one tracked object inside a [`WorkContract`].
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TrackedObjectKind {
    #[default]
    Deliverable,
    Record,
}

/// Confirmation status of a fact bound to a tracked object.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    #[default]
    Confirmed,
    PendingProposal,
}

/// One factual entry attached to a tracked object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactEntry {
    pub value: String,
    #[serde(default)]
    pub status: FactStatus,
    #[serde(default)]
    pub updated_at_ms: u64,
}

/// Verification status tracked per object inside a [`WorkContract`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObjectVerifyState {
    #[default]
    Unverified,
    Passed {
        report_id: String,
        revision: u32,
    },
    Failed {
        report_id: String,
    },
    Overridden {
        report_id: String,
    },
}

/// One addressable object tracked within a session's [`WorkContract`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedObject {
    pub object_id: String,
    #[serde(default)]
    pub kind: TrackedObjectKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    pub extension: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anchor_summary: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, FactEntry>,
    #[serde(default)]
    pub verify_state: ObjectVerifyState,
}

impl TrackedObject {
    #[must_use]
    pub fn display_label(&self) -> String {
        self.filename
            .clone()
            .unwrap_or_else(|| format!("*.{}", self.extension))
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
}

impl PendingCard {
    #[must_use]
    pub fn card_id(&self) -> &str {
        match self {
            Self::Disambiguation { card_id, .. }
            | Self::ToolApproval { card_id, .. } => card_id,
        }
    }
}

/// Verified regular workspace file candidate discovered during read-only recon
/// or pre-dispatch scanning.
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
}

/// Host-enforced single-file edit target binding attached after user
/// confirmation (or unique workspace target resolution).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopedFileEditLock {
    pub rel_path: String,
    pub expected_sha256: String,
    pub workspace_root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_message_id: Option<String>,
}

/// Staged card resolution saved atomically when removing a pending card
/// before its [`crate::types::MessageSource::CardResume`] turn commits.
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
///
/// Lets crash recovery and work-status queries verify the exact outcome of an
/// individual submission instead of guessing from the latest session status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubmissionOutcome {
    Completed,
    Partial { missing: Vec<String> },
    Failed { message: String },
    Aborted,
}

/// One required deliverable item expected by a work revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredDeliverable {
    /// Explicit filename when requested (e.g. `sample.pptx`), matched case-insensitively.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Lowercase extension without leading dot (e.g. `pptx`, `xlsx`, `docx`, `pdf`, `csv`).
    pub extension: String,
}

impl RequiredDeliverable {
    #[must_use]
    pub fn label(&self) -> String {
        self.filename
            .clone()
            .unwrap_or_else(|| format!("*.{}", self.extension))
    }
}

/// Host-owned, versioned work contract persisted on a session.
///
/// Inherited across follow-up revisions so narrow edits (such as "only update
/// the date") retain prior slide-count, required-deliverable, and pinned-fact
/// constraints until explicitly changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkContract {
    #[serde(default)]
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_items: Vec<RequiredDeliverable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_slides: Option<usize>,
    /// Factual values pinned from user briefs (e.g. `"quote"`, `"date"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pinned_facts: BTreeMap<String, String>,
    /// Multi-object deliverables and lightweight records with isolated overrides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<TrackedObject>,
}

/// Checks whether a deliverable name or key designates an internal scratch note.
///
/// Scratch artifacts (`_scratch_note.txt`, `_scratch*`) must never count
/// toward fulfilling a user deliverable contract or briefing report.
#[must_use]
pub fn is_scratch_deliverable_name(name: &str, key: &str) -> bool {
    let base = Path::new(name.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_else(|| name.trim())
        .to_ascii_lowercase();
    let key_lower = key.trim().to_ascii_lowercase();
    base.starts_with("_scratch")
        || base == "scratch_note.txt"
        || key_lower.starts_with("_scratch")
        || key_lower.starts_with("scratch-note")
        || key_lower.starts_with("scratch_note")
}

impl WorkContract {
    #[must_use]
    pub fn find_object(&self, object_id: &str) -> Option<&TrackedObject> {
        self.objects.iter().find(|obj| obj.object_id == object_id)
    }

    /// Writable deliverable objects (excludes read-only/archival [`TrackedObjectKind::Record`]).
    #[must_use]
    pub fn writable_deliverables(&self) -> Vec<&TrackedObject> {
        self.objects
            .iter()
            .filter(|obj| obj.kind == TrackedObjectKind::Deliverable)
            .collect()
    }

    /// Resolve effective confirmed facts for `object_id`: starts from session
    /// defaults (`pinned_facts`) and applies only [`FactStatus::Confirmed`]
    /// overrides from that object, ignoring [`FactStatus::PendingProposal`].
    #[must_use]
    pub fn confirmed_facts_for(
        &self,
        object_id: &str,
    ) -> BTreeMap<String, String> {
        let mut facts = self.pinned_facts.clone();
        if let Some(obj) = self.find_object(object_id) {
            for (key, entry) in &obj.overrides {
                if entry.status == FactStatus::Confirmed {
                    facts.insert(key.clone(), entry.value.clone());
                }
            }
        }
        facts
    }

    /// Resolve the best-matching writable deliverable for `artifact_path` and
    /// return its effective confirmed facts (falling back to session defaults).
    #[must_use]
    pub fn confirmed_facts_for_artifact(
        &self,
        artifact_path: &Path,
    ) -> BTreeMap<String, String> {
        let file_name = artifact_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !file_name.is_empty()
            && let Some(obj) = self.objects.iter().find(|obj| {
                obj.kind == TrackedObjectKind::Deliverable
                    && obj
                        .filename
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case(file_name))
            })
        {
            return self.confirmed_facts_for(&obj.object_id);
        }
        if let Some(ext) = artifact_path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
        {
            let same_ext: Vec<&TrackedObject> = self
                .objects
                .iter()
                .filter(|obj| {
                    obj.kind == TrackedObjectKind::Deliverable
                        && obj.extension.eq_ignore_ascii_case(&ext)
                })
                .collect();
            if same_ext.len() == 1 {
                return self.confirmed_facts_for(&same_ext[0].object_id);
            }
        }
        self.pinned_facts.clone()
    }
    /// Return labels of required deliverables that are not satisfied by any
    /// distinct `(display_name, delivery_key)` pair in `delivered`.
    #[must_use]
    pub fn missing_deliverables(
        &self,
        delivered: &[(&str, &str)],
    ) -> Vec<String> {
        if self.required_items.is_empty() {
            return Vec::new();
        }
        let mut used = vec![false; delivered.len()];
        for (idx, (name, key)) in delivered.iter().enumerate() {
            if is_scratch_deliverable_name(name, key) {
                used[idx] = true;
            }
        }
        let mut missing = Vec::new();
        // Match explicit filenames first so extension-only items cannot steal them.
        for req in self
            .required_items
            .iter()
            .filter(|item| item.filename.is_some())
        {
            let expected = req.filename.as_deref().unwrap_or("");
            let matched =
                delivered.iter().enumerate().find(|(idx, (name, key))| {
                    if used[*idx] {
                        return false;
                    }
                    if name.eq_ignore_ascii_case(expected) {
                        return true;
                    }
                    let actual_ext = Path::new(name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(str::to_ascii_lowercase);
                    if actual_ext.as_deref() == Some(req.extension.as_str())
                        && !key.is_empty()
                    {
                        let keyed = if key
                            .to_ascii_lowercase()
                            .ends_with(&format!(".{}", req.extension))
                        {
                            (*key).to_owned()
                        } else {
                            format!("{key}.{}", req.extension)
                        };
                        return keyed.eq_ignore_ascii_case(expected);
                    }
                    false
                });
            if let Some((idx, _)) = matched {
                used[idx] = true;
            } else {
                missing.push(req.label());
            }
        }
        for req in self
            .required_items
            .iter()
            .filter(|item| item.filename.is_none())
        {
            let matched =
                delivered.iter().enumerate().find(|(idx, (name, _))| {
                    if used[*idx] {
                        return false;
                    }
                    Path::new(name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| {
                            ext.eq_ignore_ascii_case(&req.extension)
                        })
                });
            if let Some((idx, _)) = matched {
                used[idx] = true;
            } else {
                missing.push(req.label());
            }
        }
        missing
    }
}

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

impl WorkAccessMode {
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::ReadWrite)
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
    /// The request is not finished and may dispatch another step.
    #[default]
    Active,
    /// Automatic continuation stopped because the budget was used up.
    Blocked,
    /// The request was finished, cancelled, or replaced by a later user message.
    Done,
}

/// One dispatched step of an [`OpenGoal`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalStep {
    pub work_id: String,
    /// Stable hash of the worker brief. A later dispatch with the same hash is rejected.
    pub brief_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief_preview: String,
    /// `None` while the step is running. `Some("")` once it succeeded.
    /// Any other value is the failure or partial signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_sig: Option<String>,
}

const fn default_goal_budget() -> u32 {
    GOAL_CONTINUATION_BUDGET
}

/// Automatic continuation dispatches allowed after the opening step.
pub const GOAL_CONTINUATION_BUDGET: u32 = 4;

/// Host-owned record of a user request that one worker step did not finish.
///
/// Worker completion only updates evidence. While `phase` is [`GoalPhase::Active`]
/// the host wakes one router turn that can dispatch the next step.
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
    /// Latest settled step that already woke a continuation turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_through_work_id: Option<String>,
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
    /// Per-submission durable terminal outcomes (`submission-<id>` -> outcome).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_outcomes: BTreeMap<String, SubmissionOutcome>,
    /// Active versioned work contract inherited across revisions in this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_contract: Option<WorkContract>,
    /// Contract revision bound to each submission (`submission-<id>` -> revision).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_revisions: BTreeMap<String, u32>,
    /// Top-level session id when spawned from a parent conversation; omitted on root sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_session_id: Option<String>,
    /// Durable interactive cards awaiting explicit user choice or approval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_cards: Vec<PendingCard>,
    /// Five-element handoff manifest recorded after a cancelled turn finishes reaping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_stop_handoff: Option<StopHandoffManifest>,
    /// User-pinned sessions float to the top of sidebar and board lists.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// Archived sessions stay durable on disk while hidden from default lists.
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    /// Session role (`standard` for legacy/direct sessions, `router`, or `worker`).
    #[serde(default, skip_serializing_if = "SessionRole::is_default")]
    pub role: SessionRole,
    /// Workspace access mode (`read_only` or `read_write`); immutable across worker resumes.
    #[serde(default, skip_serializing_if = "WorkAccessMode::is_default")]
    pub access_mode: WorkAccessMode,
    /// Durable FIFO user follow-ups accepted while this Router session was streaming.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_router_followups: Vec<PendingRouterFollowup>,
    /// Idempotency ledger mapping `request_id` to its committed worker dispatch.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dispatch_requests: BTreeMap<String, DispatchRecord>,
    /// Per-submission durable causal lineage (`submission_id` -> attribution).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub submission_attributions: BTreeMap<String, SubmissionAttribution>,
    /// Per-receipt attribution persisted on the Worker (`receipt_id` -> attribution).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub receipt_attributions: BTreeMap<String, SubmissionAttribution>,
    /// Originating user prompt id persisted alongside parked cards (`card_id` -> `origin_message_id`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub card_origins: BTreeMap<String, String>,
    /// Card resolution staged atomically before `CardResume` commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_card_resolution: Option<PendingCardResolution>,
    /// Multi-card staged resolutions so Router sessions can resume any card
    /// concurrently or out of order while sibling cards remain parked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_card_resolutions: Vec<PendingCardResolution>,
    /// Question-anchored Worker conclusions retained independently of queue compaction
    /// and UI index rebuilds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub question_results: Vec<QuestionResultRecord>,
    /// Verified regular workspace candidate files (`candidate_id` -> metadata).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub target_candidates: BTreeMap<String, WorkspaceTargetCandidate>,
    /// Single-file edit lock enforced by host tool guards on constrained Workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_target_lock: Option<ScopedFileEditLock>,
    /// Resolved target locks retained by `card_id` or `origin_message_id` on Router.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resolved_target_locks: BTreeMap<String, ScopedFileEditLock>,
    /// Durable ledger of already-resolved disambiguation card IDs (prevents duplicate dispatch).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub consumed_card_resolutions: BTreeSet<String>,
    /// Durable ordered ledger of user-issued task revisions (`Registered` BEFORE
    /// cancelling old executions, closing the cancel-to-enqueue crash window).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revision_ledger: Vec<CorrectionRecord>,
    /// Authoritative current host task version for this session (`None` on legacy
    /// sessions before Round 2 versioning).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_task_version: Option<u32>,
    /// Durable single-predecessor dependency binding for cross-work cascades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<WorkDependencySpec>,
    /// Per-event dismissed attention keys (`不再提醒`), keeping history,
    /// deliverables, and real task state intact while clearing old alerts.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dismissed_attentions: BTreeSet<String>,
    /// User requests whose latest worker step did not finish the request.
    /// Absent on sessions written before goal continuation existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_goals: Vec<OpenGoal>,
    /// Bounded FIFO invocation telemetry (LLM requests and tool calls),
    /// retained up to [`MAX_SESSION_TELEMETRY_RECORDS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telemetry: Vec<InvocationTelemetryRecord>,
}

/// How a dependent Worker binds to a predecessor Worker's task version.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DependencyMode {
    /// Depend on the predecessor's authoritative current valid version.
    /// When the predecessor revises before commitment, the dependent run
    /// invalidates stale staged outputs and re-runs against the newest version.
    #[default]
    CurrentValid,
    /// Depend on a caller-specified historical predecessor version `pinned_version`.
    PinnedVersion,
}

/// Durable single-predecessor dependency specification persisted on a Worker
/// and carried across queue receipts.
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

/// Lifecycle state of one durable revision entry in [`SessionRecord::revision_ledger`].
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

/// Coverage of `FlowyClaw` `turn_id` tracking across persisted turns in a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionTurnTracking {
    /// No submitted turns exist yet in this session.
    #[default]
    Empty,
    /// Every persisted turn carries a recorded `turn_id`.
    Ready,
    /// Newer turns carry a `turn_id`, while older turns predate tracking.
    Partial,
    /// Persisted turns exist, but none carry a `turn_id` (legacy history).
    UntrackedLegacy,
}

/// Summary of persisted turn IDs across one or more [`SessionRecord`]s so
/// Single-Session Board views can query `/credits/usageByTurn` honestly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionTurnUsageIndex {
    pub total_turns: usize,
    pub tracked_turn_ids: Vec<String>,
    pub untracked_turn_count: usize,
    pub tracking: SessionTurnTracking,
}

impl SessionTurnUsageIndex {
    #[must_use]
    pub fn latest_turn_id(&self) -> Option<&str> {
        self.tracked_turn_ids.last().map(String::as_str)
    }

    /// Aggregates turn-id tracking across one or more session records (e.g. a
    /// Router conversation plus its owned child Workers), ordered
    /// chronologically by `UUIDv7` timestamp (falling back to `(record.updated_at,
    /// encounter_order)` for non-`UUIDv7` IDs) so [`Self::latest_turn_id`]
    /// always identifies the newest turn even after Router follow-up turns.
    #[must_use]
    pub fn merge_records<'a>(
        records: impl IntoIterator<Item = &'a SessionRecord>,
    ) -> Self {
        let mut total_turns = 0_usize;
        let mut untracked_turn_count = 0_usize;
        let mut seen = BTreeSet::new();
        let mut entries: Vec<(u64, Option<[u8; 16]>, usize, String)> =
            Vec::new();
        let mut seq = 0_usize;
        for record in records {
            for message in &record.messages {
                if !is_billable_turn_message(message) {
                    continue;
                }
                total_turns = total_turns.saturating_add(1);
                if let Some(turn_id) = message
                    .turn_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    if seen.insert(turn_id.to_owned()) {
                        let (sort_ts, uuid7_bytes) =
                            turn_id_sort_key(turn_id, record.updated_at);
                        entries.push((
                            sort_ts,
                            uuid7_bytes,
                            seq,
                            turn_id.to_owned(),
                        ));
                        seq = seq.saturating_add(1);
                    }
                } else {
                    untracked_turn_count =
                        untracked_turn_count.saturating_add(1);
                }
            }
        }
        entries.sort_by_key(|a| (a.0, a.1, a.2));
        let tracked_turn_ids: Vec<String> =
            entries.into_iter().map(|(_, _, _, id)| id).collect();
        let tracking = if total_turns == 0 {
            SessionTurnTracking::Empty
        } else if tracked_turn_ids.is_empty() {
            SessionTurnTracking::UntrackedLegacy
        } else if untracked_turn_count == 0 {
            SessionTurnTracking::Ready
        } else {
            SessionTurnTracking::Partial
        };
        Self {
            total_turns,
            tracked_turn_ids,
            untracked_turn_count,
            tracking,
        }
    }
}

fn turn_id_sort_key(
    turn_id: &str,
    fallback_updated_at: u64,
) -> (u64, Option<[u8; 16]>) {
    if let Ok(parsed) = uuid::Uuid::parse_str(turn_id)
        && parsed.get_version_num() == 7
    {
        let bytes = *parsed.as_bytes();
        let ts_ms = u64::from_be_bytes([
            0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5],
        ]);
        return (ts_ms, Some(bytes));
    }
    (fallback_updated_at, None)
}

fn is_billable_turn_message(message: &Message) -> bool {
    if message.role != crate::types::Role::User {
        return false;
    }
    match &message.source {
        crate::types::MessageSource::User
        | crate::types::MessageSource::CardResume => true,
        crate::types::MessageSource::SystemEvent { .. } => message
            .turn_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty()),
        crate::types::MessageSource::Model { .. }
        | crate::types::MessageSource::Tool { .. } => false,
    }
}

impl SessionRecord {
    /// Highest authoritative task version known for this session across
    /// `active_task_version`, `work_contract.revision`, `submission_revisions`,
    /// and `revision_ledger` (returns `0` when unversioned/empty).
    #[must_use]
    pub fn current_task_version(&self) -> u32 {
        let mut ver = self.active_task_version.unwrap_or(0);
        if let Some(wc) = &self.work_contract {
            ver = ver.max(wc.revision);
        }
        if let Some(&sub_max) = self.submission_revisions.values().max() {
            ver = ver.max(sub_max);
        }
        if let Some(rev_max) =
            self.revision_ledger.iter().map(|c| c.target_version).max()
        {
            ver = ver.max(rev_max);
        }
        ver
    }

    /// Computes turn-id tracking coverage for this session alone.
    #[must_use]
    pub fn turn_usage_index(&self) -> SessionTurnUsageIndex {
        SessionTurnUsageIndex::merge_records(std::iter::once(self))
    }

    /// Appends invocation telemetry records in chronological order, retaining
    /// at most [`MAX_SESSION_TELEMETRY_RECORDS`] newest entries via FIFO trim.
    pub fn append_telemetry(
        &mut self,
        incoming: Vec<InvocationTelemetryRecord>,
    ) {
        if incoming.is_empty() {
            return;
        }
        self.telemetry.extend(incoming);
        if self.telemetry.len() > MAX_SESSION_TELEMETRY_RECORDS {
            let overflow = self.telemetry.len() - MAX_SESSION_TELEMETRY_RECORDS;
            self.telemetry.drain(..overflow);
        }
    }
}

/// Durable committed conclusion for one dispatched/revised Worker turn, anchored
/// to the originating user prompt `Message.id` on the parent Router session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionResultRecord {
    /// Deterministic idempotency/slot identity (`receipt:<id>`, `sub:<id>`, or legacy key).
    pub result_key: String,
    /// Originating Router user `Message.id` (`submission-<hex>`). `None` only when
    /// legacy records lack trustworthy attribution (`legacy_fallback = true`).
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
    /// Optional host-synthesized summary attached for multi-result or complex
    /// synthesis under the same `origin_message_id`. Never replaces `body`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_body: Option<String>,
    /// Highest `contract_revision` reflected by `summary_body`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_contract_revision: Option<u32>,
    /// Sorted `result_key` list covered by `summary_body`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summary_result_keys: Vec<String>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes the field by reference"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

impl SessionRecord {
    #[must_use]
    pub fn effective_root_session_id(&self) -> &str {
        self.root_session_id.as_deref().unwrap_or(&self.id)
    }
}

/// The whole session file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIndex {
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
}

fn log_storage_error(operation: &'static str, path: &Path, error: &io::Error) {
    tracing::error!(
        target: "flowy.storage",
        operation,
        path = %path.display(),
        kind = ?error.kind(),
        error = %error,
        "storage operation failed"
    );
}

impl SessionIndex {
    /// Stored next to (not instead of) the legacy `index.json` until the switch.
    #[must_use]
    pub fn path(root: &Path) -> PathBuf {
        root.join("sessions").join("history.json")
    }

    pub fn load(root: &Path) -> io::Result<Self> {
        let path = Self::path(root);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                log_storage_error("load structured history", &path, &error);
                return Err(error);
            }
        };
        serde_json::from_slice(&bytes).map_err(|error| {
            let error = io::Error::new(io::ErrorKind::InvalidData, error);
            log_storage_error("parse structured history", &path, &error);
            error
        })
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let path = Self::path(root);
        let result = self.save_to(&path);
        if let Err(error) = &result {
            log_storage_error("save structured history", &path, error);
        }
        result
    }

    fn save_to(&self, path: &Path) -> io::Result<()> {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        // Serialize atomic rename on Windows so concurrent saves never race on
        // the destination path.
        static REPLACE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("missing sessions directory"))?;
        fs::create_dir_all(dir)?;
        let bytes =
            serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let (tmp, mut file) = loop {
            let number = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let tmp = dir.join(format!(
                ".history.json.{}.{}.tmp",
                std::process::id(),
                number
            ));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
            {
                Ok(file) => break (tmp, file),
                Err(error) => {
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error);
                    }
                }
            }
        };
        let result = (|| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            let _replace = REPLACE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn upsert(&mut self, record: SessionRecord) {
        if let Some(slot) =
            self.sessions.iter_mut().find(|row| row.id == record.id)
        {
            *slot = record;
        } else {
            self.sessions.push(record);
        }
        self.sessions
            .sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    }

    pub fn get(&self, id: &str) -> Option<&SessionRecord> {
        self.sessions.iter().find(|row| row.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut SessionRecord> {
        self.sessions.iter_mut().find(|row| row.id == id)
    }

    pub fn remove(&mut self, id: &str) -> Option<SessionRecord> {
        let index = self.sessions.iter().position(|row| row.id == id)?;
        let record = self.sessions.remove(index);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        Some(record)
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionIndex, SessionOrigin, SessionRecord, TurnState};
    use crate::types::{ContentBlock, Message, MessageSource, Role};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("build-test")
                .join(format!(
                    "{tag}-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tool_history() -> Vec<Message> {
        vec![
            Message {
                id: "u1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("read the config")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "a1".into(),
                role: Role::Assistant,
                content: vec![
                    ContentBlock::text("I will read it."),
                    ContentBlock::ToolCall {
                        id: "call-1".into(),
                        name: "read_file".into(),
                        // Exact raw argument string must survive a round trip.
                        arguments: r#"{"path":"config/app.json","limit":10}"#
                            .into(),
                    },
                ],
                source: MessageSource::Model {
                    provider: "flowy".into(),
                    model: "AIPC-deepseek-v4-flash".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "t1".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "call-1".into(),
                    content: vec![ContentBlock::text("{\"port\":8080}")],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "read_file".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "a2".into(),
                role: Role::Assistant,
                content: vec![ContentBlock::text("The port is 8080.")],
                source: MessageSource::Model {
                    provider: "flowy".into(),
                    model: "AIPC-deepseek-v4-flash".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ]
    }

    fn record() -> SessionRecord {
        SessionRecord {
            id: "session-1".into(),
            title: "config".into(),
            titled: true,
            updated_at: 42,
            status: TurnState::Completed,
            messages: tool_history(),
            todos: Vec::new(),
            origin: SessionOrigin::Unknown,
            workspace: None,
            delivery_commits: Vec::new(),
            ..SessionRecord::default()
        }
    }

    #[test]
    fn tool_arguments_and_pairing_survive_a_round_trip() {
        let scratch = Scratch::new("roundtrip");
        let mut index = SessionIndex {
            active: Some("session-1".into()),
            ..SessionIndex::default()
        };
        index.upsert(record());
        index.save(&scratch.0).unwrap();

        let restored = SessionIndex::load(&scratch.0).unwrap();
        assert_eq!(restored.active.as_deref(), Some("session-1"));
        let session = restored.get("session-1").unwrap();
        assert_eq!(session, &record());
        let Message { content, .. } = &session.messages[1];
        let ContentBlock::ToolCall { arguments, .. } = &content[1] else {
            panic!("tool call block missing after restore");
        };
        assert_eq!(arguments, r#"{"path":"config/app.json","limit":10}"#);
        let ContentBlock::ToolResult {
            tool_call_id,
            is_error,
            ..
        } = &session.messages[2].content[0]
        else {
            panic!("tool result block missing after restore");
        };
        assert_eq!(tool_call_id, "call-1");
        assert_eq!(*is_error, Some(false));
    }

    #[test]
    fn missing_file_is_an_empty_index_not_an_error() {
        let scratch = Scratch::new("missing");
        let index = SessionIndex::load(&scratch.0).unwrap();
        assert_eq!(index.sessions, Vec::new());
        assert!(index.active.is_none());
    }

    #[test]
    fn upsert_replaces_and_orders_by_updated_at() {
        let mut index = SessionIndex::default();
        let mut older = record();
        older.id = "older".into();
        older.updated_at = 1;
        let mut newer = record();
        newer.id = "newer".into();
        newer.updated_at = 2;
        index.upsert(older);
        index.upsert(newer);
        assert_eq!(index.sessions[0].id, "newer");

        let mut updated = record();
        updated.id = "older".into();
        updated.title = "renamed".into();
        updated.updated_at = 3;
        index.upsert(updated);
        assert_eq!(index.sessions.len(), 2);
        assert_eq!(index.get("older").unwrap().title, "renamed");
    }

    #[test]
    fn corrupted_history_is_reported_not_silently_reset() {
        let scratch = Scratch::new("corrupt");
        let dir = scratch.0.join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("history.json"), b"{broken").unwrap();
        assert!(SessionIndex::load(&scratch.0).is_err());
    }

    #[test]
    fn legacy_sessions_have_unknown_origin_and_no_delivery_authority() {
        let record: SessionRecord =
            serde_json::from_str(r#"{"id":"old-session","messages":[]}"#)
                .unwrap();
        assert_eq!(record.origin, SessionOrigin::Unknown);
        assert!(record.workspace.is_none());
        assert_eq!(record.delivery_commits, Vec::new());
        let result: ContentBlock = serde_json::from_str(
            r#"{"type":"tool-result","tool_call_id":"old-call","content":[],"is_error":false}"#,
        ).unwrap();
        assert!(matches!(
            result,
            ContentBlock::ToolResult { artifact: None, .. }
        ));
    }

    #[test]
    fn root_session_id_defaults_to_self_and_omits_when_none() {
        let root_record = SessionRecord {
            id: "s-root".into(),
            ..SessionRecord::default()
        };
        assert_eq!(root_record.effective_root_session_id(), "s-root");
        let serialized = serde_json::to_string(&root_record).unwrap();
        assert!(!serialized.contains("root_session_id"));

        let child_record = SessionRecord {
            id: "s-child".into(),
            root_session_id: Some("s-root".into()),
            ..SessionRecord::default()
        };
        assert_eq!(child_record.effective_root_session_id(), "s-root");
        let roundtrip: SessionRecord = serde_json::from_str(
            &serde_json::to_string(&child_record).unwrap(),
        )
        .unwrap();
        assert_eq!(roundtrip.root_session_id.as_deref(), Some("s-root"));
    }

    #[test]
    fn multi_object_work_contract_and_pending_cards_roundtrip_compatibly() {
        use super::{
            DisambiguationOption, FactEntry, FactStatus, ObjectVerifyState,
            PendingCard, StopHandoffManifest, TrackedObject, TrackedObjectKind,
            WorkContract,
        };
        use std::collections::BTreeMap;

        // Legacy WorkContract JSON without `objects` must deserialize cleanly.
        let legacy: WorkContract = serde_json::from_str(
            r#"{"revision":2,"min_slides":3,"pinned_facts":{"quote":"30万"}}"#,
        )
        .unwrap();
        assert_eq!(legacy.revision, 2);
        assert_eq!(legacy.objects, Vec::new());

        let mut ppt_overrides = BTreeMap::new();
        ppt_overrides.insert(
            "date".to_owned(),
            FactEntry {
                value: "2026-12-02".to_owned(),
                status: FactStatus::Confirmed,
                updated_at_ms: 10,
            },
        );
        ppt_overrides.insert(
            "quote".to_owned(),
            FactEntry {
                value: "35万".to_owned(),
                status: FactStatus::PendingProposal,
                updated_at_ms: 11,
            },
        );
        let contract = WorkContract {
            revision: 3,
            required_items: Vec::new(),
            min_slides: Some(3),
            pinned_facts: BTreeMap::from([
                ("quote".to_owned(), "30万".to_owned()),
                ("date".to_owned(), "2026-11-27".to_owned()),
            ]),
            objects: vec![
                TrackedObject {
                    object_id: "obj-ppt-1".to_owned(),
                    kind: TrackedObjectKind::Deliverable,
                    filename: Some("deck.pptx".to_owned()),
                    extension: "pptx".to_owned(),
                    anchor_summary: "deck.pptx · 2026-12-02".to_owned(),
                    overrides: ppt_overrides,
                    verify_state: ObjectVerifyState::Passed {
                        report_id: "rep-1".to_owned(),
                        revision: 3,
                    },
                },
                TrackedObject {
                    object_id: "obj-rec-1".to_owned(),
                    kind: TrackedObjectKind::Record,
                    filename: None,
                    extension: "md".to_owned(),
                    anchor_summary: "会议记录".to_owned(),
                    overrides: BTreeMap::new(),
                    verify_state: ObjectVerifyState::Unverified,
                },
            ],
        };
        assert_eq!(contract.writable_deliverables().len(), 1);
        let facts = contract.confirmed_facts_for("obj-ppt-1");
        assert_eq!(facts.get("date").map(String::as_str), Some("2026-12-02"));
        assert_eq!(
            facts.get("quote").map(String::as_str),
            Some("30万"),
            "PendingProposal must never override confirmed quote"
        );

        let record = SessionRecord {
            id: "s-multi".to_owned(),
            status: TurnState::WaitingForUser,
            work_contract: Some(contract),
            pending_cards: vec![PendingCard::Disambiguation {
                card_id: "card-1".to_owned(),
                created_at_ms: 100,
                prompt: "把刚才那份的报价改成 32 万元。".to_owned(),
                impact_boundary: "只改所选，其余保持原值".to_owned(),
                options: vec![DisambiguationOption {
                    object_id: "obj-ppt-1".to_owned(),
                    label: "deck.pptx".to_owned(),
                    anchor_summary: "deck.pptx · 2026-12-02".to_owned(),
                    extension: "pptx".to_owned(),
                }],
                allow_multi: true,
                dispatch_receipt_id: None,
                submission: None,
            }],
            last_stop_handoff: Some(StopHandoffManifest {
                input_revision: 3,
                command_summary: "cancelled".to_owned(),
                modified_files: vec!["deck.pptx".to_owned()],
                verified_effects: Vec::new(),
                pending_checks: vec!["deck.pptx".to_owned()],
                rollback_hint: "retry or restore".to_owned(),
            }),
            ..SessionRecord::default()
        };
        assert!(!record.status.is_busy());
        assert!(TurnState::Stopping.is_busy());
        let decoded: SessionRecord =
            serde_json::from_str(&serde_json::to_string(&record).unwrap())
                .unwrap();
        assert_eq!(decoded, record);
    }

    #[test]
    fn message_dispatch_receipt_id_round_trips_and_omits_when_none() {
        let legacy = Message {
            id: "u0".into(),
            role: Role::User,
            content: vec![ContentBlock::text("hi")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        let encoded_none = serde_json::to_string(&legacy).unwrap();
        assert!(
            !encoded_none.contains("dispatch_receipt_id"),
            "None dispatch_receipt_id must be skipped in JSON: {encoded_none}"
        );
        assert!(
            !encoded_none.contains("turn_id"),
            "None turn_id must be skipped in JSON: {encoded_none}"
        );
        let decoded_legacy: Message =
            serde_json::from_str(&encoded_none).unwrap();
        assert_eq!(decoded_legacy.dispatch_receipt_id, None);
        assert_eq!(decoded_legacy.turn_id, None);

        let mut stamped = legacy;
        stamped.dispatch_receipt_id = Some("rcpt-42".into());
        stamped.turn_id = Some("turn-uuid-42".into());
        let encoded_some = serde_json::to_string(&stamped).unwrap();
        assert!(encoded_some.contains("\"dispatch_receipt_id\":\"rcpt-42\""));
        assert!(encoded_some.contains("\"turn_id\":\"turn-uuid-42\""));
        let decoded: Message = serde_json::from_str(&encoded_some).unwrap();
        assert_eq!(decoded.dispatch_receipt_id.as_deref(), Some("rcpt-42"));
        assert_eq!(decoded.turn_id.as_deref(), Some("turn-uuid-42"));
    }

    #[test]
    fn turn_usage_index_distinguishes_empty_legacy_partial_and_ready() {
        use super::SessionTurnTracking;

        let empty = SessionRecord::default();
        let empty_idx = empty.turn_usage_index();
        assert_eq!(empty_idx.tracking, SessionTurnTracking::Empty);
        assert_eq!(empty_idx.total_turns, 0);

        // Legacy history with tool calls/results has 1 user turn and 0 tracked turn_ids.
        let legacy = record();
        let legacy_idx = legacy.turn_usage_index();
        assert_eq!(legacy_idx.tracking, SessionTurnTracking::UntrackedLegacy);
        assert_eq!(legacy_idx.total_turns, 1);
        assert_eq!(legacy_idx.untracked_turn_count, 1);
        assert_eq!(legacy_idx.tracked_turn_ids.len(), 0);

        // Appending one tracked turn yields Partial.
        let mut mixed = legacy;
        mixed.messages.push(Message {
            id: "u2".into(),
            role: Role::User,
            content: vec![ContentBlock::text("follow up")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: Some("turn-2".into()),
            submission: None,
        });
        let mixed_idx = mixed.turn_usage_index();
        assert_eq!(mixed_idx.tracking, SessionTurnTracking::Partial);
        assert_eq!(mixed_idx.total_turns, 2);
        assert_eq!(mixed_idx.untracked_turn_count, 1);
        assert_eq!(mixed_idx.tracked_turn_ids, vec!["turn-2"]);
        assert_eq!(mixed_idx.latest_turn_id(), Some("turn-2"));

        // Fresh session with all turns tracked yields Ready.
        let tracked = SessionRecord {
            id: "s-ready".into(),
            messages: vec![
                Message {
                    id: "u1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("q1")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some("turn-a".into()),
                    submission: None,
                },
                Message {
                    id: "t1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_call_id: "c1".into(),
                        content: vec![ContentBlock::text("ok")],
                        is_error: Some(false),
                        artifact: None,
                    }],
                    source: MessageSource::Tool {
                        tool: "read_file".into(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
                Message {
                    id: "u2".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("q2")],
                    source: MessageSource::CardResume,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some("turn-b".into()),
                    submission: None,
                },
            ],
            ..SessionRecord::default()
        };
        let ready_idx = tracked.turn_usage_index();
        assert_eq!(ready_idx.tracking, SessionTurnTracking::Ready);
        assert_eq!(ready_idx.total_turns, 2);
        assert_eq!(ready_idx.untracked_turn_count, 0);
        assert_eq!(ready_idx.tracked_turn_ids, vec!["turn-a", "turn-b"]);
        assert_eq!(ready_idx.latest_turn_id(), Some("turn-b"));
    }

    #[test]
    fn merge_records_orders_multi_turn_router_and_worker_chronologically() {
        use super::{SessionRole, SessionTurnUsageIndex};

        let t1 = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            1_764_680_001,
            0,
        ))
        .to_string();
        let w1 = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            1_764_680_002,
            0,
        ))
        .to_string();
        let t2 = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            1_764_680_003,
            0,
        ))
        .to_string();

        // Turn 1 on Router dispatches a Worker, then Turn 2 on Router replies directly.
        // Passing [router, worker] must still sort [t1, w1, t2] so latest_turn_id == t2.
        let router = SessionRecord {
            id: "router-1".into(),
            role: SessionRole::Router,
            updated_at: 1_764_680_003_000,
            messages: vec![
                Message {
                    id: "u1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("dispatch task")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(t1.clone()),
                    submission: None,
                },
                Message {
                    id: "u2".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("quick follow-up")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(t2.clone()),
                    submission: None,
                },
            ],
            ..SessionRecord::default()
        };
        let worker = SessionRecord {
            id: "worker-1".into(),
            role: SessionRole::Worker,
            root_session_id: Some("router-1".into()),
            updated_at: 1_764_680_002_000,
            messages: vec![Message {
                id: "w1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("worker brief")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some(w1.clone()),
                submission: None,
            }],
            ..SessionRecord::default()
        };

        let merged = SessionTurnUsageIndex::merge_records([&router, &worker]);
        assert_eq!(merged.tracked_turn_ids, vec![t1, w1, t2.clone()]);
        assert_eq!(merged.latest_turn_id(), Some(t2.as_str()));

        // Non-UUIDv7 custom IDs fall back cleanly to (record.updated_at, encounter_order).
        let older_worker = SessionRecord {
            id: "worker-legacy-id".into(),
            updated_at: 1_000,
            messages: vec![Message {
                id: "w-old".into(),
                role: Role::User,
                content: vec![ContentBlock::text("old")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some("custom-worker-turn".into()),
                submission: None,
            }],
            ..SessionRecord::default()
        };
        let newer_router = SessionRecord {
            id: "router-legacy-id".into(),
            updated_at: 2_000,
            messages: vec![Message {
                id: "r-new".into(),
                role: Role::User,
                content: vec![ContentBlock::text("new")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some("custom-router-turn".into()),
                submission: None,
            }],
            ..SessionRecord::default()
        };
        let fallback = SessionTurnUsageIndex::merge_records([
            &newer_router,
            &older_worker,
        ]);
        assert_eq!(
            fallback.tracked_turn_ids,
            vec!["custom-worker-turn", "custom-router-turn"]
        );
        assert_eq!(fallback.latest_turn_id(), Some("custom-router-turn"));
    }
}
