//! Unit and headless GPUI tests for the refactored Progress Board (`board/`).

use std::f32::consts::TAU;

use flowy_agent::{
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    LlmConfig, Model, Plan, ReceiptState, SessionRole, SessionTurnTracking,
    SessionTurnUsageIndex, WorkAccessMode,
};
use flowy_i18n::{I18n, Locale};
use flowy_ui::{ThemeMode, ThemeOptions, UiContext};
use gpui::{Rgba, TestAppContext};
use gpui_kit::test::TestQueryExt;

use super::charts::{
    DonutSlice, InteractiveDonut, SparkPoint, compute_heatmap_layout,
    sparkline_coords,
};
use super::context_report::{
    ContextReportLabels, DEFAULT_CONTEXT_WINDOW_TOKENS, context_pressure_color,
    estimate_child_work_context, estimate_router_context,
};
use super::session_view::{AgentVisualState, sort_workers_by_urgency};
use super::state::{
    ActivityMetric, BoardGranularity, BoardScope, BoardState, ROUTER_AGENT_ID,
    TaskFilter, TopologyViewMode, is_wide_board_layout, matches_task_filter,
};
use crate::credits::{
    AutoCheckinState, BillingMode, CheckinDayEntry, ConsumptionDim,
    ConsumptionPoint, ConsumptionSeries, CreditsViewState, LedgerEntry,
    LedgerSnapshot, ModelCallEntry, ModelCallsSnapshot, RemoteLoadState,
    TurnCallEntry, TurnCreditsUsage, UsageBucketSummary, UsageByTypeSnapshot,
    UsageTypeSummary,
};
use crate::panel::{StudioConfig, StudioPanel, StudioSurface};
use crate::ports::{
    AgentContextStats, BoardKpiSummary, BranchPhase, ChildWorkDelegation,
    DeliverableFormat, SessionBoardGroup, SkillLabel,
    UNASSIGNED_QUEUE_SESSION_ID, WorkBranchSummary, WorkContractProgress,
};

#[derive(Clone, Copy)]
enum TestGroupState {
    Error,
    Decision,
    Running,
    Done,
    Archived,
}

fn make_session_group(id: &str, state: TestGroupState) -> SessionBoardGroup {
    let archived = matches!(state, TestGroupState::Archived);
    let has_blocker =
        matches!(state, TestGroupState::Decision | TestGroupState::Archived);
    let has_error =
        matches!(state, TestGroupState::Error | TestGroupState::Archived);
    let is_running =
        matches!(state, TestGroupState::Running | TestGroupState::Archived);
    SessionBoardGroup {
        session_id: id.into(),
        title: format!("Task {id}"),
        workspace_name: Some("allo".into()),
        workspace_display: "allo".into(),
        updated_at: 1_760_000_000_000,
        pinned: false,
        archived,
        has_blocker,
        has_error,
        has_delivered: matches!(state, TestGroupState::Done),
        is_running,
        is_active: has_blocker || has_error || is_running,
        group_kpi: BoardKpiSummary {
            formal_deliverable_count: 2,
            ..BoardKpiSummary::default()
        },
        ..SessionBoardGroup::default()
    }
}

fn make_worker(
    id: &str,
    mode: WorkAccessMode,
    running: bool,
    blocker: bool,
    error: bool,
    chars: usize,
) -> ChildWorkDelegation {
    ChildWorkDelegation {
        session_id: id.into(),
        title: format!("Worker {id}"),
        access_mode: mode,
        state: if error {
            "failed"
        } else if blocker {
            "awaiting_approval"
        } else if running {
            "running"
        } else {
            "completed"
        }
        .into(),
        is_running: running,
        has_blocker: blocker,
        has_error: error,
        updated_at: 1_760_000_000_000,
        deliverable_count: usize::from(!running && !error),
        status_hint: format!("status-{id}"),
        contract: Some(WorkContractProgress {
            work_id: id.into(),
            contract_revision: Some(1),
            required_labels: vec!["report.md".into(), "deck.pptx".into()],
            delivered_count: usize::from(!running && !error),
            missing_items: if blocker {
                vec!["deck.pptx".into()]
            } else {
                Vec::new()
            },
            outcome: None,
        }),
        primary_deliverable_name: Some("report.md".into()),
        primary_deliverable_path: None,
        primary_error_code: error.then(|| "ERR_UPSTREAM".into()),
        context_stats: AgentContextStats {
            message_count: 6,
            user_chars: chars,
            assistant_chars: chars * 2,
            tool_chars: chars,
            tool_call_count: 4,
            snapshot_chars: 800,
            verification_count: 1,
            contract_item_count: 2,
            skill_mentions: vec!["flowy/xlsx-audit".into()],
            mcp_tools: vec!["mcp__sec_edgar".into()],
        },
    }
}

