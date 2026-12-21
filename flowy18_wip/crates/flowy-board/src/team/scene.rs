//! Read-only team canvas data contract, exhaustive 13-state `ChildWorkState`
//! classification, idle-group folding, duplicate-title disambiguation, and
//! caller-injected bilingual labels.
//!
//! This module consumes pre-authorized, pre-sanitized host scenes. It never
//! reads disk, touches `AgentHandle`, guesses ownership by title/index, or
//! fabricates file artifacts for fileless conclusions.

use std::collections::{HashMap, HashSet};

use flowy_agent::ChildWorkState;

/// Authoritative host visibility boundary for one projected team scene.
///
/// Changing `local_space`, `root_id`, or `access_epoch` invalidates cached
/// selection, detail state, and stale updates (including `A -> B -> A`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TeamVisibilityScope {
    pub local_space: String,
    pub root_id: String,
    pub access_epoch: u64,
}

/// Stable visual identity of one team member (`Work`), never guessed by title
/// or array position.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkKey {
    pub root_session_id: String,
    pub work_id: String,
}

impl WorkKey {
    #[must_use]
    pub fn new(
        root_session_id: impl Into<String>,
        work_id: impl Into<String>,
    ) -> Self {
        Self {
            root_session_id: root_session_id.into(),
            work_id: work_id.into(),
        }
    }

    /// Deterministic compact suffix used when two nodes share an identical
    /// display title.
    #[must_use]
    pub fn short_id(&self) -> String {
        let trimmed = self.work_id.trim();
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() <= 8 {
            trimmed.to_owned()
        } else {
            chars[chars.len() - 6..].iter().collect()
        }
    }
}

/// Stable identity of one host-proven task.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskKey {
    pub root_session_id: String,
    pub task_id: String,
}

impl TaskKey {
    #[must_use]
    pub fn new(
        root_session_id: impl Into<String>,
        task_id: impl Into<String>,
    ) -> Self {
        Self {
            root_session_id: root_session_id.into(),
            task_id: task_id.into(),
        }
    }
}

/// Pre-authorized project badge with optional safe disambiguator for same-named
/// projects (never exposing raw local filesystem paths).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectTag {
    pub project_id: String,
    pub display_name: String,
    pub disambiguator: Option<String>,
}

impl ProjectTag {
    #[must_use]
    pub fn formatted_label(&self) -> String {
        match self
            .disambiguator
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(tag) => format!("{} · {tag}", self.display_name),
            None => self.display_name.clone(),
        }
    }
}

/// Visual lane derived exhaustively from [`ChildWorkState`] plus unresolved
/// blocker status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TeamWorkLane {
    Attention = 0,
    Problem = 1,
    Active = 2,
    Idle = 3,
    History = 4,
}

/// Exhaustive baseline mapping of all 13 [`ChildWorkState`] variants into a
/// canvas lane (see R8 `18-CANVAS-LIFECYCLE.md` §3).
#[must_use]
pub const fn classify_work_state(
    state: ChildWorkState,
    has_unresolved_blocker: bool,
) -> TeamWorkLane {
    let base = match state {
        ChildWorkState::AwaitingApproval
        | ChildWorkState::NeedsVerification => TeamWorkLane::Attention,
        ChildWorkState::Failed | ChildWorkState::Partial => {
            TeamWorkLane::Problem
        }
        ChildWorkState::Running
        | ChildWorkState::Verifying
        | ChildWorkState::Stopping
        | ChildWorkState::Retrying
        | ChildWorkState::Queued => TeamWorkLane::Active,
        ChildWorkState::Idle => TeamWorkLane::Idle,
        ChildWorkState::Stopped
        | ChildWorkState::Delivered
        | ChildWorkState::Completed => TeamWorkLane::History,
    };
    if has_unresolved_blocker
        && matches!(base, TeamWorkLane::Idle | TeamWorkLane::History)
    {
        TeamWorkLane::Attention
    } else {
        base
    }
}

/// Returns `true` when the state represents active execution (excludes
/// [`ChildWorkState::Queued`], which occupies the active lane as queued work
/// without inflating the running-worker count).
#[must_use]
pub const fn is_executing_state(state: ChildWorkState) -> bool {
    matches!(
        state,
        ChildWorkState::Running
            | ChildWorkState::Verifying
            | ChildWorkState::Stopping
            | ChildWorkState::Retrying
    )
}

