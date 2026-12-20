//! Dirty-cached Visual Board snapshots and work-contract branch projections.

mod activity;
mod analytics;
mod branches;
mod calendar;
mod snapshot;
pub mod task_projection;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::path::Path;

use flowy_agent::{
    ChatLine, ReceiptState, ReportedContextUsage, RequiredDeliverable,
    SessionTurnUsageIndex, SubmissionOutcome, VerificationIssue,
    WorkAccessMode, WorkStatus,
};

pub use activity::{
    AgentActionKind, AgentLiveActivity, AgentPersonaRole, AgentStageTrack,
    ToolActivityGroup,
};
pub use activity::{classify_persona_role, project_agent_live_activity};
pub use analytics::{
    BoardKpiSummary, DailyActivityBucket, LocalActivityDay,
    LocalActivityPeriod, compute_daily_7d_in_tz,
};
pub use branches::project_session_branches;
pub use calendar::{
    LocalDateKey, civil_month_day_in_tz, is_older_than_7d_in_tz,
    local_days_ago, local_tz_offset_secs, matches_day_filter,
    normalize_epoch_ms, now_epoch_ms,
};
pub use snapshot::{
    BoardDataSource, project_board_snapshot,
    project_session_board_group_from_inputs,
};

use crate::clip_label;

/// Synthetic session group id used to surface unassigned queued/failed receipts.
pub const UNASSIGNED_QUEUE_SESSION_ID: &str = "unassigned-queue";

/// High-level deliverable format bucket for KPI visualization and file pills.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeliverableFormat {
    Sheet,
    Slides,
    Doc,
    Pdf,
    Markdown,
    CodeWeb,
    #[default]
    Other,
}

impl DeliverableFormat {
    #[must_use]
    pub fn from_path(path: &str) -> Self {
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("xlsx" | "xls" | "csv" | "tsv" | "ods") => Self::Sheet,
            Some("pptx" | "ppt" | "key" | "odp") => Self::Slides,
            Some("docx" | "doc" | "rtf" | "odt") => Self::Doc,
            Some("pdf") => Self::Pdf,
            Some("md" | "markdown" | "txt") => Self::Markdown,
            Some(
                "html" | "htm" | "css" | "scss" | "less" | "js" | "mjs" | "cjs"
                | "ts" | "tsx" | "jsx" | "py" | "rs" | "go" | "java" | "kt"
                | "c" | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php"
                | "swift" | "json" | "yaml" | "yml" | "toml" | "xml" | "sql"
                | "sh" | "bash" | "ps1" | "vue" | "svelte",
            ) => Self::CodeWeb,
            _ => Self::Other,
        }
    }

    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Sheet => "XLSX",
            Self::Slides => "PPTX",
            Self::Doc => "DOCX",
            Self::Pdf => "PDF",
            Self::Markdown => "MD",
            Self::CodeWeb => "CODE",
            Self::Other => "FILE",
        }
    }
}

/// User-facing installed skill option pushed from `flowy-app` into Studio.
///
/// `id` uses the canonical `<owner_handle>/<slug>` invocation identity
/// expected by `flowy-agent`'s `/skill:<owner>/<slug>` protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillChip {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub argument_hint: Option<String>,
    pub official: bool,
}

/// Lifecycle phase for one branch inside a session flowchart.
#[derive(Clone, Debug, PartialEq)]
pub enum BranchPhase {
    /// Verification failed and awaits explicit two-step user confirmation.
    NeedsApproval {
        report_id: String,
        artifact_path: String,
        summary: String,
        issues: Vec<VerificationIssue>,
        semantic_hint: Option<String>,
        provenance_warnings: Vec<String>,
    },
    /// Durable delivery commit failed after turn completion; user can retry.
    DeliveryFailed,
    /// Actively running a turn or tool call.
    Running { step_label: String, percent: f32 },
    /// Deferred acceptance receipt tracked in `AcceptanceQueue`.
    Queued {
        receipt_id: String,
        state: ReceiptState,
    },
    /// Delivered and verified (or explicitly overridden with audit trail).
    Delivered {
        override_used: bool,
        hash_short: String,
        provenance_warnings: Vec<String>,
    },
    /// Idle conversation without pending deliverables.
    Idle,
}

