//! Self-contained synthetic Rust fixtures for R8 A2 unit and headless GPUI
//! tests. Never imported into production code and never reads `.scratch`.

use flowy_agent::ChildWorkState;

use super::lifecycle::OwnerLifecycleOp;
use super::scene::{
    ProjectTag, ResultAvailability, TaskAcceptanceState, TaskKey,
    TeamBackgroundJobSummary, TeamCanvasScene, TeamEphemeralAssistSummary,
    TeamMemberNode, TeamResultItem, TeamResultKind, TeamStageKind,
    TeamTaskSummary, TeamVisibilityScope, WorkKey,
};

pub(super) fn default_scope(epoch: u64) -> TeamVisibilityScope {
    TeamVisibilityScope {
        local_space: "space-local".to_owned(),
        root_id: "r1".to_owned(),
        access_epoch: epoch,
    }
}

pub(super) fn member(
    work_id: &str,
    title: &str,
    state: ChildWorkState,
) -> TeamMemberNode {
    TeamMemberNode {
        key: WorkKey::new("r1", work_id),
        display_title: title.to_owned(),
        state,
        has_unresolved_blocker: false,
        short_status: state.as_str().to_owned(),
        activity_hint: Some(format!("Working on {title}")),
        blocker_reason: matches!(
            state,
            ChildWorkState::AwaitingApproval
                | ChildWorkState::NeedsVerification
        )
        .then(|| "等待用户确认".to_owned()),
        evidence_badge: None,
        step_count: 1,
        background_jobs: Vec::new(),
        ephemeral_assists: Vec::new(),
        detail_available: true,
        unassigned_reason: None,
    }
}

/// Variant flags mirroring the 20 P-group projection scenarios (P01–P20) from
/// R8 `19-FIXTURES-AND-GATES.md` §3 without relying on `.scratch` or JS.
#[derive(Clone, Debug, Default)]
pub(super) struct PScenarioOptions {
    pub hide_project: Option<&'static str>,
    pub wake_w1: bool,
    pub expand_idle: bool,
    pub repeat_w2: bool,
    pub retire_w2: bool,
    pub collision_w2: bool,
    pub publish_sheet2: Option<ResultAvailability>,
    pub stale_attempt_sheet2: bool,
    pub withhold_result: bool,
    pub wrong_rev_result: bool,
    pub partial_w5: bool,
    pub with_assists: bool,
}

/// Expected outcome for one P-group scenario.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PScenarioExpectation {
    pub id: &'static str,
    pub task_id: &'static str,
    pub shown: &'static [&'static str],
    pub folded: &'static [&'static str],
    pub published_aliases: &'static [&'static str],
    pub step_count: usize,
    pub job_count: usize,
    pub file_count: usize,
    pub stage: TeamStageKind,
}