#[test]
fn board_state_decouples_row_selection_from_action_drawer_and_resets_scroll() {
    let mut state = BoardState::default();
    assert_eq!(state.scope, BoardScope::Global);
    assert_eq!(state.scroll_reset_count, 0);
    assert!(state.action_drawer_agent_id.is_none());

    // Entering a session resets scroll and defaults selection to Router.
    state.enter_session("sess-1".into());
    assert_eq!(state.selected_session_id(), Some("sess-1"));
    assert_eq!(state.selected_agent_id, ROUTER_AGENT_ID);
    assert_eq!(state.scroll_reset_count, 1);

    // Clicking an agent row ONLY changes `selected_agent_id`; drawer stays closed.
    state.select_agent("work-a".into());
    assert_eq!(state.selected_agent_id, "work-a");
    assert!(
        state.action_drawer_agent_id.is_none(),
        "row click must NEVER open the three-dot action drawer"
    );

    // Clicking three-dot button toggles action drawer and focuses that agent.
    state.toggle_action_drawer("work-b".into());
    assert_eq!(state.selected_agent_id, "work-b");
    assert_eq!(state.action_drawer_agent_id.as_deref(), Some("work-b"));

    // Clicking another row changes context selection without silently opening a new drawer.
    state.select_agent("work-a".into());
    assert_eq!(state.selected_agent_id, "work-a");
    assert_eq!(state.action_drawer_agent_id.as_deref(), Some("work-b"));

    // Toggling the open three-dot button again closes the drawer.
    state.toggle_action_drawer("work-b".into());
    assert!(state.action_drawer_agent_id.is_none());

    // Returning to Global resets scroll again and clears drawer.
    state.toggle_action_drawer("work-a".into());
    state.enter_global();
    assert_eq!(state.scope, BoardScope::Global);
    assert!(state.action_drawer_agent_id.is_none());
    assert_eq!(state.scroll_reset_count, 2);
}

#[test]
fn board_state_calendar_clamps_future_months_and_degrades_non_jwt_metric() {
    let mut state = BoardState {
        cal_year: 2026,
        cal_month: 12,
        activity_metric: ActivityMetric::Credits,
        ..BoardState::default()
    };

    // Hostile: shifting past max_year/max_month must be rejected.
    assert_eq!(state.shift_calendar_month(1, 2026, 12), None);
    assert_eq!(state.calendar_ym(), "2026-12");

    // Shifting backward succeeds and wraps across year boundary.
    assert_eq!(
        state.shift_calendar_month(-1, 2026, 12).as_deref(),
        Some("2026-11")
    );
    assert_eq!(
        state.shift_calendar_month(-11, 2026, 12).as_deref(),
        Some("2025-12")
    );

    // Non-JWT billing modes must never keep `ActivityMetric::Credits` active.
    assert_eq!(
        state.effective_activity_metric(true),
        ActivityMetric::Credits
    );
    assert_eq!(
        state.effective_activity_metric(false),
        ActivityMetric::Tasks
    );

    // Granularity cleanly maps to ConsumptionDim.
    assert_eq!(
        BoardGranularity::Day.to_consumption_dim(),
        ConsumptionDim::Day
    );
    assert_eq!(
        BoardGranularity::Week.to_consumption_dim(),
        ConsumptionDim::Week
    );
    assert_eq!(
        BoardGranularity::Month.to_consumption_dim(),
        ConsumptionDim::Month
    );
}

#[test]
fn task_filters_and_worker_urgency_sorting_behave_deterministically() {
    let g_err = make_session_group("err", TestGroupState::Error);
    let g_dec = make_session_group("dec", TestGroupState::Decision);
    let g_run = make_session_group("run", TestGroupState::Running);
    let g_done = make_session_group("done", TestGroupState::Done);
    let g_arch = make_session_group("arch", TestGroupState::Archived);

    assert!(matches_task_filter(&g_err, TaskFilter::Attention));
    assert!(matches_task_filter(&g_dec, TaskFilter::Attention));
    assert!(!matches_task_filter(&g_run, TaskFilter::Attention));
    assert!(matches_task_filter(&g_run, TaskFilter::Running));
    assert!(matches_task_filter(&g_done, TaskFilter::Done));
    // Archived sessions must never leak into any active filter tab.
    for filter in [
        TaskFilter::All,
        TaskFilter::Attention,
        TaskFilter::Running,
        TaskFilter::Done,
    ] {
        assert!(!matches_task_filter(&g_arch, filter));
    }

    let workers = vec![
        make_worker("done", WorkAccessMode::ReadOnly, false, false, false, 100),
        make_worker("run", WorkAccessMode::ReadWrite, true, false, false, 200),
        make_worker("dec", WorkAccessMode::ReadWrite, false, true, false, 300),
        make_worker("err", WorkAccessMode::ReadOnly, false, false, true, 400),
    ];
    let sorted = sort_workers_by_urgency(&workers);
    let ids: Vec<&str> = sorted.iter().map(|w| w.session_id.as_str()).collect();
    assert_eq!(ids, vec!["err", "dec", "run", "done"]);
    assert_eq!(
        AgentVisualState::from_worker(sorted[0]),
        AgentVisualState::Error
    );
    assert_eq!(
        AgentVisualState::from_worker(sorted[1]),
        AgentVisualState::Decision
    );
    assert_eq!(
        AgentVisualState::from_worker(sorted[2]),
        AgentVisualState::Running
    );
    assert_eq!(
        AgentVisualState::from_worker(sorted[3]),
        AgentVisualState::Done
    );
}