impl BranchPhase {
    #[must_use]
    pub const fn is_blocker(&self) -> bool {
        matches!(
            self,
            Self::NeedsApproval { .. }
                | Self::DeliveryFailed
                | Self::Queued {
                    state: ReceiptState::Dead | ReceiptState::Quarantined,
                    ..
                }
        )
    }

    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(
            self,
            Self::Running { .. }
                | Self::Queued {
                    state: ReceiptState::Queued
                        | ReceiptState::Running
                        | ReceiptState::Retrying,
                    ..
                }
        )
    }
}

/// Localizable skill/stage label shown on board cards and flowchart nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillLabel {
    Key(&'static str),
    Literal(String),
}

impl SkillLabel {
    #[must_use]
    pub fn resolve<F: Fn(&str) -> String>(&self, t: F) -> String {
        match self {
            Self::Key(key) => t(key),
            Self::Literal(text) => text.clone(),
        }
    }
}

/// Read-only projection of a kernel `WorkStatus` contract for one work branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkContractProgress {
    pub work_id: String,
    pub contract_revision: Option<u32>,
    pub required_labels: Vec<String>,
    pub delivered_count: usize,
    pub missing_items: Vec<String>,
    pub outcome: Option<SubmissionOutcome>,
}

impl WorkContractProgress {
    #[must_use]
    pub fn from_status(status: &WorkStatus) -> Option<Self> {
        let has_contract = !status.required_items.is_empty()
            || !status.missing_items.is_empty()
            || !status.delivered_artifact_ids.is_empty();
        if !has_contract {
            return None;
        }
        Some(Self {
            work_id: status.work_id.clone(),
            contract_revision: status.contract_revision,
            required_labels: status
                .required_items
                .iter()
                .map(RequiredDeliverable::label)
                .collect(),
            delivered_count: status.delivered_artifact_ids.len(),
            missing_items: status.missing_items.clone(),
            outcome: status.outcome.clone(),
        })
    }
}

/// Lightweight local context statistics extracted from one agent's `ChatLine`s
/// so multi-agent context reports render lock-free without cloning raw histories.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentContextStats {
    pub message_count: usize,
    pub user_chars: usize,
    pub assistant_chars: usize,
    pub tool_chars: usize,
    pub tool_call_count: usize,
    pub snapshot_chars: usize,
    pub verification_count: usize,
    pub contract_item_count: usize,
    pub skill_mentions: Vec<String>,
    pub mcp_tools: Vec<String>,
    /// Latest provider-reported prompt context usage for this agent's own
    /// session (`None` until an LLM call reports non-zero input tokens).
    pub latest_reported_context: Option<ReportedContextUsage>,
}