/// Builds a pre-authorized, pre-sanitized [`TeamCanvasScene`] for any P01–P20
/// task variant. Models the exact host projection invariants:
/// - `r1` contains projects `p1` ("青禾") and `p2` ("青禾") with distinct IDs.
/// - `t1` (p1, 报价) has `w1` (`Idle`), `w2` (`Running`, attempt a2/rev2), `w3` (`AwaitingApproval`),
///   while `w9` has no task binding (placed in `unassigned_works`, never in `members`),
///   and `w2` old attempt `a0` (`sheet@1`, `j2`) does NOT leak into current execution.
/// - `t2` (p1, 访谈) shares origin `m1` with `t1` yet remains distinct (`w4` `Queued`).
/// - `t3` (p1, 付款期限, accepted) has fileless Conclusion `"pay"` (0 files).
/// - `t4` (p2, 报价) is same-named as `t1` under distinct `p2` (`w6` `Verifying`).
/// - `t5` (independent, 天气核实, accepted) has fileless Conclusion `"weather"` (0 files).
/// - `t6` (independent, 完成归档, accepted) has action Receipt `"archived"` (0 files).
pub(super) fn build_p_scene(
    task_id: &str,
    opts: &PScenarioOptions,
    generation: u64,
) -> (TeamCanvasScene, Vec<String>) {
    let (project, title, acceptance) = match task_id {
        "t1" => (
            Some(ProjectTag {
                project_id: "p1".to_owned(),
                display_name: "青禾".to_owned(),
                disambiguator: Some("p1".to_owned()),
            }),
            "报价",
            TaskAcceptanceState::Open,
        ),
        "t2" => (
            Some(ProjectTag {
                project_id: "p1".to_owned(),
                display_name: "青禾".to_owned(),
                disambiguator: Some("p1".to_owned()),
            }),
            "访谈",
            TaskAcceptanceState::Open,
        ),
        "t3" => (
            Some(ProjectTag {
                project_id: "p1".to_owned(),
                display_name: "青禾".to_owned(),
                disambiguator: Some("p1".to_owned()),
            }),
            "付款期限",
            TaskAcceptanceState::Accepted,
        ),
        "t4" => (
            Some(ProjectTag {
                project_id: "p2".to_owned(),
                display_name: "青禾".to_owned(),
                disambiguator: Some("p2".to_owned()),
            }),
            "报价",
            TaskAcceptanceState::Open,
        ),
        "t5" => (None, "天气核实", TaskAcceptanceState::Accepted),
        "t6" => (None, "完成归档", TaskAcceptanceState::Accepted),
        _ => (None, "未知任务", TaskAcceptanceState::Open),
    };

    let is_hidden = project
        .as_ref()
        .is_some_and(|p| opts.hide_project == Some(p.project_id.as_str()));

    if is_hidden {
        return (
            TeamCanvasScene {
                visibility: default_scope(7),
                generation,
                view_key: format!("team:{task_id}"),
                root_label: "主助理".to_owned(),
                root_status: "已隐藏".to_owned(),
                task: TeamTaskSummary {
                    task_key: Some(TaskKey::new("r1", task_id)),
                    project,
                    title: title.to_owned(),
                    acceptance,
                    ..TeamTaskSummary::default()
                },
                members: Vec::new(),
                hidden: true,
            },
            Vec::new(),
        );
    }

    let mut members = Vec::new();
    let mut results = Vec::new();
    let mut published_aliases = Vec::new();
    let mut step_count = 0_usize;
    let mut active_job_count = 0_usize;
    let mut unassigned_works = Vec::new();

    match task_id {
        "t1" => {
            let mut w1 = member(
                "w1",
                "核价复核",
                if opts.wake_w1 {
                    ChildWorkState::Running
                } else {
                    ChildWorkState::Idle
                },
            );
            w1.step_count = 1;
            if opts.with_assists {
                // Deliberately inserted out-of-order (ordinal 2 before 1) to
                // verify stable (batch, ordinal) sorting without spawning nodes.
                w1.ephemeral_assists = vec![
                    TeamEphemeralAssistSummary {
                        batch: 1,
                        ordinal: 2,
                        label: "核对税率条款".to_owned(),
                        phase_text: "已归档".to_owned(),
                        settled: true,
                    },
                    TeamEphemeralAssistSummary {
                        batch: 1,
                        ordinal: 1,
                        label: "查历史报价基线".to_owned(),
                        phase_text: "已归档".to_owned(),
                        settled: true,
                    },
                ];
            }

            let mut w3 =
                member("w3", "资料补齐", ChildWorkState::AwaitingApproval);
            w3.step_count = 1;

            members.push(w1);
            step_count += 1;

            let w2_bound = !opts.retire_w2 && !opts.collision_w2;
            if w2_bound {
                let mut w2 =
                    member("w2", "报价表整理", ChildWorkState::Running);
                w2.step_count = 2;
                w2.background_jobs = vec![TeamBackgroundJobSummary {
                    job_id: "j1".to_owned(),
                    attempt_id: "a2".to_owned(),
                    state_text: "running".to_owned(),
                    running: true,
                    failed: false,
                }];
                members.push(w2.clone());
                if opts.repeat_w2 {
                    // Duplicate receipt replay: must deduplicate by WorkKey.
                    members.push(w2);
                }
                step_count += 2;
                active_job_count += 1;

                if let Some(avail) = opts.publish_sheet2 {
                    results.push(TeamResultItem {
                        kind: TeamResultKind::Artifact {
                            artifact_id: "art-sheet-2".to_owned(),
                            display_name: "报价表.xlsx".to_owned(),
                            proven_version: "sheet@2".to_owned(),
                        },
                        availability: avail,
                    });
                    if avail == ResultAvailability::Available {
                        published_aliases.push("sheet@2".to_owned());
                    }
                }
                // `opts.stale_attempt_sheet2` models a stale attempt `a0/s0`
                // artifact that arrives as Unverified/excluded from formal
                // available files (available_file_count stays 0).
                if opts.stale_attempt_sheet2 {
                    results.push(TeamResultItem {
                        kind: TeamResultKind::Artifact {
                            artifact_id: "art-sheet-stale-a0".to_owned(),
                            display_name: "旧尝试草稿.xlsx".to_owned(),
                            proven_version: "sheet@stale".to_owned(),
                        },
                        availability: ResultAvailability::Unverified,
                    });
                }
            } else {
                let mut w2_unassigned =
                    member("w2", "报价表整理", ChildWorkState::Running);
                w2_unassigned.unassigned_reason = Some(if opts.collision_w2 {
                    "双目标归属冲突".to_owned()
                } else {
                    "关联已失效".to_owned()
                });
                unassigned_works.push(w2_unassigned);
            }

            members.push(w3);
            step_count += 1;

            // `w9` has no task binding: kept strictly in `unassigned_works`.
            let mut w9 = member("w9", "未归组待命", ChildWorkState::Idle);
            w9.unassigned_reason = Some("缺少独立目标归属".to_owned());
            unassigned_works.push(w9);
        }
        "t2" => {
            members.push(member("w4", "访谈提纲整理", ChildWorkState::Queued));
        }
        "t3" => {
            let state = if opts.partial_w5 {
                ChildWorkState::Partial
            } else {
                ChildWorkState::Completed
            };
            members.push(member("w5", "付款期限核查", state));
            if !opts.withhold_result
                && !opts.partial_w5
                && !opts.wrong_rev_result
            {
                results.push(TeamResultItem {
                    kind: TeamResultKind::Conclusion {
                        result_key: "pay".to_owned(),
                        summary: Some("签收后 15 个工作日内付款".to_owned()),
                        as_of: Some("2026-12-18".to_owned()),
                    },
                    availability: ResultAvailability::Available,
                });
                published_aliases.push("pay".to_owned());
            }
        }
        "t4" => {
            members.push(member(
                "w6",
                "二期乙报价核验",
                ChildWorkState::Verifying,
            ));
        }
        "t5" => {
            members.push(member(
                "w7",
                "武汉天气核实",
                ChildWorkState::Completed,
            ));
            if !opts.withhold_result && !opts.wrong_rev_result {
                results.push(TeamResultItem {
                    kind: TeamResultKind::Conclusion {
                        result_key: "weather".to_owned(),
                        summary: Some("武汉周六有雨（合成）".to_owned()),
                        as_of: Some("2026-12-18".to_owned()),
                    },
                    availability: ResultAvailability::Available,
                });
                published_aliases.push("weather".to_owned());
            }
        }
        "t6" => {
            members.push(member("w8", "归档执行", ChildWorkState::Completed));
            if !opts.withhold_result && !opts.wrong_rev_result {
                results.push(TeamResultItem {
                    kind: TeamResultKind::Receipt {
                        action_key: "archived".to_owned(),
                        status_text: "已归档（合成）".to_owned(),
                    },
                    availability: ResultAvailability::Available,
                });
                published_aliases.push("archived".to_owned());
            }
        }
        _ => {}
    }

    let scene = TeamCanvasScene {
        visibility: default_scope(7),
        generation,
        view_key: format!("team:{task_id}"),
        root_label: "主助理".to_owned(),
        root_status: "正在协调团队".to_owned(),
        task: TeamTaskSummary {
            task_key: Some(TaskKey::new("r1", task_id)),
            project,
            title: title.to_owned(),
            acceptance,
            unassigned_task: false,
            results,
            step_count,
            active_job_count,
            unassigned_works,
        },
        members,
        hidden: false,
    };
    (scene, published_aliases)
}