#[test]
fn chart_math_handles_empty_zero_single_point_negative_and_narrow_widths() {
    // Empty points
    assert_eq!(sparkline_coords(&[], 200.0, 42.0), Vec::new());
    // Degenerate zero-width bounds
    let single = vec![SparkPoint {
        x_label: "2026-12-01".into(),
        y_label: "5".into(),
        value: 5.0,
    }];
    assert_eq!(sparkline_coords(&single, 0.0, 42.0), Vec::new());

    // Single point renders finite centered coordinates
    let coords_1 = sparkline_coords(&single, 180.0, 42.0);
    assert_eq!(coords_1.len(), 1);
    assert!(coords_1[0].0.is_finite() && coords_1[0].1.is_finite());

    // All-zero and hostile negative values clamp cleanly to non-negative baseline
    let hostile = vec![
        SparkPoint {
            x_label: "d1".into(),
            y_label: "0".into(),
            value: 0.0,
        },
        SparkPoint {
            x_label: "d2".into(),
            y_label: "-50".into(),
            value: -50.0,
        },
        SparkPoint {
            x_label: "d3".into(),
            y_label: "0".into(),
            value: 0.0,
        },
    ];
    let coords_z = sparkline_coords(&hostile, 200.0, 42.0);
    assert_eq!(coords_z.len(), 3);
    for (x, y) in &coords_z {
        assert!(x.is_finite() && y.is_finite());
        assert!(*y >= 5.0 && *y <= 38.5, "unexpected y={y}");
    }
    assert!((coords_z[0].1 - coords_z[1].1).abs() < 0.01);

    // Responsive heatmap bounds stay strictly clamped across narrow, ultra-wide & non-finite viewports
    for w in [
        0.0_f32,
        120.0,
        240.0,
        520.0,
        960.0,
        2400.0,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ] {
        let layout = compute_heatmap_layout(w);
        assert!(
            (18..=42).contains(&layout.cols),
            "cols out of range for w={w}: {}",
            layout.cols
        );
        assert!(
            layout.cell_px.is_finite()
                && (9.0..=13.0).contains(&layout.cell_px),
            "cell_px out of range for w={w}: {}",
            layout.cell_px
        );
    }

    // Non-finite sparkline values & bounds degrade safely without NaN/Inf
    let non_finite = vec![
        SparkPoint {
            x_label: "nan".into(),
            y_label: "0".into(),
            value: f32::NAN,
        },
        SparkPoint {
            x_label: "inf".into(),
            y_label: "0".into(),
            value: f32::INFINITY,
        },
        SparkPoint {
            x_label: "ok".into(),
            y_label: "10".into(),
            value: 10.0,
        },
    ];
    assert_eq!(
        sparkline_coords(&non_finite, f32::INFINITY, 42.0),
        Vec::new()
    );
    let coords_nf = sparkline_coords(&non_finite, 200.0, 42.0);
    assert_eq!(coords_nf.len(), 3);
    for (x, y) in &coords_nf {
        assert!(x.is_finite() && y.is_finite());
    }

    // InteractiveDonut::fill_ratio scales total arc sweep proportionally (partial ring exposes backdrop)
    let theme =
        flowy_ui::ResolvedTheme::resolve(ThemeOptions::default(), false);
    let make_donut = |ratio: f32| {
        InteractiveDonut::new(
            "test-donut",
            vec![
                DonutSlice {
                    label: "A".into(),
                    detail: "10".into(),
                    value: 10.0,
                    color: theme.viz_blue(),
                },
                DonutSlice {
                    label: "B".into(),
                    detail: "10".into(),
                    value: 10.0,
                    color: theme.viz_teal(),
                },
            ],
            124.0,
            10.0,
            "5%",
            "95% free",
            theme,
        )
        .fill_ratio(ratio)
    };
    let sweep_zero = make_donut(0.0).debug_sweep_total_angle();
    let sweep_5pct = make_donut(0.05).debug_sweep_total_angle();
    let sweep_full = make_donut(1.0).debug_sweep_total_angle();
    let sweep_nan = make_donut(f32::NAN).debug_sweep_total_angle();
    assert!(sweep_zero.abs() < 1e-4);
    assert!(sweep_nan.abs() < 1e-4);
    assert!(
        sweep_5pct > 0.0 && sweep_5pct <= TAU * 0.06,
        "5% fill_ratio must sweep ~5% of TAU, got {sweep_5pct}"
    );
    assert!(
        sweep_full > TAU * 0.95 && sweep_full <= TAU + 1e-3,
        "100% fill_ratio must sweep ~TAU, got {sweep_full}"
    );

    assert!(!is_wide_board_layout(919.0));
    assert!(is_wide_board_layout(920.0));
}

