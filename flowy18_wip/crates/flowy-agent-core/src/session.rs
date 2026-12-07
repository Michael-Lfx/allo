//! Structured session history owned by the host.
//!
//! The previous index stored only display lines, so tool arguments were lost on
//! restore (`{"target": ...}` was synthesized). This store keeps whole
//! [`Message`] values, including raw tool-call argument strings and tool-result
//! pairing, so a restored session can be sent to a model unchanged.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::invocation_telemetry::{
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, MAX_SESSION_TELEMETRY_RECORDS,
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

/// Live runtime overlay supplied by `AgentHandle` when building a
/// [`SessionTurnUsageIndex`].
///
/// Active turns come strictly from live `RunFence`, live in-memory
/// deferred-terminal status, and sidecar-title ownership (never stale persisted
/// `TurnState::Running`).
#[derive(Clone, Copy, Debug, Default)]
pub struct TurnUsageRuntimeContext<'a> {
    /// Session IDs currently holding a live `RunFence` ticket.
    pub active_session_ids: Option<&'a HashSet<String>>,
    /// Root session IDs whose sidecar `generate_title` call (bound to `T#1`)
    /// is currently in flight.
    pub title_in_flight_session_ids: Option<&'a HashSet<String>>,
    /// Per-session live in-flight Flowy LLM call counts grouped by `turn_id`
    /// before turn completion drains them into `SessionRecord::telemetry`.
    pub live_llm_calls_by_session:
        Option<&'a HashMap<String, BTreeMap<String, usize>>>,
}

/// Counts `Flowy` provider LLM invocations grouped by trimmed non-empty
/// `turn_id` across a slice of telemetry records.
#[must_use]
pub fn count_flowy_llm_calls_by_turn(
    records: &[InvocationTelemetryRecord],
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for entry in records {
        if !is_flowy_llm_telemetry(entry) {
            continue;
        }
        if let Some(turn_id) = entry
            .turn_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            *counts.entry(turn_id.to_owned()).or_insert(0) += 1;
        }
    }
    counts
}

fn is_flowy_llm_telemetry(entry: &InvocationTelemetryRecord) -> bool {
    entry.kind == InvocationTelemetryKind::LlmCall
        && entry
            .provider
            .as_deref()
            .is_some_and(|provider| provider.eq_ignore_ascii_case("flowy"))
}

/// Summary of persisted turn IDs across one or more [`SessionRecord`]s so
/// Single-Session Board views can query `/credits/usageByTurn` honestly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionTurnUsageIndex {
    pub total_turns: usize,
    pub tracked_turn_ids: Vec<String>,
    pub untracked_turn_count: usize,
    pub tracking: SessionTurnTracking,
    /// Tracked turn IDs currently executing (either holding a live `RunFence`
    /// on a Router/Worker or awaiting a `T#1`-bound `generate_title` call).
    pub active_turn_ids: BTreeSet<String>,
    /// Local observed Flowy LLM call counts per tracked `turn_id` (merging
    /// persisted `SessionRecord::telemetry` and live in-flight telemetry).
    pub observed_llm_calls: BTreeMap<String, usize>,
    /// Settled tracked turn IDs associated with a stopped/errored session or
    /// aborted/errored Flowy LLM call that may settle on the cloud with delay.
    pub aborted_or_errored_turn_ids: BTreeSet<String>,
}

impl SessionTurnUsageIndex {
    #[must_use]
    pub fn latest_turn_id(&self) -> Option<&str> {
        self.tracked_turn_ids.last().map(String::as_str)
    }

    #[must_use]
    pub fn is_turn_active(&self, turn_id: &str) -> bool {
        self.active_turn_ids.contains(turn_id)
    }

    #[must_use]
    pub fn observed_calls_for_turn(&self, turn_id: &str) -> usize {
        self.observed_llm_calls.get(turn_id).copied().unwrap_or(0)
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
        Self::merge_records_with_runtime(
            records,
            TurnUsageRuntimeContext::default(),
        )
    }