/// Builds a scene with `count` active/mixed members (for 0 / 1 / 4 / 50-node
/// layout, culling, and zoom tests).
pub(super) fn build_many_members_scene(
    count: usize,
    generation: u64,
) -> TeamCanvasScene {
    let mut members = Vec::with_capacity(count);
    for idx in 0..count {
        let state = match idx % 6 {
            0 => ChildWorkState::AwaitingApproval,
            1 => ChildWorkState::Failed,
            2 => ChildWorkState::Running,
            3 => ChildWorkState::Verifying,
            4 => ChildWorkState::Queued,
            _ => ChildWorkState::Idle,
        };
        let mut node = member(
            &format!("w-{idx:03}"),
            &format!(
                "协同分析成员 #{idx:02} · 长标题回归校验 Long Member Title"
            ),
            state,
        );
        node.step_count = (idx % 3) + 1;
        members.push(node);
    }
    TeamCanvasScene {
        visibility: default_scope(1),
        generation,
        view_key: format!("team:scale-{count}"),
        root_label: "主助理".to_owned(),
        root_status: format!("统筹 {count} 名成员"),
        task: TeamTaskSummary {
            task_key: Some(TaskKey::new("r1", format!("task-scale-{count}"))),
            project: Some(ProjectTag {
                project_id: "p-scale".to_owned(),
                display_name: "大规模协同压测".to_owned(),
                disambiguator: None,
            }),
            title: format!("团队规模 {count} 场景"),
            acceptance: TaskAcceptanceState::Open,
            unassigned_task: count == 0,
            results: Vec::new(),
            step_count: count,
            active_job_count: count / 3,
            unassigned_works: Vec::new(),
        },
        members,
        hidden: false,
    }
}