/// Primary stage summary for a projected task/overview scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamStageKind {
    Attention,
    Problem,
    Active,
    Done,
    Unavailable,
    Open,
    Hidden,
}

/// Independent task acceptance status supplied by the host projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskAcceptanceState {
    #[default]
    Open,
    Accepted,
    Partial,
}

/// Availability state of a formal result item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultAvailability {
    Available,
    Missing,
    Unverified,
}

/// Read-only representation of a task outcome: fileless conclusions, action
/// receipts, and formal versioned artifacts remain strictly distinct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamResultKind {
    /// Text conclusion with zero fabricated files (e.g. payment terms or
    /// weather verification).
    Conclusion {
        result_key: String,
        summary: Option<String>,
        as_of: Option<String>,
    },
    /// Durable action completion receipt with zero fabricated files.
    Receipt {
        action_key: String,
        status_text: String,
    },
    /// Version-verified formal deliverable artifact.
    Artifact {
        artifact_id: String,
        display_name: String,
        proven_version: String,
    },
}

/// One authorized task result item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamResultItem {
    pub kind: TeamResultKind,
    pub availability: ResultAvailability,
}

impl TeamResultItem {
    #[must_use]
    pub const fn is_available_file(&self) -> bool {
        matches!(self.kind, TeamResultKind::Artifact { .. })
            && matches!(self.availability, ResultAvailability::Available)
    }

    #[must_use]
    pub const fn is_public_available(&self) -> bool {
        matches!(self.availability, ResultAvailability::Available)
    }
}

/// Bounded read-only summary of one R6 ephemeral assist attached under its
/// owning parent member (never creates a standalone member node).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamEphemeralAssistSummary {
    pub batch: u32,
    pub ordinal: u32,
    pub label: String,
    pub phase_text: String,
    pub settled: bool,
}

/// Read-only summary of a host-registered background job bound to a member's
/// current execution attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamBackgroundJobSummary {
    pub job_id: String,
    pub attempt_id: String,
    pub state_text: String,
    pub running: bool,
    pub failed: bool,
}

/// One team member card input in [`TeamCanvasScene`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamMemberNode {
    pub key: WorkKey,
    pub display_title: String,
    pub state: ChildWorkState,
    pub has_unresolved_blocker: bool,
    pub short_status: String,
    pub activity_hint: Option<String>,
    pub blocker_reason: Option<String>,
    pub evidence_badge: Option<String>,
    pub step_count: usize,
    pub background_jobs: Vec<TeamBackgroundJobSummary>,
    pub ephemeral_assists: Vec<TeamEphemeralAssistSummary>,
    pub detail_available: bool,
    pub unassigned_reason: Option<String>,
}

impl TeamMemberNode {
    #[must_use]
    pub const fn lane(&self) -> TeamWorkLane {
        classify_work_state(self.state, self.has_unresolved_blocker)
    }

    #[must_use]
    pub fn sorted_assists(&self) -> Vec<&TeamEphemeralAssistSummary> {
        let mut items: Vec<&TeamEphemeralAssistSummary> =
            self.ephemeral_assists.iter().collect();
        items.sort_by_key(|a| (a.batch, a.ordinal));
        items
    }
}

/// Host-projected task header, results, and unassigned-work metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeamTaskSummary {
    pub task_key: Option<TaskKey>,
    pub project: Option<ProjectTag>,
    pub title: String,
    pub acceptance: TaskAcceptanceState,
    /// `true` when the task exists before any member has been assigned.
    pub unassigned_task: bool,
    pub results: Vec<TeamResultItem>,
    pub step_count: usize,
    pub active_job_count: usize,
    /// Authorized works that could not be bound to a single task goal; kept
    /// separate so they never pollute task completion counts.
    pub unassigned_works: Vec<TeamMemberNode>,
}

/// Complete read-only scene consumed by [`super::TeamCanvasView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamCanvasScene {
    pub visibility: TeamVisibilityScope,
    pub generation: u64,
    pub view_key: String,
    pub root_label: String,
    pub root_status: String,
    pub task: TeamTaskSummary,
    pub members: Vec<TeamMemberNode>,
    /// When `true`, the scope or target is hidden/revoked and the canvas must
    /// clear all displayed content immediately.
    pub hidden: bool,
}