#[test]
fn multi_agent_context_reports_compute_distinct_router_and_worker_numbers() {
    let w_small =
        make_worker("w-ro", WorkAccessMode::ReadOnly, false, false, false, 300);
    let w_heavy = make_worker(
        "w-rw",
        WorkAccessMode::ReadWrite,
        true,
        false,
        false,
        40_000,
    );
    let mut group = make_session_group("s-multi", TestGroupState::Running);
    group.router_context_stats = AgentContextStats {
        message_count: 4,
        user_chars: 1_200,
        assistant_chars: 2_800,
        tool_chars: 400,
        tool_call_count: 2,
        snapshot_chars: 600,
        verification_count: 1,
        contract_item_count: 2,
        skill_mentions: vec!["flowy/deck".into()],
        mcp_tools: Vec::new(),
    };
    group.child_workers = vec![w_small.clone(), w_heavy.clone()];

    let labels = ContextReportLabels {
        router_label: "Router".into(),
        workspace_hint: "Workspace".into(),
        builtin_tools: "Tools".into(),
        skills_catalog: "Skills".into(),
        work_snapshots: "Snapshots".into(),
        contract: "Contract".into(),
        history_user: "User".into(),
        history_assistant: "Assistant".into(),
        history_tools: "Tool outputs".into(),
    };

    let r_rep = estimate_router_context(
        &group,
        3,
        DEFAULT_CONTEXT_WINDOW_TOKENS,
        &labels,
    );
    let w1_rep = estimate_child_work_context(
        &w_small,
        DEFAULT_CONTEXT_WINDOW_TOKENS,
        &labels,
    );
    let w2_rep = estimate_child_work_context(
        &w_heavy,
        DEFAULT_CONTEXT_WINDOW_TOKENS,
        &labels,
    );

    assert!(r_rep.is_router);
    assert!(!w1_rep.is_router && !w2_rep.is_router);
    assert_ne!(r_rep.used_tokens, w1_rep.used_tokens);
    assert_ne!(w1_rep.used_tokens, w2_rep.used_tokens);
    assert!(
        w2_rep.used_tokens > w1_rep.used_tokens,
        "heavier read-write worker must report higher context usage"
    );

    // Context pressure thresholds shift across Light & Dark themes cleanly
    for dark in [false, true] {
        let theme = flowy_ui::ResolvedTheme::resolve(
            ThemeOptions {
                mode: if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                ..ThemeOptions::default()
            },
            dark,
        );
        assert_eq!(context_pressure_color(20, theme), theme.viz_ctx_normal());
        assert_eq!(context_pressure_color(65, theme), theme.viz_warn());
        assert_eq!(context_pressure_color(88, theme), theme.viz_danger());
    }
}