/// Builds a scene containing two distinct `WorkKey`s with identical display
/// titles so tests assert disambiguated titles & `a11y_label`s (`V01`).
pub(super) fn build_duplicate_title_scene(generation: u64) -> TeamCanvasScene {
    TeamCanvasScene {
        visibility: default_scope(1),
        generation,
        view_key: "team:dup-titles".to_owned(),
        root_label: "主助理".to_owned(),
        root_status: "并行核对中".to_owned(),
        task: TeamTaskSummary {
            task_key: Some(TaskKey::new("r1", "t-dup")),
            project: None,
            title: "同名成员消歧".to_owned(),
            acceptance: TaskAcceptanceState::Open,
            unassigned_task: false,
            results: Vec::new(),
            step_count: 2,
            active_job_count: 0,
            unassigned_works: Vec::new(),
        },
        members: vec![
            member("work-alpha-001", "季度报价核对", ChildWorkState::Running),
            member("work-beta-002", "季度报价核对", ChildWorkState::Verifying),
        ],
        hidden: false,
    }
}

/// Expected S01–S12 collection ownership traces matching `traces.json`.
pub(super) struct STraceCase {
    pub id: &'static str,
    pub ops: &'static [OwnerLifecycleOp],
    pub expected_started: &'static [u64],
    pub expected_applied: &'static [u64],
    pub expected_owner: Option<u64>,
    pub expected_visible: Option<u64>,
}