    /// Runtime-aware variant of [`Self::merge_records`] that populates
    /// [`Self::active_turn_ids`], [`Self::observed_llm_calls`], and
    /// [`Self::aborted_or_errored_turn_ids`] without trusting stale persisted
    /// `record.status.is_busy()`.
    #[must_use]
    pub fn merge_records_with_runtime<'a>(
        records: impl IntoIterator<Item = &'a SessionRecord>,
        runtime: TurnUsageRuntimeContext<'_>,
    ) -> Self {
        let mut total_turns = 0_usize;
        let mut untracked_turn_count = 0_usize;
        let mut seen = BTreeSet::new();
        let mut entries: Vec<(u64, Option<[u8; 16]>, usize, String)> =
            Vec::new();
        let mut active_turn_ids = BTreeSet::new();
        let mut observed_llm_calls: BTreeMap<String, usize> = BTreeMap::new();
        let mut aborted_or_errored_turn_ids = BTreeSet::new();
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

            let session_active = runtime
                .active_session_ids
                .is_some_and(|set| set.contains(&record.id));
            if session_active
                && let Some(latest) = record.latest_tracked_turn_id()
            {
                active_turn_ids.insert(latest.to_owned());
            }
            if runtime
                .title_in_flight_session_ids
                .is_some_and(|set| set.contains(&record.id))
                && let Some(first) = record.first_tracked_turn_id()
            {
                active_turn_ids.insert(first.to_owned());
            }

            if !session_active
                && (matches!(
                    record.status,
                    TurnState::Stopped | TurnState::Error { .. }
                ) || record.status.is_busy())
                && let Some(latest) = record.latest_tracked_turn_id()
            {
                aborted_or_errored_turn_ids.insert(latest.to_owned());
            }

            let mut record_counts =
                count_flowy_llm_calls_by_turn(&record.telemetry);
            for entry in &record.telemetry {
                if is_flowy_llm_telemetry(entry)
                    && matches!(
                        entry.status,
                        InvocationTelemetryStatus::Aborted
                            | InvocationTelemetryStatus::Error
                    )
                    && let Some(tid) = entry
                        .turn_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                {
                    aborted_or_errored_turn_ids.insert(tid.to_owned());
                }
            }
            if let Some(live_counts) = runtime
                .live_llm_calls_by_session
                .and_then(|map| map.get(&record.id))
            {
                for (tid, &count) in live_counts {
                    record_counts
                        .entry(tid.clone())
                        .and_modify(|cur| *cur = (*cur).max(count))
                        .or_insert(count);
                }
            }
            for (tid, count) in record_counts {
                *observed_llm_calls.entry(tid).or_insert(0) += count;
            }
        }
        observed_llm_calls.retain(|tid, _| seen.contains(tid));
        aborted_or_errored_turn_ids
            .retain(|tid| seen.contains(tid) && !active_turn_ids.contains(tid));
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
            active_turn_ids,
            observed_llm_calls,
            aborted_or_errored_turn_ids,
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
        crate::types::MessageSource::AutomationResult(..)
        | crate::types::MessageSource::Reminder { .. }
        | crate::types::MessageSource::Model { .. }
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

    /// Returns the first billable message's trimmed non-empty `turn_id` (`T#1`).
    #[must_use]
    pub fn first_tracked_turn_id(&self) -> Option<&str> {
        self.messages.iter().find_map(|message| {
            is_billable_turn_message(message).then_some(())?;
            message
                .turn_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
    }

    /// Returns the most recent billable message's trimmed non-empty `turn_id`.
    #[must_use]
    pub fn latest_tracked_turn_id(&self) -> Option<&str> {
        self.messages.iter().rev().find_map(|message| {
            is_billable_turn_message(message).then_some(())?;
            message
                .turn_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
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

/// Current on-disk schema version written to `sessions/history.json`.
pub const CURRENT_HISTORY_SCHEMA_VERSION: u32 = 1;

const fn default_history_schema_version() -> u32 {
    CURRENT_HISTORY_SCHEMA_VERSION
}

/// The whole session file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIndex {
    #[serde(default = "default_history_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_history_schema_version")]
    pub min_reader_version: u32,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
}

impl Default for SessionIndex {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_HISTORY_SCHEMA_VERSION,
            min_reader_version: CURRENT_HISTORY_SCHEMA_VERSION,
            active: None,
            sessions: Vec::new(),
        }
    }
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
        let index: Self = serde_json::from_slice(&bytes).map_err(|error| {
            let error = io::Error::new(io::ErrorKind::InvalidData, error);
            log_storage_error("parse structured history", &path, &error);
            error
        })?;
        if index.min_reader_version > CURRENT_HISTORY_SCHEMA_VERSION {
            let error = io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "structured history requires reader version {} (supported <= {})",
                    index.min_reader_version, CURRENT_HISTORY_SCHEMA_VERSION
                ),
            );
            log_storage_error(
                "check structured history schema version",
                &path,
                &error,
            );
            return Err(error);
        }
        Ok(index)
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
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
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
    use super::*;
    use crate::invocation_telemetry::{
        InvocationTelemetryKind, InvocationTelemetryStatus,
    };
    use crate::types::{ContentBlock, MessageSource, Role};
    use std::time::{SystemTime, UNIX_EPOCH};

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
            if self.0.exists() {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn save_writes_compact_json_and_roundtrips_legacy_pretty_identically() {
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
                telemetry: vec![
                    InvocationTelemetryRecord {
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
                    },
                    InvocationTelemetryRecord {
                        kind: InvocationTelemetryKind::ToolCall,
                        status: InvocationTelemetryStatus::Ok,
                        turn_index: 0,
                        turn_id: Some("t-1".into()),
                        tool_call_id: Some("call-1".into()),
                        tool_name: Some("read_file".into()),
                        started_at_ms: 1_765_000_001_000,
                        duration_ms: Some(18),
                        ttft_ms: None,
                        model_id: None,
                        provider: None,
                        request_id: None,
                        http_status: None,
                        error_code: None,
                        stop_reason: None,
                        input_tokens: None,
                        output_tokens: None,
                        cache_read_tokens: None,
                        cache_write_tokens: None,
                        is_sidecar: false,
                    },
                ],
                messages: vec![
                    Message {
                        id: "m-1".into(),
                        role: Role::User,
                        content: vec![ContentBlock::text("line 1\nline 2")],
                        source: MessageSource::User,
                        display_text: None,
                        dispatch_receipt_id: None,
                        turn_id: Some("t-1".into()),
                        submission: None,
                    },
                    Message {
                        id: "m-2".into(),
                        role: Role::Assistant,
                        content: vec![
                            ContentBlock::text("Inspecting report"),
                            ContentBlock::ToolCall {
                                id: "call-1".into(),
                                name: "read_file".into(),
                                arguments:
                                    r#"{"path":"reports/q4.md","strict":true}"#
                                        .into(),
                            },
                        ],
                        source: MessageSource::Model {
                            provider: "openai".into(),
                            model: "gpt-test".into(),
                        },
                        display_text: None,
                        dispatch_receipt_id: None,
                        turn_id: None,
                        submission: None,
                    },
                    Message {
                        id: "m-3".into(),
                        role: Role::User,
                        content: vec![ContentBlock::ToolResult {
                            tool_call_id: "call-1".into(),
                            content: vec![ContentBlock::text(
                                "status=ok\nrevenue=1428500",
                            )],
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
                        id: "m-4".into(),
                        role: Role::Assistant,
                        content: vec![ContentBlock::text("reply body")],
                        source: MessageSource::Model {
                            provider: "openai".into(),
                            model: "gpt-test".into(),
                        },
                        display_text: None,
                        dispatch_receipt_id: None,
                        turn_id: None,
                        submission: None,
                    },
                ],
                ..SessionRecord::default()
            }],
            ..SessionIndex::default()
        };

        let path = SessionIndex::path(&root.0);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let pretty_bytes = serde_json::to_vec_pretty(&index).unwrap();
        assert!(pretty_bytes.contains(&b'\n'));
        fs::write(&path, &pretty_bytes).unwrap();
        let loaded_pretty = SessionIndex::load(&root.0).unwrap();

        index.save(&root.0).unwrap();
        let on_disk = fs::read(&path).unwrap();
        let expected_compact = serde_json::to_vec(&index).unwrap();
        assert!(
            !on_disk.contains(&b'\n'),
            "compact history.json must not contain formatting newlines"
        );
        assert_eq!(on_disk, expected_compact);
        assert!(on_disk.len() < pretty_bytes.len());

        let loaded_compact = SessionIndex::load(&root.0).unwrap();
        assert_eq!(loaded_compact, index);
        assert_eq!(loaded_compact, loaded_pretty);
    }
}