#[gpui::test]
fn board_renders_all_four_billing_modes_and_single_session_without_raw_i18n_keys(
    cx: &mut TestAppContext,
) {
    let root = std::env::temp_dir().join(format!(
        "flowy-board-full-render-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                product: "Flowy",
                i18n: I18n::embedded("Flowy"),
                model: Model::Standard,
                plan: Plan::Pro,
                model_info_version: String::new(),
                model_info_open: false,
                store_root: root.clone(),
                drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                llm: LlmConfig::default(),
            },
            ui,
            window,
            cx,
        )
    });

    // Populate realistic multi-agent session + JWT cloud billing (incl. PR #712 expired bucket audit)
    panel.update(vcx, |panel, cx| {
        let mut group = make_session_group("s-live", TestGroupState::Decision);
        group.is_running = true;
        group.assistant_summary = Some("chat.no_full_text_available".into());
        group.child_workers = vec![
            make_worker(
                "w-err",
                WorkAccessMode::ReadOnly,
                false,
                false,
                true,
                1200,
            ),
            make_worker(
                "w-dec",
                WorkAccessMode::ReadWrite,
                false,
                true,
                false,
                6400,
            ),
            make_worker(
                "w-run",
                WorkAccessMode::ReadWrite,
                true,
                false,
                false,
                2400,
            ),
            make_worker(
                "w-ok",
                WorkAccessMode::ReadOnly,
                false,
                false,
                false,
                900,
            ),
        ];
        group.turn_usage_index = SessionTurnUsageIndex {
            total_turns: 3,
            tracked_turn_ids: vec!["turn-1".into(), "turn-2".into()],
            untracked_turn_count: 1,
            tracking: SessionTurnTracking::Partial,
        };
        panel.board_snapshot.sessions = vec![group];
        panel.board_snapshot.session_attentions.insert(
            "s-live".into(),
            vec![AttentionItem {
                event_key: "ev-live-1".into(),
                kind: AttentionKind::PendingCard,
                severity: AttentionSeverity::Warning,
                root_session_id: "s-live".into(),
                owner_session_id: "w-dec".into(),
                owner_role: SessionRole::Worker,
                title: "Confirm target output".into(),
                card_id: Some("card-live-1".into()),
                receipt_id: None,
                report_id: None,
                origin_message_id: None,
                submission_id: None,
                task_version: 1,
                reason: "Needs human selection".into(),
                known_results: Vec::new(),
                missing_items: Vec::new(),
                capabilities: AttentionCapabilities {
                    can_resolve_card: true,
                    can_inspect_reason: true,
                    can_dismiss: true,
                    can_retry_delivery: false,
                    can_retry_receipt: false,
                    can_revise: false,
                    can_stop: false,
                    retry_blocked_reason: None,
                },
                updated_at: 1_760_000_000_000,
            }],
        );
        panel.board_snapshot.readonly_works = 2;
        panel.board_snapshot.readwrite_works = 2;
        panel.board_snapshot.skill_usage = vec![("flowy/xlsx-audit".into(), 5)];
        panel.board_snapshot.rhythm_24h[15] = 7;
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        cx.notify();
    });

    let modes = [
        BillingMode::FlowyCloudJwt,
        BillingMode::FlowyApiKey,
        BillingMode::CustomThirdPartyKey {
            provider: "OpenAI".into(),
        },
        BillingMode::SignedOut,
    ];

    for locale in [Locale::ZhCn, Locale::En] {
        for dark in [false, true] {
            for mode in &modes {
                panel.update(vcx, |panel, cx| {
                    let mut i18n = I18n::embedded("Flowy");
                    i18n.set_locale(locale);
                    panel.sync_i18n(i18n, cx);
                    panel.ui.theme.update(cx, |state, cx| {
                        state.update(
                            ThemeOptions {
                                mode: if dark {
                                    ThemeMode::Dark
                                } else {
                                    ThemeMode::Light
                                },
                                ..ThemeOptions::default()
                            },
                            dark,
                            cx,
                        );
                    });
                    panel.board_credits.reset_for_mode(mode.clone());
                    if matches!(mode, BillingMode::FlowyCloudJwt) {
                        panel.board_credits.balance = CreditsViewState::Ready {
                            total: 215_760,
                            free: Some(3_560),
                            daily: Some(200),
                        };
                        panel.board_credits.checkin_state =
                            AutoCheckinState::Failed;
                        panel.board_credits.total_checkin_days = Some(28);
                        panel.board_credits.checkin_days =
                            RemoteLoadState::Ready(vec![CheckinDayEntry {
                                date: "2026-12-01".into(),
                                day: 1,
                                day_key: 20_261_201,
                                check_in_at: Some("09:00".into()),
                                granted_points: 200,
                            }]);
                        panel.board_credits.consumption_day =
                            RemoteLoadState::Ready(ConsumptionSeries {
                                dim: ConsumptionDim::Day,
                                start_time: None,
                                end_time: None,
                                total: 1_240,
                                points: vec![
                                    ConsumptionPoint {
                                        bucket: "2026-12-01".into(),
                                        consumed: 620,
                                    },
                                    ConsumptionPoint {
                                        bucket: "2026-12-02".into(),
                                        consumed: 620,
                                    },
                                ],
                            });
                        panel.board_credits.usage_by_type =
                            RemoteLoadState::Ready(UsageByTypeSnapshot {
                                server_time: None,
                                include_team_seat: true,
                                balance: Some(215_760),
                                spendable: vec![UsageTypeSummary {
                                    kind: "PLAN".into(),
                                    title: "套餐额度".into(),
                                    title_en: "Plan credits".into(),
                                    title_ja: "プラン".into(),
                                    total: 200_000,
                                    used: 52_000,
                                    remaining: 148_000,
                                    buckets: vec![UsageBucketSummary {
                                        remaining: 148_000,
                                        ..UsageBucketSummary::default()
                                    }],
                                }],
                                expired_audit: Vec::new(),
                                expired_bucket_count: 1,
                                expired_used_total: 1_800,
                                expired_forfeited_total: 200,
                            });
                        panel.board_credits.model_calls =
                            RemoteLoadState::Ready(ModelCallsSnapshot {
                                total: 2,
                                entries: vec![ModelCallEntry {
                                    chat_id: 1,
                                    model_name: "flowy-pro".into(),
                                    channel_model_id: 1,
                                    prompt_tokens: 1_000,
                                    completion_tokens: 400,
                                    cache_tokens: 0,
                                    credit_consumed: 320,
                                    created_at: Some("2026-12-02 10:00".into()),
                                }],
                            });
                        panel.board_credits.ledger =
                            RemoteLoadState::Ready(LedgerSnapshot {
                                balance: Some(215_760),
                                total: 2,
                                entries: vec![
                                    LedgerEntry {
                                        id: 1,
                                        delta: -320,
                                        reason: "consume".into(),
                                        explanation: "模型调用扣减".into(),
                                        explanation_en: "Model call charge"
                                            .into(),
                                        explanation_ja: "モデル課金".into(),
                                        occurred_at: Some(
                                            "2026-12-02 10:00".into(),
                                        ),
                                        expire_at: None,
                                    },
                                    LedgerEntry {
                                        id: 2,
                                        delta: 200,
                                        reason: "daily_checkin".into(),
                                        explanation: "每日自动签到".into(),
                                        explanation_en: "Daily check-in grant"
                                            .into(),
                                        explanation_ja: "毎日チェックイン"
                                            .into(),
                                        occurred_at: Some(
                                            "2026-12-02 09:00".into(),
                                        ),
                                        expire_at: Some("2026-12-02".into()),
                                    },
                                ],
                            });
                        panel.board_credits.turn_usage.insert(
                            "turn-1".into(),
                            TurnCreditsUsage {
                                turn_id: "turn-1".into(),
                                session_id: Some("s-live".into()),
                                call_count: 2,
                                credits_consumed: 320,
                                calls: vec![TurnCallEntry {
                                    chat_id: 1,
                                    model_name: "flowy-pro".into(),
                                    channel_model_id: 1,
                                    prompt_tokens: 800,
                                    completion_tokens: 300,
                                    cache_tokens: 0,
                                    credit_consumed: 320,
                                    call_status: "SUCCESS".into(),
                                    created_at: None,
                                }],
                            },
                        );
                    } else if matches!(mode, BillingMode::FlowyApiKey) {
                        panel.board_credits.balance = CreditsViewState::Ready {
                            total: 42_000,
                            free: None,
                            daily: None,
                        };
                    }
                    panel.board_state.enter_global();
                    cx.notify();
                });

                // Render Global Board (incl. attention strip) and check zero raw i18n key leaks
                vcx.update(|window, cx| window.draw(cx).clear(cx));
                let global_raw_leaks = vcx.update(|window, _| {
                    let mut bad = window.find_all_by_label("board.");
                    bad.extend(
                        window.find_all_by_label("chat.no_full_text_available"),
                    );
                    bad.extend(window.find_all_by_label("{count}"));
                    bad.extend(window.find_all_by_label("{"));
                    bad
                });
                assert!(
                    global_raw_leaks.is_empty(),
                    "Global Board raw i18n key leaked for locale={locale:?} dark={dark} mode={mode:?}: {global_raw_leaks:?}"
                );

                // Switch to Single-Session (Tree + Gantt + open action drawer + turn ledger)
                panel.update(vcx, |panel, cx| {
                    panel.board_state.enter_session("s-live".into());
                    panel.board_state.topology_view =
                        TopologyViewMode::OrchestrationTree;
                    panel.board_state.show_turn_ledger = true;
                    panel.board_state.toggle_turn_row("turn-1".into());
                    panel.board_state.toggle_action_drawer("w-dec".into());
                    cx.notify();
                });
                vcx.update(|window, cx| window.draw(cx).clear(cx));

                // Switch to Gantt view and check no raw i18n key leaks
                panel.update(vcx, |panel, cx| {
                    panel.board_state.topology_view = TopologyViewMode::Gantt;
                    cx.notify();
                });
                vcx.update(|window, cx| window.draw(cx).clear(cx));

                let raw_leaks = vcx.update(|window, _| {
                    let mut bad = window.find_all_by_label("board.");
                    bad.extend(
                        window.find_all_by_label("chat.no_full_text_available"),
                    );
                    bad
                });
                assert!(
                    raw_leaks.is_empty(),
                    "raw i18n key leaked for locale={locale:?} dark={dark} mode={mode:?}"
                );
            }
        }
    }

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
    let a = fg.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    Rgba {
        r: fg.r.mul_add(a, bg.r * inv),
        g: fg.g.mul_add(a, bg.g * inv),
        b: fg.b.mul_add(a, bg.b * inv),
        a: 1.0,
    }
}