/// Extracts honest local context usage stats from one agent's chat lines.
#[must_use]
pub fn extract_agent_context_stats(
    lines: &[ChatLine],
    contract: Option<&WorkContractProgress>,
) -> AgentContextStats {
    let mut stats = AgentContextStats {
        contract_item_count: contract.map_or(0, |c| {
            c.required_labels
                .len()
                .max(c.delivered_count + c.missing_items.len())
        }),
        ..AgentContextStats::default()
    };
    let mut skills = BTreeSet::new();
    let mut mcp_tools = BTreeSet::new();

    for line in lines {
        match line {
            ChatLine::User {
                text, submission, ..
            } => {
                stats.message_count += 1;
                stats.user_chars += text.chars().count();
                if let Some(sub) = submission {
                    for skill in &sub.skills {
                        let cleaned = skill.skill_id.trim();
                        if !cleaned.is_empty() {
                            skills.insert(cleaned.to_owned());
                        }
                    }
                }
                for token in text.split_whitespace() {
                    if let Some(raw) = token.strip_prefix("/skill:") {
                        let cleaned = raw
                            .trim_matches(|c: char| {
                                !c.is_alphanumeric()
                                    && c != '/'
                                    && c != '-'
                                    && c != '_'
                            })
                            .trim();
                        if !cleaned.is_empty() {
                            skills.insert(cleaned.to_owned());
                        }
                    }
                }
            }
            ChatLine::Assistant { text, .. }
            | ChatLine::ArtifactText { text }
            | ChatLine::AutomationResult { text, .. } => {
                stats.message_count += 1;
                stats.assistant_chars += text.chars().count();
            }
            ChatLine::Reasoning { text, .. } => {
                stats.assistant_chars += text.chars().count();
            }
            ChatLine::ToolCall { name, target, .. } => {
                stats.tool_call_count += 1;
                stats.tool_chars +=
                    name.chars().count() + target.chars().count();
                let trimmed_name = name.trim();
                if trimmed_name.starts_with("mcp__")
                    || trimmed_name.contains(':')
                {
                    mcp_tools.insert(trimmed_name.to_owned());
                } else if trimmed_name.to_ascii_lowercase().contains("skill") {
                    let t = target.trim();
                    if !t.is_empty() {
                        skills.insert(clip_label(t, 40));
                    }
                }
            }
            ChatLine::ToolResult { text, .. } | ChatLine::Tool { text } => {
                stats.tool_chars += text.chars().count();
            }
            ChatLine::Verification {
                artifact_path,
                semantic_hint,
                ..
            } => {
                stats.verification_count += 1;
                stats.snapshot_chars += artifact_path.chars().count()
                    + semantic_hint
                        .as_deref()
                        .map_or(0, |hint| hint.chars().count());
            }
            ChatLine::TaskReceipt { goal, .. } => {
                stats.snapshot_chars += goal.chars().count();
            }
            ChatLine::FileChange { path, .. } => {
                stats.snapshot_chars += path.chars().count();
            }
            ChatLine::FileChanges { files } => {
                stats.snapshot_chars += files
                    .iter()
                    .map(|file| file.path.chars().count())
                    .sum::<usize>();
            }
            ChatLine::Reminder { title, text } => {
                stats.assistant_chars +=
                    title.chars().count() + text.chars().count();
            }
            ChatLine::Status { text } => {
                stats.snapshot_chars += text.chars().count();
            }
            ChatLine::Artifact { artifact_id } => {
                stats.snapshot_chars += artifact_id.chars().count();
            }
        }
    }

    stats.skill_mentions = skills.into_iter().collect();
    stats.mcp_tools = mcp_tools.into_iter().collect();
    stats
}

/// Concise delegation summary for one child Worker owned by a Router session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChildWorkDelegation {
    pub session_id: String,
    pub title: String,
    pub access_mode: WorkAccessMode,
    pub state: flowy_agent::ChildWorkState,
    pub is_running: bool,
    pub has_blocker: bool,
    pub has_error: bool,
    pub updated_at: u64,
    pub deliverable_count: usize,
    pub status_hint: String,
    pub contract: Option<WorkContractProgress>,
    pub primary_deliverable_name: Option<String>,
    pub primary_deliverable_path: Option<String>,
    pub primary_error_code: Option<String>,
    pub context_stats: AgentContextStats,
    pub live_activity: AgentLiveActivity,
}

/// One visual flow branch inside a session swimlane / modal flowchart.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkBranchSummary {
    pub id: String,
    /// Owning session ID when projected from a child Worker onto a parent
    /// Router group (`None` means owned directly by `SessionBoardGroup.session_id`).
    pub owner_session_id: Option<String>,
    pub skill_label: SkillLabel,
    pub phase: BranchPhase,
    pub deliverable_name: String,
    pub deliverable_path: Option<String>,
    pub format: DeliverableFormat,
    /// True for unverified/uncontracted intermediate workspace file changes
    /// (`CodeWeb` or `Other`) moved into `SessionBoardGroup::workspace_changes`.
    pub is_workspace_change: bool,
    pub progress_pct: f32,
    pub detail: String,
    pub work_progress: Option<WorkContractProgress>,
}