/// Projected member card ready for layout & rendering, with disambiguated title
/// when multiple visible nodes share an identical label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectedMember {
    pub node: TeamMemberNode,
    pub disambiguated_title: String,
    pub lane: TeamWorkLane,
}

/// Deterministic projection output driving tree layout and summary views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectedScene {
    pub stage: TeamStageKind,
    pub visible_members: Vec<ProjectedMember>,
    pub folded_idle: Vec<ProjectedMember>,
    pub history_members: Vec<ProjectedMember>,
    pub executing_count: usize,
    pub queued_count: usize,
    pub available_file_count: usize,
    pub public_result_count: usize,
    pub should_draw_tree: bool,
    pub member_order: Vec<WorkKey>,
}

/// Projects a [`TeamCanvasScene`] into deterministic urgency-ordered visible
/// members, optional collapsed idle group, history records, and stage status.
///
/// - Deduplicates duplicate `WorkKey` inputs deterministically (first wins).
/// - Preserves prior relative order within the same lane (`prev_order`),
///   falling back to host order and finally `WorkKey` tie-break.
/// - Never folds `Attention` (`AwaitingApproval`/`NeedsVerification`) or
///   `Problem` (`Failed`/`Partial`).
/// - Expanding the idle group appends idle members with zero duplicates; an
///   idle member waking to an active state moves out of the idle cluster
///   automatically.
/// - Disambiguates duplicate titles with stable short `WorkKey` suffixes.
#[must_use]
pub fn project_scene(
    scene: &TeamCanvasScene,
    idle_expanded: bool,
    prev_order: &[WorkKey],
) -> ProjectedScene {
    if scene.hidden {
        return ProjectedScene {
            stage: TeamStageKind::Hidden,
            visible_members: Vec::new(),
            folded_idle: Vec::new(),
            history_members: Vec::new(),
            executing_count: 0,
            queued_count: 0,
            available_file_count: 0,
            public_result_count: 0,
            should_draw_tree: false,
            member_order: Vec::new(),
        };
    }

    let mut seen = HashSet::with_capacity(scene.members.len());
    let mut deduped: Vec<(usize, &TeamMemberNode)> =
        Vec::with_capacity(scene.members.len());
    for (host_idx, member) in scene.members.iter().enumerate() {
        if seen.insert(&member.key) {
            deduped.push((host_idx, member));
        }
    }

    let prev_rank: HashMap<&WorkKey, usize> = prev_order
        .iter()
        .enumerate()
        .map(|(idx, key)| (key, idx))
        .collect();

    deduped.sort_by(|(host_a, a), (host_b, b)| {
        a.lane()
            .cmp(&b.lane())
            .then_with(|| {
                let ra = prev_rank.get(&a.key).copied().unwrap_or(usize::MAX);
                let rb = prev_rank.get(&b.key).copied().unwrap_or(usize::MAX);
                ra.cmp(&rb)
            })
            .then_with(|| host_a.cmp(host_b))
            .then_with(|| a.key.cmp(&b.key))
    });

    let mut title_counts: HashMap<&str, usize> = HashMap::new();
    for (_, member) in &deduped {
        *title_counts.entry(member.display_title.trim()).or_insert(0) += 1;
    }

    let mut visible_members = Vec::new();
    let mut folded_idle = Vec::new();
    let mut history_members = Vec::new();
    let mut executing_count = 0_usize;
    let mut queued_count = 0_usize;
    let mut has_attention = false;
    let mut has_problem = false;
    let mut has_active = false;

    for (_, member) in &deduped {
        let lane = member.lane();
        let trimmed = member.display_title.trim();
        let duplicated = title_counts.get(trimmed).copied().unwrap_or(0) >= 2;
        let disambiguated_title = if duplicated {
            format!("{} · {}", member.display_title, member.key.short_id())
        } else {
            member.display_title.clone()
        };
        let projected = ProjectedMember {
            node: (*member).clone(),
            disambiguated_title,
            lane,
        };
        match lane {
            TeamWorkLane::Attention => {
                has_attention = true;
                visible_members.push(projected);
            }
            TeamWorkLane::Problem => {
                has_problem = true;
                visible_members.push(projected);
            }
            TeamWorkLane::Active => {
                has_active = true;
                if is_executing_state(member.state) {
                    executing_count += 1;
                } else if member.state == ChildWorkState::Queued {
                    queued_count += 1;
                }
                visible_members.push(projected);
            }
            TeamWorkLane::Idle => {
                if idle_expanded {
                    visible_members.push(projected);
                } else {
                    folded_idle.push(projected);
                }
            }
            TeamWorkLane::History => {
                history_members.push(projected);
            }
        }
    }

    let available_file_count = scene
        .task
        .results
        .iter()
        .filter(|r| r.is_available_file())
        .count();
    let public_result_count = scene
        .task
        .results
        .iter()
        .filter(|r| r.is_public_available())
        .count();

    let stage = if has_attention {
        TeamStageKind::Attention
    } else if has_problem {
        TeamStageKind::Problem
    } else if has_active {
        TeamStageKind::Active
    } else if scene.task.acceptance == TaskAcceptanceState::Accepted {
        if public_result_count > 0 {
            TeamStageKind::Done
        } else {
            TeamStageKind::Unavailable
        }
    } else {
        TeamStageKind::Open
    };

    let should_draw_tree =
        !visible_members.is_empty() || !folded_idle.is_empty();
    let member_order = deduped
        .iter()
        .map(|(_, member)| member.key.clone())
        .collect();

    ProjectedScene {
        stage,
        visible_members,
        folded_idle,
        history_members,
        executing_count,
        queued_count,
        available_file_count,
        public_result_count,
        should_draw_tree,
        member_order,
    }
}