fn srgb_channel_linear(c: f32) -> f64 {
    let v = f64::from(c.clamp(0.0, 1.0));
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn wcag_contrast_ratio(fg: Rgba, pill_bg: Rgba, surface_bg: Rgba) -> f64 {
    let effective_bg = composite_over(pill_bg, surface_bg);
    let effective_fg = composite_over(fg, effective_bg);
    let lum = |c: Rgba| {
        0.0722_f64.mul_add(
            srgb_channel_linear(c.b),
            0.7152_f64.mul_add(
                srgb_channel_linear(c.g),
                0.2126 * srgb_channel_linear(c.r),
            ),
        )
    };
    let l1 = lum(effective_fg);
    let l2 = lum(effective_bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn status_pills_meet_wcag_aa_contrast_in_light_and_dark_over_card_and_canvas() {
    for dark in [false, true] {
        let theme = flowy_ui::ResolvedTheme::resolve(
            ThemeOptions {
                mode: if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
                ..ThemeOptions::default()
            },
            dark,
        );
        for (surface_name, surface) in
            [("card", theme.card()), ("canvas", theme.canvas())]
        {
            for state in [
                AgentVisualState::Error,
                AgentVisualState::Decision,
                AgentVisualState::Running,
                AgentVisualState::Done,
            ] {
                let ratio = wcag_contrast_ratio(
                    state.pill_fg(theme),
                    state.soft_bg(theme),
                    surface,
                );
                assert!(
                    ratio >= 4.5,
                    "WCAG AA failure: dark={dark} surface={surface_name} state={state:?} ratio={ratio:.2}:1"
                );
            }
        }
    }
}

#[gpui::test]
fn errored_and_running_workers_with_prior_deliverable_never_show_passed_chip_and_edges_stretch(
    cx: &mut TestAppContext,
) {
    let root = std::env::temp_dir().join(format!(
        "flowy-board-topo-edge-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                product: "Flowy",
                i18n: I18n::embedded("Flowy"),
                model: Model::Standard,
                plan: Plan::Pro,
                model_info_version: String::new(),
                model_info_open: false,
                store_root: root.clone(),
                drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                llm: LlmConfig::default(),
            },
            ui,
            window,
            cx,
        )
    });

    let (passed_label, interrupted_label) = panel.update(vcx, |panel, cx| {
        let mut w_err = make_worker(
            "w-err-prior",
            WorkAccessMode::ReadWrite,
            false,
            false,
            true,
            1200,
        );
        w_err.primary_deliverable_name = Some("stale_report.pdf".into());
        let mut w_run = make_worker(
            "w-run-prior",
            WorkAccessMode::ReadWrite,
            true,
            false,
            false,
            1800,
        );
        w_run.primary_deliverable_name = Some("draft_deck.pptx".into());
        let mut w_idle = make_worker(
            "w-idle",
            WorkAccessMode::ReadOnly,
            false,
            false,
            false,
            300,
        );
        w_idle.state = "idle".into();
        w_idle.deliverable_count = 0;
        w_idle.primary_deliverable_name = None;

        let mut group = make_session_group("s-topo", TestGroupState::Error);
        group.is_running = true;
        group.child_workers = vec![w_err, w_run, w_idle];

        panel.board_snapshot.sessions = vec![group];
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_session("s-topo".into());
        panel.board_state.topology_view = TopologyViewMode::OrchestrationTree;
        cx.notify();
        (
            panel.t("verify.card.passed"),
            panel.t("board.topo_interrupted"),
        )
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // [Required] #5: OrchestrationEdgeColumn must stretch to match multi-worker height, never collapse to 0-1px
    let edge_bounds = vcx
        .debug_bounds("board-topo-edge-column")
        .expect("board-topo-edge-column debug bounds");
    let edge_h = f32::from(edge_bounds.size.height);
    assert!(
        edge_h >= 100.0,
        "OrchestrationEdgeColumn collapsed instead of stretching across 3 workers: height={edge_h}"
    );

    // [Required] #7: Neither errored nor running worker with a prior deliverable may render Passed chip
    let (passed_hits, interrupted_hits) = vcx.update(|window, _| {
        (
            window.find_all_by_label(&passed_label),
            window.find_all_by_label(&interrupted_label),
        )
    });
    assert!(
        passed_hits.is_empty(),
        "errored/running workers with prior files must NEVER show Passed chip: {passed_hits:?}"
    );
    assert_eq!(
        interrupted_hits.len(),
        1,
        "errored worker must surface interrupted chip even with prior deliverable"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn router_direct_turn_and_unassigned_queue_drawers_expose_wired_actions(
    cx: &mut TestAppContext,
) {
    let root = std::env::temp_dir().join(format!(
        "flowy-board-router-drawer-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                product: "Flowy",
                i18n: I18n::embedded("Flowy"),
                model: Model::Standard,
                plan: Plan::Pro,
                model_info_version: String::new(),
                model_info_open: false,
                store_root: root.clone(),
                drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                llm: LlmConfig::default(),
            },
            ui,
            window,
            cx,
        )
    });

    // Case A: Direct-turn session (works.is_empty()) with Approval + DeliveryFailed + running + artifact
    let labels = panel.update(vcx, |panel, cx| {
        let mut direct = make_session_group("s-direct", TestGroupState::Error);
        direct.has_blocker = true;
        direct.is_running = true;
        direct.branches = vec![
            WorkBranchSummary {
                id: "b-approve".into(),
                owner_session_id: None,
                skill_label: SkillLabel::Literal("report".into()),
                phase: BranchPhase::NeedsApproval {
                    report_id: "rep-1".into(),
                    artifact_path: "D:/tmp/report.pdf".into(),
                    summary: "Needs sign-off".into(),
                    issues: Vec::new(),
                    semantic_hint: None,
                    provenance_warnings: Vec::new(),
                },
                deliverable_name: "report.pdf".into(),
                deliverable_path: Some("D:/tmp/report.pdf".into()),
                format: DeliverableFormat::Pdf,
                is_workspace_change: false,
                progress_pct: 0.9,
                detail: String::new(),
                work_progress: None,
            },
            WorkBranchSummary {
                id: "b-delivery-fail".into(),
                owner_session_id: Some("s-direct".into()),
                skill_label: SkillLabel::Literal("deliver".into()),
                phase: BranchPhase::DeliveryFailed,
                deliverable_name: String::new(),
                deliverable_path: None,
                format: DeliverableFormat::Other,
                is_workspace_change: false,
                progress_pct: 1.0,
                detail: "Delivery failed".into(),
                work_progress: None,
            },
        ];

        // Case B: Unassigned synthetic queue with Dead receipt
        let mut unassigned = make_session_group(
            UNASSIGNED_QUEUE_SESSION_ID,
            TestGroupState::Error,
        );
        unassigned.branches = vec![WorkBranchSummary {
            id: "b-dead".into(),
            owner_session_id: None,
            skill_label: SkillLabel::Literal("queue".into()),
            phase: BranchPhase::Queued {
                receipt_id: "rcpt-dead-1".into(),
                state: ReceiptState::Dead,
            },
            deliverable_name: String::new(),
            deliverable_path: None,
            format: DeliverableFormat::Other,
            is_workspace_change: false,
            progress_pct: 0.0,
            detail: "Dead receipt".into(),
            work_progress: None,
        }];

        panel.board_snapshot.sessions = vec![direct, unassigned];
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 1180.0;
        panel.board_state.enter_session("s-direct".into());
        panel
            .board_state
            .toggle_action_drawer(ROUTER_AGENT_ID.to_owned());
        cx.notify();

        (
            panel.t("board.action_override_arm"),
            panel.t("board.action_approve_release"),
            panel.t("chat.retry_delivery"),
            panel.t("board.action_stop"),
            panel.t("board.action_view_artifact"),
            panel.t("board.retry_dead_receipt"),
        )
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let (
        arm_lbl,
        approve_lbl,
        retry_del_lbl,
        stop_lbl,
        view_art_lbl,
        retry_rcpt_lbl,
    ) = labels;
    vcx.update(|window, _| {
        assert!(
            !window.find_all_by_label(&arm_lbl).is_empty(),
            "direct-turn Router drawer must expose Override Arm"
        );
        assert!(
            !window.find_all_by_label(&approve_lbl).is_empty(),
            "direct-turn Router drawer must expose Approve & Release"
        );
        assert!(
            !window.find_all_by_label(&retry_del_lbl).is_empty(),
            "direct-turn Router drawer must expose Retry Delivery"
        );
        assert!(
            !window.find_all_by_label(&stop_lbl).is_empty(),
            "running direct-turn Router drawer must expose Stop"
        );
        assert!(
            !window.find_all_by_label(&view_art_lbl).is_empty(),
            "direct-turn Router drawer must expose View Artifact"
        );
    });

    // Switch to UNASSIGNED_QUEUE_SESSION_ID and open Router drawer
    panel.update(vcx, |panel, cx| {
        panel
            .board_state
            .enter_session(UNASSIGNED_QUEUE_SESSION_ID.to_owned());
        panel
            .board_state
            .toggle_action_drawer(ROUTER_AGENT_ID.to_owned());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.update(|window, _| {
        assert!(
            !window.find_all_by_label(&retry_rcpt_lbl).is_empty(),
            "UNASSIGNED_QUEUE_SESSION_ID drawer must expose Retry Dead Receipt"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
