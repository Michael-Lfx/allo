//! Automation definitions and run records.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::schedule::TriggerSpec;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(
            Clone,
            Copy,
            Debug,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }

            pub fn parse(value: &str) -> Result<Self, uuid::Error> {
                Uuid::parse_str(value).map(Self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_type!(AutomationId);
id_type!(RunId);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Runs one independent agent with this prompt. It does not read the
    /// owning conversation's history; its result is written back afterwards.
    AgentTask { prompt: String },
    /// Tells the user in the owning conversation.
    Reminder { text: String },
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    #[default]
    Read,
    Write,
}

impl Access {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            _ => None,
        }
    }
}

/// Why an automation is not running. `None` on the automation means it is
/// enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PausedReason {
    /// The user paused it; only the user resumes it.
    User,
    /// Its conversation was archived; un-archiving resumes it.
    Archived,
    /// Its prompt or access changed after the user confirmed it. It does not
    /// run until the user confirms again.
    Unconfirmed,
}

impl PausedReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Archived => "archived",
            Self::Unconfirmed => "unconfirmed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "archived" => Some(Self::Archived),
            "unconfirmed" => Some(Self::Unconfirmed),
            _ => None,
        }
    }
}

/// The authorisation the user confirmed.
///
/// Saved when the automation is confirmed, and again after its prompt or
/// access changed. Scheduled runs are allowed to the extent of this snapshot
/// and never ask again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Digest of the prompt (or reminder text) that was confirmed.
    pub prompt_digest: String,
    pub access: Access,
    pub confirmed_at_ms: i64,
    /// Absent in legacy grants, which cannot prove full completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_run_id: Option<RunId>,
    /// Result cards through this SQLite insertion sequence are obsolete.
    #[serde(default)]
    pub(crate) retry_floor: i64,
    /// Missing for pre-recovery definitions, including migrated grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoveryGrant>,
}

/// The explicit same-day policy, scoped to the definition shown to the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryGrant {
    pub trigger: TriggerSpec,
    pub timezone: String,
    pub context_scope_json: Option<String>,
    pub conversation_id: String,
    pub action: Action,
    pub automation_id: AutomationId,
}

impl Grant {
    /// Snapshots what the user is confirming now.
    pub fn confirm(action: &Action, access: Access, now_ms: i64) -> Self {
        Self {
            prompt_digest: digest(action.text()),
            access,
            confirmed_at_ms: now_ms,
            recovery: None,
            trial_run_id: None,
            retry_floor: 0,
        }
    }

    /// Whether this confirmation still covers the action as it is now. A
    /// changed prompt or access does not.
    pub fn covers(&self, action: &Action, access: Access) -> bool {
        self.access == access && self.prompt_digest == digest(action.text())
    }
}

/// FNV-1a, 64 bit. Stable across Rust versions, which a stored digest needs.
fn digest(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.trim().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

impl Action {
    /// The prompt or reminder text.
    pub fn text(&self) -> &str {
        match self {
            Self::AgentTask { prompt } => prompt,
            Self::Reminder { text } => text,
        }
    }
}

/// What the model tools and the page editor submit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationInput {
    pub title: String,
    pub action: Action,
    pub trigger: TriggerSpec,
    #[serde(default)]
    pub access: Access,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Automation {
    pub id: AutomationId,
    /// The Router conversation that created it. Results are written back
    /// there.
    pub conversation_id: String,
    pub title: String,
    pub action: Action,
    pub trigger: TriggerSpec,
    pub access: Access,
    pub enabled: bool,
    /// Why it is paused. Always `Some` when `enabled` is false and always
    /// `None` when it is true.
    #[serde(default)]
    pub paused_reason: Option<PausedReason>,
    /// The confirmed authorisation. `None` until the user confirms.
    #[serde(default, serialize_with = "public_grant")]
    pub grant: Option<Grant>,
    pub next_run_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Durable opaque host `TurnScope` serialized at creation. The automation
    /// library does not interpret it; the agent validates it before execution.
    #[serde(default, skip_serializing)]
    pub context_scope_json: Option<String>,
    /// Host-only identity. Retained across revocation and definition edits.
    #[serde(skip)]
    pub owner_key: Option<String>,
}

// The host persists Grant independently. Public automation DTOs must
// not re-expose opaque scope or recovery authority through that snapshot.
#[expect(
    clippy::ref_option,
    reason = "serde serialize_with borrows the field as declared"
)]
fn public_grant<S: serde::Serializer>(
    grant: &Option<Grant>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    grant
        .as_ref()
        .map(|grant| Grant {
            prompt_digest: grant.prompt_digest.clone(),
            access: grant.access,
            confirmed_at_ms: grant.confirmed_at_ms,
            trial_run_id: None,
            retry_floor: 0,
            recovery: None,
        })
        .serialize(serializer)
}