/// Caller-injected UI copy for [`super::TeamCanvasView`], supporting bilingual
/// rendering without adding shared i18n dictionary keys in A2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamCanvasLabels {
    pub root_role_badge: String,
    pub idle_group_title: String,
    pub other_members_title: String,
    pub collapse_members_label: String,
    pub idle_group_expand_hint: String,
    pub idle_group_collapse_label: String,
    pub zoom_in_label: String,
    pub zoom_out_label: String,
    pub fit_view_label: String,
    pub reset_view_label: String,
    pub offscreen_active_prefix: String,
    pub locate_offscreen_label: String,
    pub detail_back_label: String,
    pub detail_heading: String,
    pub detail_assists_heading: String,
    pub detail_jobs_heading: String,
    pub empty_hidden_title: String,
    pub empty_hidden_body: String,
    pub unassigned_task_badge: String,
    pub unassigned_task_body: String,
    pub unassigned_works_heading: String,
    pub conclusion_unavailable_body: String,
    pub results_heading: String,
    pub result_kind_conclusion: String,
    pub result_kind_receipt: String,
    pub result_kind_artifact: String,
    pub result_missing_badge: String,
    pub result_unverified_badge: String,
    pub steps_unit: String,
    pub jobs_unit: String,
    pub files_unit: String,
    pub queued_badge: String,
    pub state_attention: String,
    pub state_problem: String,
    pub state_active: String,
    pub state_done: String,
    pub state_unavailable: String,
    pub state_open: String,
    pub state_idle: String,
    pub state_history: String,
    pub canvas_region_label: String,
}