/// Session-layered aggregation displayed on the Global Visual Board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionBoardGroup {
    pub session_id: String,
    pub title: String,
    pub workspace_name: Option<String>,
    pub workspace_display: String,
    pub updated_at: u64,
    pub pinned: bool,
    pub archived: bool,
    /// Effective full access for this session. Cold start and any tightened
    /// session stay false even when the persisted history was full access.
    pub full_access: bool,
    pub preview: Option<String>,
    pub assistant_summary: Option<String>,
    pub branches: Vec<WorkBranchSummary>,
    pub workspace_changes: Vec<WorkBranchSummary>,
    pub child_workers: Vec<ChildWorkDelegation>,
    /// Total formal branch count (retained without visual truncation).
    pub total_branch_count: usize,
    /// Total non-idle / file deliverable count across formal branches.
    pub total_file_count: usize,
    pub session_contract: Option<WorkContractProgress>,
    pub has_blocker: bool,
    pub has_error: bool,
    pub has_delivered: bool,
    pub is_running: bool,
    pub is_active: bool,
    /// Pre-truncation KPI contribution of this group so project-filtered views
    /// compute exact KPIs without re-reading kernel state.
    pub group_kpi: BoardKpiSummary,
    /// Local context estimation stats for the Router / root conversation itself.
    pub router_context_stats: AgentContextStats,
    /// Read-only live persona telemetry projected for the Router / direct turn.
    pub router_activity: AgentLiveActivity,
    /// Persisted `turn_id` coverage across the root session and its child Works.
    pub turn_usage_index: SessionTurnUsageIndex,
}

impl SessionBoardGroup {
    /// Synthetic bucket for receipts that are not yet attached to a real session.
    #[must_use]
    pub fn is_synthetic(&self) -> bool {
        self.session_id == UNASSIGNED_QUEUE_SESSION_ID
    }

    /// True when the session is non-archived, settled (neither blocked nor
    /// running), and has at least one formal delivered branch.
    #[must_use]
    pub const fn is_delivered_settled(&self) -> bool {
        !self.archived
            && !self.has_blocker
            && !self.is_running
            && self.has_delivered
    }

    /// True when any formal branch carries a deliverable file of format `fmt`.
    #[must_use]
    pub fn has_formal_format(&self, fmt: DeliverableFormat) -> bool {
        self.branches.iter().any(|b| {
            !b.is_workspace_change
                && b.deliverable_path.is_some()
                && b.format == fmt
        })
    }
}

/// Dirty-cached snapshot owned by `StudioPanel`.
///
/// Recomputed strictly when `AgentUpdate` or local project/approval changes
/// occur — never on idle 33ms pump ticks or inside `Render::render`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkBoardSnapshot {
    pub kpi: BoardKpiSummary,
    pub sessions: Vec<SessionBoardGroup>,
    pub daily_7d: Vec<DailyActivityBucket>,
    /// Up to 294 local calendar days (42 weeks) ending on today for heatmap & sparklines.
    pub daily_history: Vec<LocalActivityDay>,
    /// 12 local calendar weeks ending with the current week.
    pub weekly_12w: Vec<LocalActivityPeriod>,
    /// 12 local calendar months ending with the current month.
    pub monthly_12m: Vec<LocalActivityPeriod>,
    /// Ranked local skill & MCP invocation counts (`(name, count)`).
    pub skill_usage: Vec<(String, usize)>,
    /// 24-hour local activity histogram (`0..24`).
    pub rhythm_24h: [usize; 24],
    /// Local child Work permission breakdown (`ReadOnly` vs `ReadWrite`).
    pub readonly_works: usize,
    pub readwrite_works: usize,
    pub generated_at_ms: u64,
    pub tz_offset_secs: i32,
    pub generation: u64,
    pub session_attentions:
        std::collections::HashMap<String, Vec<flowy_agent::AttentionItem>>,
}