pub(super) fn s_group_traces() -> Vec<STraceCase> {
    use OwnerLifecycleOp as Op;
    vec![
        STraceCase {
            id: "S01",
            ops: &[
                Op::Start(1),
                Op::Dirty(2),
                Op::Dirty(3),
                Op::Finish(1),
                Op::Finish(3),
            ],
            expected_started: &[1, 3],
            expected_applied: &[3],
            expected_owner: None,
            expected_visible: Some(3),
        },
        STraceCase {
            id: "S02",
            ops: &[Op::Start(1), Op::Switch(2), Op::Finish(1)],
            expected_started: &[1, 2],
            expected_applied: &[],
            expected_owner: Some(2),
            expected_visible: None,
        },
        STraceCase {
            id: "S03",
            ops: &[Op::Start(1), Op::Switch(2), Op::Finish(2), Op::Finish(1)],
            expected_started: &[1, 2],
            expected_applied: &[2],
            expected_owner: None,
            expected_visible: Some(2),
        },
        STraceCase {
            id: "S04",
            ops: &[
                Op::Start(1),
                Op::Finish(1),
                Op::Switch(2),
                Op::Switch(3),
                Op::Finish(1),
                Op::Finish(2),
                Op::Finish(3),
            ],
            expected_started: &[1, 2, 3],
            expected_applied: &[1, 3],
            expected_owner: None,
            expected_visible: Some(3),
        },
        STraceCase {
            id: "S05",
            ops: &[
                Op::Start(1),
                Op::Finish(1),
                Op::Start(2),
                Op::Close,
                Op::Finish(2),
            ],
            expected_started: &[1, 2],
            expected_applied: &[1],
            expected_owner: None,
            expected_visible: None,
        },
        STraceCase {
            id: "S06",
            ops: &[Op::Start(1), Op::Telemetry, Op::Telemetry, Op::Finish(1)],
            expected_started: &[1],
            expected_applied: &[1],
            expected_owner: None,
            expected_visible: Some(1),
        },
        STraceCase {
            id: "S07",
            ops: &[Op::Start(1), Op::Dirty(2), Op::Fail(1), Op::Finish(2)],
            expected_started: &[1, 2],
            expected_applied: &[2],
            expected_owner: None,
            expected_visible: Some(2),
        },
        STraceCase {
            id: "S08",
            ops: &[Op::Start(1), Op::Finish(1), Op::Start(2), Op::Fail(2)],
            expected_started: &[1, 2],
            expected_applied: &[1],
            expected_owner: None,
            expected_visible: Some(1),
        },
        STraceCase {
            id: "S09",
            ops: &[
                Op::Start(1),
                Op::Dirty(2),
                Op::Switch(3),
                Op::Finish(1),
                Op::Finish(3),
            ],
            expected_started: &[1, 3],
            expected_applied: &[3],
            expected_owner: None,
            expected_visible: Some(3),
        },
        STraceCase {
            id: "S10",
            ops: &[Op::Start(1), Op::Finish(1), Op::Revoke, Op::Finish(1)],
            expected_started: &[1],
            expected_applied: &[1],
            expected_owner: None,
            expected_visible: None,
        },
        STraceCase {
            id: "S11",
            ops: &[Op::Start(1), Op::Dirty(2), Op::Finish(1), Op::Finish(1)],
            expected_started: &[1, 2],
            expected_applied: &[],
            expected_owner: Some(2),
            expected_visible: None,
        },
        STraceCase {
            id: "S12",
            ops: &[
                Op::Start(1),
                Op::Finish(1),
                Op::Start(2),
                Op::Revoke,
                Op::Finish(2),
                Op::Switch(3),
                Op::Finish(3),
            ],
            expected_started: &[1, 2, 3],
            expected_applied: &[1, 3],
            expected_owner: None,
            expected_visible: Some(3),
        },
    ]
}