impl Automation {
    /// Authorization changes advance the revision even within one clock tick.
    pub(crate) fn same_review(&self, other: &Self) -> bool {
        self.updated_at_ms == other.updated_at_ms && self.same_authority(other)
    }
    /// Display names and the advancing cursor do not confer authority.
    /// Compare the entire grant, including any host trial binding.
    pub(crate) fn same_authority(&self, other: &Self) -> bool {
        self.id == other.id
            && self.owner_key == other.owner_key
            && self.enabled == other.enabled
            && self.paused_reason == other.paused_reason
            && self.grant == other.grant
            && self.action == other.action
            && self.trigger == other.trigger
            && self.access == other.access
            && self.context_scope_json == other.context_scope_json
            && self.conversation_id == other.conversation_id
    }

    /// A digest alone must never turn a legacy grant into recovery consent.
    pub fn recovery_timezone(&self) -> Option<&str> {
        let grant = self.grant.as_ref()?;
        let policy = grant.recovery.as_ref()?;
        let zone = policy.timezone.parse::<chrono_tz::Tz>().ok()?;
        if policy.automation_id != self.id {
            return None;
        }
        (self.enabled
            && self.paused_reason.is_none()
            && self.access == Access::Read
            && grant.covers(&self.action, self.access)
            && policy.conversation_id == self.conversation_id
            && policy.context_scope_json == self.context_scope_json
            && policy.action == self.action
            && policy.trigger == self.trigger
            && !matches!(self.trigger, TriggerSpec::Calendar(rule) if rule.time_zone != zone))
            .then_some(policy.timezone.as_str())
    }

    pub(crate) fn authorized(&self, key: Option<&str>) -> bool {
        key.is_some()
            && self.owner_key.as_deref() == key
            && self
                .grant
                .as_ref()
                .is_some_and(|g| g.covers(&self.action, self.access))
    }

    pub fn input(&self) -> AutomationInput {
        AutomationInput {
            title: self.title.clone(),
            action: self.action.clone(),
            trigger: self.trigger,
            access: self.access,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed,
    /// The app stopped while the run was in progress. Not retried.
    Interrupted,
    Cancelled,
    /// The same automation was still running when this occurrence was due.
    Skipped,
    /// The app was not running when this occurrence was due. Not run later.
    Missed,
}

impl RunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
            Self::Missed => "missed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Running,
            Self::Succeeded,
            Self::Failed,
            Self::Interrupted,
            Self::Cancelled,
            Self::Skipped,
            Self::Missed,
        ]
        .into_iter()
        .find(|status| status.as_str() == value)
    }

    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Running)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: RunId,
    pub automation_id: AutomationId,
    pub status: RunStatus,
    /// Worker that executed the run; `None` for reminders and occurrences
    /// that did not run.
    pub work_id: Option<String>,
    pub created_at_ms: i64,
    pub started_at_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
    pub error: Option<String>,
    /// What the run produced. Written back to the conversation once.
    #[serde(default)]
    pub output: Option<String>,
    /// When the result was written back to the conversation. `None` means
    /// not yet.
    #[serde(default)]
    pub delivered_at_ms: Option<i64>,
    /// Original scheduled instant, independent of claim or execution time.
    #[serde(default)]
    pub scheduled_at_ms: Option<i64>,
    /// Original rule for reconstructing ranges even after an edit.
    #[serde(default)]
    pub scheduled_trigger: Option<TriggerSpec>,
    /// Inclusive final instant for a compacted range of missed dates.
    #[serde(default)]
    pub last_scheduled_at_ms: Option<i64>,
    #[serde(default = "single_occurrence")]
    pub occurrence_count: u64,
    #[serde(default)]
    pub previous_run_id: Option<RunId>,
}

const fn single_occurrence() -> u64 {
    1
}

impl Run {
    /// A run starts as soon as it is created.
    pub fn started(automation_id: AutomationId, now_ms: i64) -> Self {
        Self {
            id: RunId::generate(),
            automation_id,
            status: RunStatus::Running,
            work_id: None,
            created_at_ms: now_ms,
            started_at_ms: Some(now_ms),
            finished_at_ms: None,
            error: None,
            output: None,
            delivered_at_ms: None,
            scheduled_at_ms: None,
            scheduled_trigger: None,
            last_scheduled_at_ms: None,
            occurrence_count: 1,
            previous_run_id: None,
        }
    }

    /// An occurrence that did not run (`Skipped` or `Missed`). It is final
    /// at once.
    pub fn not_run(
        automation_id: AutomationId,
        status: RunStatus,
        now_ms: i64,
    ) -> Self {
        Self {
            id: RunId::generate(),
            automation_id,
            status,
            work_id: None,
            created_at_ms: now_ms,
            started_at_ms: None,
            finished_at_ms: Some(now_ms),
            error: None,
            output: None,
            delivered_at_ms: None,
            scheduled_at_ms: None,
            scheduled_trigger: None,
            last_scheduled_at_ms: None,
            occurrence_count: 1,
            previous_run_id: None,
        }
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