impl TeamCanvasLabels {
    #[must_use]
    pub fn zh_cn() -> Self {
        Self {
            root_role_badge: "主助理".to_owned(),
            idle_group_title: "待命成员".to_owned(),
            other_members_title: "其余成员".to_owned(),
            collapse_members_label: "收起".to_owned(),
            idle_group_expand_hint: "点击展开".to_owned(),
            idle_group_collapse_label: "收起待命".to_owned(),
            zoom_in_label: "放大画布".to_owned(),
            zoom_out_label: "缩小画布".to_owned(),
            fit_view_label: "适配范围".to_owned(),
            reset_view_label: "复位镜头".to_owned(),
            offscreen_active_prefix: "画外活跃".to_owned(),
            locate_offscreen_label: "定位".to_owned(),
            detail_back_label: "返回画布".to_owned(),
            detail_heading: "成员只读详情".to_owned(),
            detail_assists_heading: "临时协助摘要".to_owned(),
            detail_jobs_heading: "当前后台作业".to_owned(),
            empty_hidden_title: "当前范围不可见".to_owned(),
            empty_hidden_body: "已按可见域清理展示内容".to_owned(),
            unassigned_task_badge: "未分配成员".to_owned(),
            unassigned_task_body: "任务已建立，尚未指派执行成员".to_owned(),
            unassigned_works_heading: "尚未归组".to_owned(),
            conclusion_unavailable_body: "结论不可用".to_owned(),
            results_heading: "任务结果".to_owned(),
            result_kind_conclusion: "结论".to_owned(),
            result_kind_receipt: "回执".to_owned(),
            result_kind_artifact: "成果".to_owned(),
            result_missing_badge: "缺件".to_owned(),
            result_unverified_badge: "未核验".to_owned(),
            steps_unit: "步".to_owned(),
            jobs_unit: "作业".to_owned(),
            files_unit: "文件".to_owned(),
            queued_badge: "排队中".to_owned(),
            state_attention: "待处理".to_owned(),
            state_problem: "异常".to_owned(),
            state_active: "进行中".to_owned(),
            state_done: "已完成".to_owned(),
            state_unavailable: "结论不可用".to_owned(),
            state_open: "待推进".to_owned(),
            state_idle: "待命".to_owned(),
            state_history: "已结束".to_owned(),
            canvas_region_label: "团队协作画布".to_owned(),
        }
    }

    #[must_use]
    pub fn en_us() -> Self {
        Self {
            root_role_badge: "Lead".to_owned(),
            idle_group_title: "Standby".to_owned(),
            other_members_title: "Other members".to_owned(),
            collapse_members_label: "Collapse".to_owned(),
            idle_group_expand_hint: "Click to expand".to_owned(),
            idle_group_collapse_label: "Fold standby".to_owned(),
            zoom_in_label: "Zoom in".to_owned(),
            zoom_out_label: "Zoom out".to_owned(),
            fit_view_label: "Fit bounds".to_owned(),
            reset_view_label: "Reset view".to_owned(),
            offscreen_active_prefix: "Off-screen active".to_owned(),
            locate_offscreen_label: "Locate".to_owned(),
            detail_back_label: "Back to canvas".to_owned(),
            detail_heading: "Read-only member detail".to_owned(),
            detail_assists_heading: "Ephemeral assist summary".to_owned(),
            detail_jobs_heading: "Active background jobs".to_owned(),
            empty_hidden_title: "Scope unavailable".to_owned(),
            empty_hidden_body: "Cleared view for revoked or hidden scope"
                .to_owned(),
            unassigned_task_badge: "Unassigned".to_owned(),
            unassigned_task_body:
                "Task is created with no assigned members yet".to_owned(),
            unassigned_works_heading: "Unassigned work".to_owned(),
            conclusion_unavailable_body: "Conclusion unavailable".to_owned(),
            results_heading: "Outcomes".to_owned(),
            result_kind_conclusion: "Conclusion".to_owned(),
            result_kind_receipt: "Receipt".to_owned(),
            result_kind_artifact: "Artifact".to_owned(),
            result_missing_badge: "Missing".to_owned(),
            result_unverified_badge: "Unverified".to_owned(),
            steps_unit: "steps".to_owned(),
            jobs_unit: "jobs".to_owned(),
            files_unit: "files".to_owned(),
            queued_badge: "Queued".to_owned(),
            state_attention: "Needs action".to_owned(),
            state_problem: "Issue".to_owned(),
            state_active: "Active".to_owned(),
            state_done: "Done".to_owned(),
            state_unavailable: "Unavailable".to_owned(),
            state_open: "Open".to_owned(),
            state_idle: "Standby".to_owned(),
            state_history: "Ended".to_owned(),
            canvas_region_label: "Team collaboration canvas".to_owned(),
        }
    }

    #[must_use]
    pub fn stage_label(&self, stage: TeamStageKind) -> &str {
        match stage {
            TeamStageKind::Attention => &self.state_attention,
            TeamStageKind::Problem => &self.state_problem,
            TeamStageKind::Active => &self.state_active,
            TeamStageKind::Done => &self.state_done,
            TeamStageKind::Unavailable => &self.state_unavailable,
            TeamStageKind::Open => &self.state_open,
            TeamStageKind::Hidden => &self.empty_hidden_title,
        }
    }
}
